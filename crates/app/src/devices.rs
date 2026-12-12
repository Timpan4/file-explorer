//! GIO needs the default GLib main context. Keep it in a small child of the
//! explorer so disk probing and mount prompts never block GPUI's main thread.
mod service;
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
    pub uuid: Option<String>,
    pub mount: bool,
    pub unmount: bool,
    pub eject: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Field {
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
    Stopped(String),
}

pub(crate) fn validate_remote(uri: &str) -> Result<(), String> {
    let Some((scheme, resource)) = uri.split_once("://") else {
        return Err("Use sftp:// or smb://".into());
    };
    let authority = resource.split('/').next().unwrap_or_default();
    if !matches!(scheme, "sftp" | "smb")
        || uri.len() > 4096
        || uri.contains(['?', '#'])
        || uri.chars().any(|c| c.is_control())
        || authority.rsplit('@').next().is_none_or(str::is_empty)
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
    let mut writer = None;
    let result = (|| -> io::Result<()> {
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing input pipe"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing output pipe"))?;
        writer = Some(
            thread::Builder::new()
                .name("file-device-commands".into())
                .spawn(move || {
                    while let Ok(command) = commands.recv_blocking() {
                        if serde_json::to_writer(&mut input, &command).is_err()
                            || input.write_all(b"\n").is_err()
                        {
                            break;
                        }
                    }
                })?,
        );
        io::BufReader::new(output)
            .lines()
            .try_for_each(|line| -> io::Result<()> {
                let event = serde_json::from_str(&line?).map_err(io::Error::other)?;
                events
                    .send_blocking(event)
                    .map_err(|_| io::Error::other("window closed"))
            })
    })();
    stop.close();
    // The writer can be blocked in a pipe write, even after its channel closes.
    let _ = child.kill();
    let waited = child.wait();
    if let Some(writer) = writer {
        let _ = writer.join();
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
            "sftp://a:b@host",
            "smb://a%3Ab@host",
            "ftp://server",
            "smb://host\n",
        ] {
            assert!(validate_remote(s).is_err(), "{s}");
        }
    }
}
