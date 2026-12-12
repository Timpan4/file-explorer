//! GIO needs the default GLib main context. Keep it in a small child of the
//! explorer so disk probing and mount prompts never block GPUI's main thread.
mod drives;
mod service;
pub(crate) use drives::Drives;
use serde::{Deserialize, Serialize};
pub use service::serve;
use std::io::{self, BufRead, Write};
use std::process::{Command, Stdio};
use std::thread;

pub struct Enabled;
impl gpui_kit::Global for Enabled {}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    pub id: String,
    pub label: String,
    pub location: Option<String>,
    #[serde(default)]
    pub identity: Option<file_explorer_fs::mount::MountIdentity>,
    #[serde(default)]
    pub uuid: Option<String>,
    pub mount: bool,
    pub unmount: bool,
    pub eject: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Field {
    Access { registered: bool },
    User(String),
    Domain(String),
    Password,
    Question(Vec<String>),
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Response {
    pub user: Option<String>,
    pub domain: Option<String>,
    pub password: Option<String>,
    pub choice: Option<i32>,
    #[serde(default)]
    pub guest: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Action {
    Mount(String),
    Unmount(String),
    Eject(String),
    Connect(String),
    Respond {
        serial: u64,
        values: Option<Response>,
    },
    Cancel,
    Refresh,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Event {
    List(Vec<Device>),
    Prompt {
        serial: u64,
        message: String,
        fields: Vec<Field>,
    },
    Complete(Result<Option<String>, String>),
    Withdraw(u64),
    Stopped(String),
}

pub(crate) fn validate_remote(uri: &str) -> Result<(), String> {
    let Some((scheme, resource)) = uri.split_once("://") else {
        return Err("Use sftp:// or smb://".into());
    };
    let authority = resource.split('/').next().unwrap_or_default();
    if !matches!(scheme, "sftp" | "smb")
        || uri.len() > 4096
        || uri.contains('\0')
        || uri.contains(['?', '#'])
        || uri.chars().any(|c| c.is_control())
        || gio::glib::Uri::parse(uri, gio::glib::UriFlags::HAS_PASSWORD).map_or(true, |uri| {
            uri.host().is_none_or(|host| host.trim().is_empty()) || uri.password().is_some()
        })
        || authority.matches('@').count() > 1
        || authority
            .split_once('@')
            .is_some_and(|(user, _)| user.contains([':', '%']))
    {
        return Err("Use sftp://user@host/path or smb://host/share without a password".into());
    }
    Ok(())
}

pub(crate) fn start() -> (
    async_channel::Sender<Action>,
    async_channel::Receiver<Event>,
) {
    let (send, commands) = async_channel::bounded(8);
    let (events, recv) = async_channel::bounded(16);
    let failed = events.clone();
    if let Err(error) = thread::Builder::new()
        .name("file-devices".into())
        .spawn(move || {
            let error = monitor(commands, &events)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "Device service stopped".into());
            let _ = events.send_blocking(Event::Stopped(error));
        })
    {
        let _ = failed.try_send(Event::Stopped(error.to_string()));
    }
    (send, recv)
}

fn monitor(
    commands: async_channel::Receiver<Action>,
    events: &async_channel::Sender<Event>,
) -> io::Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--volume-service")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stop = commands.clone();
    let (done, completed) = async_channel::bounded(2);
    let mut workers = Vec::new();
    let result = (|| -> io::Result<()> {
        use futures::{
            executor::block_on,
            future::{Either, select},
        };
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing input pipe"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing output pipe"))?;
        let sent = done.clone();
        workers.push(
            thread::Builder::new()
                .name("file-device-commands".into())
                .spawn(move || {
                    let result = (|| -> io::Result<()> {
                        while let Ok(command) = commands.recv_blocking() {
                            serde_json::to_writer(&mut input, &command)
                                .map_err(io::Error::other)?;
                            input.write_all(b"\n")?;
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        let _ = sent.try_send(Err(io::Error::other(format!(
                            "Cannot send a drive command. {error}"
                        ))));
                    }
                })?,
        );
        let outgoing = events.clone();
        workers.push(
            thread::Builder::new()
                .name("file-device-events".into())
                .spawn(move || {
                    let result =
                        io::BufReader::new(output)
                            .lines()
                            .try_for_each(|line| -> io::Result<()> {
                                let event =
                                    serde_json::from_str(&line?).map_err(io::Error::other)?;
                                outgoing
                                    .send_blocking(event)
                                    .map_err(|_| io::Error::other("window closed"))
                            });
                    let _ = done.try_send(result);
                })?,
        );
        // Observe receiver teardown even if GIO is stalled and stdout is idle.
        match block_on(select(
            Box::pin(completed.recv()),
            Box::pin(events.closed()),
        )) {
            Either::Left((result, _)) => result.map_err(io::Error::other)?,
            Either::Right(_) => Ok(()),
        }
    })();
    stop.close();
    let _ = child.kill();
    let waited = child.wait();
    for worker in workers {
        let _ = worker.join();
    }
    result.and(waited.map(|_| ()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_server_addresses_without_passwords_are_allowed() {
        for s in [
            "sftp://me@server/docs",
            "smb://nas/share",
            "sftp://host:2222/",
        ] {
            assert!(validate_remote(s).is_ok(), "{s}");
        }
        for s in [
            "sftp:///bad",
            "sftp://:2222/",
            "smb://user@:445/share",
            "sftp://host:invalid/",
            "sftp://a:b@host",
            "smb://a%3Ab@host",
            "ftp://server",
            "smb://host\n",
        ] {
            assert!(validate_remote(s).is_err(), "{s}");
        }
    }
}
