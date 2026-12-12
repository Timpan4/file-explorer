//! Session bus endpoints. Only the explicitly started desktop service requests
//! ownership of FileManager1. Normal application launches share a private name.
use file_explorer_core::clipboard_formats::{decode_uri, file_uri};
use file_explorer_fs::launch::{Intent, Targets, resolve};
use futures::{
    FutureExt as _,
    channel::oneshot,
    future::{Either, select},
};
use std::ffi::OsString;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use zbus::{
    Connection,
    connection::Builder,
    fdo::{self, RequestNameFlags as Flags},
};

const APP: &str = "dev.file_explorer.Application";
const PATH: &str = "/dev/file_explorer/Application";
const FM: &str = "org.freedesktop.FileManager1";
const LIMIT: usize = 1024;
const MAX_URI_BYTES: usize = 1024 * 1024;
const CALL_TIMEOUT: Duration = Duration::from_secs(8);
// Leave time to transmit an explicit error before the client's method timeout.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(7);
pub const LAUNCH_FLAG: &str = "--file-manager-request";

pub fn acknowledge() -> io::Result<()> {
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    UnixStream::from(fd).write_all(b"1")
}

fn wait_for_window(mut peer: UnixStream, timeout: Duration) -> io::Result<()> {
    peer.set_read_timeout(Some(timeout))?;
    let mut ack = [0];
    match peer.read_exact(&mut ack) {
        Ok(()) if ack == *b"1" => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Explorer did not open a window in time",
            ))
        }
        _ => Err(io::Error::other("Explorer did not acknowledge a window")),
    }
}

// An unresponsive filesystem can outlive a D-Bus request. Keep its slot
// occupied through the actual syscall, even if the caller has timed out.
struct Slot(&'static AtomicUsize);
impl Slot {
    fn reserve(slots: &'static AtomicUsize, limit: usize) -> Option<Self> {
        slots
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < limit).then_some(n + 1)
            })
            .ok()?;
        Some(Self(slots))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct Request {
    intent: Intent,
    paths: Vec<PathBuf>,
}

impl Request {
    pub fn parse(args: Vec<OsString>) -> Result<Self, String> {
        let mut args = args.into_iter().peekable();
        let intent = match args.peek().and_then(|s| s.to_str()) {
            Some("--select") => {
                args.next();
                Intent::Reveal
            }
            Some("--properties") => {
                args.next();
                Intent::Properties
            }
            _ => Intent::Open,
        };
        if args.peek().is_some_and(|s| s == "--") {
            args.next();
        }
        if args.len() > LIMIT {
            return Err("Too many paths in one request".into());
        }
        let paths = args
            .map(|arg| {
                if let Some(uri) = arg
                    .to_str()
                    .filter(|s| s.contains("://") && !s.starts_with('/'))
                {
                    return decode_uri(uri.as_bytes())
                        .ok_or_else(|| "Expected a local file URI".to_owned());
                }
                std::path::absolute(arg).map_err(|error| error.to_string())
            })
            .collect::<Result<_, _>>()?;
        Self::checked(intent, paths).map_err(|error| error.to_string())
    }

    fn checked(intent: Intent, paths: Vec<PathBuf>) -> fdo::Result<Self> {
        if intent == Intent::Properties
            && paths
                .windows(2)
                .any(|pair| pair[0].parent() != pair[1].parent())
        {
            return Err(fdo::Error::InvalidArgs(
                "Show properties for items in one folder at a time".into(),
            ));
        }
        let mut budget = MAX_URI_BYTES;
        for path in &paths {
            let encoded = file_uri(path).map_err(|error| fdo::Error::InvalidArgs(error.into()))?;
            budget = budget.checked_sub(encoded.len()).ok_or_else(|| {
                fdo::Error::LimitsExceeded("Encoded file URIs exceed 1 MiB".into())
            })?;
        }
        Ok(Self { intent, paths })
    }

    pub async fn resolve(self, executor: &gpui_kit::BackgroundExecutor) -> Result<Targets, String> {
        static READS: AtomicUsize = AtomicUsize::new(0);
        let slot = Slot::reserve(&READS, 6).ok_or("Too many pending folder requests")?;
        let (send, receive) = oneshot::channel();
        std::thread::Builder::new()
            .name("resolve-folders".into())
            .spawn(move || {
                let result = resolve(self.intent, self.paths);
                drop(slot);
                let _ = send.send(result);
            })
            .map_err(|error| error.to_string())?;
        match select(receive, executor.timer(Duration::from_secs(5))).await {
            Either::Left((result, _)) => result.map_err(|_| "Folder reader stopped".into()),
            Either::Right(_) => Err("Timed out opening the requested location".into()),
        }
    }

