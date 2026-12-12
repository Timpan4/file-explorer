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

fn manager_socket() -> io::Result<UnixStream> {
    Ok(UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?))
}

pub fn acknowledge() {
    if let Err(error) = manager_socket().and_then(|mut peer| peer.write_all(b"1")) {
        eprintln!(
            "file-explorer: window opened but the FileManager1 acknowledgment failed. {error}"
        );
    }
}

// One bounded JSON message, delimited by the launcher's write-half shutdown.
// Even a URI that exceeds the kernel's per-argument limit never enters argv.
const MAX_MESSAGE: usize = 2 * MAX_URI_BYTES + 4 * LIMIT + 64;

fn send_request(mut peer: &UnixStream, mut message: &[u8], deadline: Instant) -> io::Result<()> {
    while !message.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        peer.set_write_timeout(Some(remaining))?;
        let sent = peer.write(message)?;
        if sent == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        message = &message[sent..];
    }
    peer.shutdown(std::net::Shutdown::Write)
}

fn deliver(peer: UnixStream, message: &[u8]) -> io::Result<()> {
    let deadline = Instant::now() + CALL_TIMEOUT;
    send_request(&peer, message, deadline).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Explorer did not acknowledge a window. {error}"),
        )
    })?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(io::ErrorKind::TimedOut)?;
    wait_for_window(peer, remaining)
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
    pub fn from_manager() -> Result<Self, String> {
        let peer = manager_socket().map_err(|error| error.to_string())?;
        Self::read_message(&peer)
            .map_err(|error| format!("Cannot receive the folder request. {error}"))
    }

    fn read_message(peer: &UnixStream) -> io::Result<Self> {
        peer.set_read_timeout(Some(CALL_TIMEOUT))?;
        let mut bytes = Vec::new();
        peer.take(MAX_MESSAGE as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_MESSAGE {
            return Err(io::Error::other("folder request is too large"));
        }
        let (mode, uris): (String, Vec<String>) = serde_json::from_slice(&bytes)?;
        Self::from_message(&mode, &uris).map_err(io::Error::other)
    }

    fn mode(&self) -> &'static str {
        match self.intent {
            Intent::Open => "open",
            Intent::Reveal => "select",
            Intent::Properties => "properties",
        }
    }

    fn from_message(mode: &str, uris: &[String]) -> fdo::Result<Self> {
        let intent = match mode {
            "open" => Intent::Open,
            "select" => Intent::Reveal,
            "properties" => Intent::Properties,
            _ => return Err(fdo::Error::InvalidArgs("Unknown file action".into())),
        };
        Self::from_uris(intent, uris)
    }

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

    fn validated(targets: Targets) -> Result<Targets, String> {
        if targets.folders.is_empty()
            && let Some(message) = targets.errors.first()
        {
            return Err(message.clone());
        }
        if targets.properties && targets.folders.len() > 1 {
            return Err("Show properties for items in one folder at a time".into());
        }
        Ok(targets)
    }

    // The initial process has no GPUI executor yet. A slow mount must not
    // reserve the application name or prevent a second process from opening.
    fn initial(&self) -> Result<Targets, String> {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let intent = self.intent;
        let paths = self.paths.clone();
        std::thread::Builder::new()
            .name("resolve-initial".into())
            .spawn(move || {
                let _ = send.send(resolve(intent, paths));
            })
            .map_err(|error| error.to_string())?;
        let targets =
            receive
                .recv_timeout(Duration::from_secs(5))
                .map_err(|error| match error {
                    std::sync::mpsc::RecvTimeoutError::Timeout => {
                        "Timed out opening the requested location"
                    }
                    std::sync::mpsc::RecvTimeoutError::Disconnected => "Folder reader stopped",
                })?;
        Self::validated(targets)
    }

    async fn resolve(self, executor: &gpui_kit::BackgroundExecutor) -> Result<Targets, String> {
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
            Either::Left((result, _)) => {
                let targets = result.map_err(|_| "Folder reader stopped".to_owned())?;
                Self::validated(targets)
            }
            Either::Right(_) => Err("Timed out opening the requested location".into()),
        }
    }

    fn uris(&self) -> fdo::Result<Vec<String>> {
        self.paths
            .iter()
            .map(|path| file_uri(path))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| fdo::Error::InvalidArgs(error.into()))
    }

    async fn forward(&self, connection: &Connection) -> zbus::Result<()> {
        let uris = self.uris()?;
        let mode = self.mode();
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
        let request = Request::from_message(mode, &uris)?;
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

    pub fn acquire(request: &Request) -> zbus::Result<Option<(Self, Targets)>> {
        Self::acquire_with(request, Request::initial)
    }

    fn acquire_with(
        request: &Request,
        initial: impl FnOnce(&Request) -> Result<Targets, String>,
    ) -> zbus::Result<Option<(Self, Targets)>> {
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
                    let targets = initial(request).map_err(zbus::Error::Failure)?;
                    return Ok(Some((
                        Self {
                            _connection: None,
                            requests,
                        },
                        targets,
                    )));
                }
            };
            if has_owner(&connection).await? {
                request.forward(&connection).await?;
                return Ok(None);
            }
            let targets = initial(request).map_err(zbus::Error::Failure)?;
            match connection
                .request_name_with_flags(APP, Flags::DO_NOT_QUEUE)
                .await
            {
                Ok(_) => Ok(Some((
                    Self {
                        _connection: Some(connection),
                        requests,
                    },
                    targets,
                ))),
                Err(zbus::Error::NameTaken) => {
                    request.forward(&connection).await?;
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
    }
}