    async fn forward(&self, connection: &Connection) -> zbus::Result<()> {
        let uris = self
            .paths
            .iter()
            .map(|path| file_uri(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| zbus::Error::Failure(error.into()))?;
        let mode = match self.intent {
            Intent::Open => "open",
            Intent::Reveal => "select",
            Intent::Properties => "properties",
        };
        connection
            .call_method(Some(APP), PATH, Some(APP), "Open", &(mode, uris))
            .await?;
        Ok(())
    }

    fn from_uris(intent: Intent, uris: &[String]) -> fdo::Result<Self> {
        if uris.len() > LIMIT || uris.iter().map(String::len).sum::<usize>() > MAX_URI_BYTES {
            return Err(fdo::Error::LimitsExceeded("Too many paths".into()));
        }
        let paths = uris
            .iter()
            .map(|uri| {
                decode_uri(uri.as_bytes())
                    .ok_or_else(|| fdo::Error::InvalidArgs("Expected a local file URI".into()))
            })
            .collect::<Result<_, _>>()?;
        Self::checked(intent, paths)
    }
}

struct Delivery {
    request: Request,
    deadline: Instant,
    reply: oneshot::Sender<Result<(), String>>,
}

struct Application(async_channel::Sender<Delivery>);
#[zbus::interface(name = "dev.file_explorer.Application")]
impl Application {
    async fn open(&self, mode: &str, uris: Vec<String>) -> fdo::Result<()> {
        let intent = match mode {
            "open" => Intent::Open,
            "select" => Intent::Reveal,
            "properties" => Intent::Properties,
            _ => return Err(fdo::Error::InvalidArgs("Unknown file action".into())),
        };
        let request = Request::from_uris(intent, &uris)?;
        static PENDING: AtomicUsize = AtomicUsize::new(0);
        let _slot = Slot::reserve(&PENDING, 32)
            .ok_or_else(|| fdo::Error::LimitsExceeded("Too many pending folder requests".into()))?;
        let (reply, result) = oneshot::channel();
        self.0
            .try_send(Delivery {
                request,
                reply,
                deadline: Instant::now() + DELIVERY_TIMEOUT,
            })
            .map_err(|_| fdo::Error::Failed("Explorer cannot accept more requests".into()))?;
        result
            .await
            .map_err(|_| fdo::Error::Failed("Explorer did not open a window".into()))?
            .map_err(fdo::Error::Failed)
    }
}

pub struct Instance {
    _connection: Option<Connection>,
    requests: async_channel::Receiver<Delivery>,
}

impl Instance {
    /// Start draining immediately. Only routing needs a restored workspace.
    pub fn listen(self, cx: &mut gpui_kit::App) -> oneshot::Sender<()> {
        let (opened, ready) = oneshot::channel();
        let ready = ready.shared();
        cx.spawn(async move |cx| {
            let _connection = self._connection;
            while let Ok(Delivery {
                request,
                reply,
                deadline,
            }) = self.requests.recv().await
            {
                let ready = ready.clone();
                cx.spawn(async move |cx| {
                    let executor = cx.background_executor().clone();
                    let timer = executor.timer(deadline.saturating_duration_since(Instant::now()));
                    let resolve = Box::pin(async move {
                        let targets = request.resolve(&executor).await?;
                        ready
                            .await
                            .map_err(|_| "Explorer did not open a window".to_owned())?;
                        Ok::<_, String>(targets)
                    });
                    let result = match select(resolve, timer).await {
                        Either::Left((result, _)) => result.and_then(|targets| {
                            if reply.is_canceled() || Instant::now() >= deadline {
                                return Err("The folder request expired".into());
                            }
                            cx.update(|cx| file_explorer::Workspace::route_targets(targets, cx))
                                .then_some(())
                                .ok_or_else(|| "No Explorer window is available".into())
                        }),
                        Either::Right(_) => {
                            Err("Explorer is still starting. Try again shortly.".into())
                        }
                    };
                    let _ = reply.send(result);
                })
                .detach();
            }
        })
        .detach();
        opened
    }

    pub fn acquire(request: &Request) -> zbus::Result<Option<Self>> {
        let (sender, requests) = async_channel::bounded(32);
        zbus::block_on(async {
            let builder = Builder::session();
            let connection = match builder
                .serve_at(PATH, Application(sender))
                .method_timeout(CALL_TIMEOUT)
                .build()
                .await
            {
                Ok(connection) => connection,
                Err(error) => {
                    eprintln!("File Explorer running without a session bus. {error}");
                    return Ok(Some(Self {
                        _connection: None,
                        requests,
                    }));
                }
            };
            match connection
                .request_name_with_flags(APP, Flags::DO_NOT_QUEUE)
                .await
            {
                Ok(_) => Ok(Some(Self {
                    _connection: Some(connection),
                    requests,
                })),
                Err(zbus::Error::NameTaken) => {
                    request.forward(&connection).await?;
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
    }
}

struct FileManager {
    executable: PathBuf,
}

impl FileManager {
    async fn open(
        &self,
        connection: &Connection,
        intent: Intent,
        uris: Vec<String>,
    ) -> fdo::Result<()> {
        let request = Request::from_uris(intent, &uris)?;
        let bus = fdo::DBusProxy::new(connection).await?;
        if bus
            .name_has_owner(
                APP.try_into()
                    .map_err(|_| fdo::Error::Failed("Invalid application name".into()))?,
            )
            .await?
        {
            return request.forward(connection).await.map_err(Into::into);
        }
        static LAUNCHES: AtomicUsize = AtomicUsize::new(0);
        let slot = Slot::reserve(&LAUNCHES, 3).ok_or_else(|| {
            fdo::Error::LimitsExceeded("Explorer is starting, try again shortly".into())
        })?;
        let failed = |e: std::io::Error| fdo::Error::Failed(e.to_string());
        let (peer, child) = UnixStream::pair().map_err(failed)?;
        let mut command = Command::new(&self.executable);
        command
            .stdin(Stdio::from(OwnedFd::from(child)))
            .arg(LAUNCH_FLAG);
        match intent {
            Intent::Open => {}
            Intent::Reveal => {
                command.arg("--select");
            }
            Intent::Properties => {
                command.arg("--properties");
            }
        }
        command.arg("--").args(uris);
        let (send, receive) = oneshot::channel();
        // Start the waiter first, so even a failed thread launch cannot orphan a child.
        std::thread::Builder::new()
            .name("desktop-launch".into())
            .spawn(move || {
                let _slot = slot;
                let spawned = command.spawn();
                // Do not retain a second copy of the child's socket on exit.
                drop(command);
                match spawned {
                    Ok(mut child) => {
                        let _ = send.send(wait_for_window(peer, CALL_TIMEOUT));
                        let _ = child.wait();
                    }
                    Err(error) => {
                        let _ = send.send(Err(error));
                    }
                }
            })
            .map_err(failed)?;
        receive
            .await
            .map_err(|_| fdo::Error::Failed("Explorer launcher stopped".into()))?
            .map_err(failed)
    }
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    async fn show_folders(
        &self,
        uris: Vec<String>,
        _startup_id: &str,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.open(connection, Intent::Open, uris).await
    }

    async fn show_items(
        &self,
        uris: Vec<String>,
        _startup_id: &str,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.open(connection, Intent::Reveal, uris).await
    }

    async fn show_item_properties(
        &self,
        uris: Vec<String>,
        _startup_id: &str,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.open(connection, Intent::Properties, uris).await
    }
}

pub fn serve() -> ExitCode {
    // Resolve once. After an atomic upgrade Linux reports the running
    // executable's old path with a " (deleted)" suffix.
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Cannot locate File Explorer. {error}");
            return ExitCode::FAILURE;
        }
    };
    let result: zbus::Result<()> = zbus::block_on(async {
        let connection = Builder::session()
            .method_timeout(CALL_TIMEOUT)
            .serve_at("/org/freedesktop/FileManager1", FileManager { executable })
            .build()
            .await?;
        connection
            .request_name_with_flags(FM, Flags::REPLACE_EXISTING | Flags::DO_NOT_QUEUE)
            .await?;
        std::future::pending().await
    });
    if let Err(error) = result {
        eprintln!("Cannot start the FileManager1 service. {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_must_acknowledge_before_exit_or_timeout() {
        let (peer, child) = UnixStream::pair().unwrap();
        drop(child);
        assert!(wait_for_window(peer, CALL_TIMEOUT).is_err());
        let (peer, mut child) = UnixStream::pair().unwrap();
        assert_eq!(
            wait_for_window(peer, Duration::from_millis(10))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(child.write_all(b"1").is_err());
        let (peer, mut child) = UnixStream::pair().unwrap();
        child.write_all(b"1").unwrap();
        wait_for_window(peer, CALL_TIMEOUT).unwrap();
    }

    #[test]
    fn both_entry_points_bound_percent_encoded_paths_and_property_groups() {
        let huge = format!("/{}", " ".repeat(MAX_URI_BYTES / 3 + 1));
        assert!(Request::parse(vec![huge.clone().into()]).is_err());
        assert!(Request::from_uris(Intent::Open, &[format!("file://{huge}")]).is_err());
        assert!(
            Request::parse(vec![
                "--properties".into(),
                "/a/one".into(),
                "/b/two".into()
            ])
            .is_err()
        );
        assert!(
            Request::from_uris(
                Intent::Properties,
                &["file:///a/1".into(), "file:///a/2".into()]
            )
            .is_ok()
        );
    }

    #[test]
    fn a_queued_request_is_not_successful_until_it_reaches_a_window() {
        futures::executor::block_on(async {
            let (send, receive) = async_channel::bounded(1);
            let app = Application(send);
            let mut first = Box::pin(app.open("open", vec![]));
            assert!(futures::poll!(&mut first).is_pending());
            drop(receive.recv().await.unwrap());
            assert!(first.await.is_err());
            let mut second = Box::pin(app.open("open", vec![]));
            assert!(futures::poll!(&mut second).is_pending());
            receive.recv().await.unwrap().reply.send(Ok(())).unwrap();
            assert!(second.await.is_ok());
        });
    }
}