async fn has_owner(connection: &Connection) -> fdo::Result<bool> {
    let bus = fdo::DBusProxy::new(connection).await?;
    bus.name_has_owner(
        APP.try_into()
            .map_err(|_| fdo::Error::Failed("Invalid application name".into()))?,
    )
    .await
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
        if has_owner(connection).await? {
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
        let message = serde_json::to_vec(&(request.mode(), request.uris()?))
            .map_err(|error| fdo::Error::Failed(error.to_string()))?;
        let (send, receive) = oneshot::channel();
        // Start the waiter first, so even a failed thread launch cannot orphan a child.
        std::thread::Builder::new()
            .name("desktop-launch".into())
            .spawn(move || {
                let spawned = command.spawn();
                // Do not retain a second copy of the child's socket on exit.
                drop(command);
                match spawned {
                    Ok(mut child) => {
                        let result = deliver(peer, &message);
                        drop(slot);
                        let _ = send.send(result);
                        // Delivery failure closes the socket. The child alone
                        // knows whether it can still serve another request.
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
    fn cold_launch_carries_large_requests_without_command_line_arguments() {
        let uri = format!("file:///{}", "a".repeat(220_000));
        let uris = vec![uri; 4];
        let message = serde_json::to_vec(&("select", &uris)).unwrap();
        let (peer, mut child) = UnixStream::pair().unwrap();
        let reply = std::thread::spawn(move || deliver(peer, &message));
        let received = Request::read_message(&child).unwrap();
        assert_eq!(received.intent, Intent::Reveal);
        assert_eq!(received.paths.len(), 4);
        assert_eq!(file_uri(&received.paths[3]).unwrap(), uris[3]);
        child.write_all(b"1").unwrap();
        reply.join().unwrap().unwrap();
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
    fn property_groups_are_checked_again_after_parent_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("project/sub");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("file"), b"").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let request =
            Request::checked(Intent::Properties, vec![link.join(".."), link.join("file")]).unwrap();
        assert!(request.initial().unwrap_err().contains("one folder"));
        let request =
            Request::from_uris(Intent::Reveal, &["file://localhost/a%20b".into()]).unwrap();
        assert_eq!(request.uris().unwrap(), ["file:///a%20b"]);
    }

    #[test]
    fn overlapping_cold_launches_ignore_an_invalid_initial_request() {
        const PRIVATE: &str = "EXPLORER_PRIVATE_OVERLAP_TEST";
        if std::env::var_os(PRIVATE).is_none() {
            let child = Command::new("dbus-run-session")
                .arg("--")
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "desktop_bus::tests::overlapping_cold_launches_ignore_an_invalid_initial_request", "--nocapture"])
                .env(PRIVATE, "1")
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .output()
                .unwrap();
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "{} {}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let bad = Request::checked(Intent::Open, vec![root.path().join("missing")]).unwrap();
        let good = Request::checked(Intent::Open, vec![root.path().into()]).unwrap();
        let (entered, wait) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let first = std::thread::spawn(move || {
            Instance::acquire_with(&bad, |request| {
                entered.send(()).unwrap();
                gate.recv_timeout(CALL_TIMEOUT).unwrap();
                request.initial()
            })
            .is_err()
        });
        wait.recv_timeout(CALL_TIMEOUT).unwrap();
        let (owner, targets) = Instance::acquire(&good).unwrap().unwrap();
        assert!(owner._connection.is_some());
        assert_eq!(targets.folders[0].0, root.path());
        release.send(()).unwrap();
        assert!(first.join().unwrap());
        assert!(zbus::block_on(has_owner(owner._connection.as_ref().unwrap())).unwrap());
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
