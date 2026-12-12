mod pipe_io;
mod protocol;

use protocol::{Device, Offer};

use super::{Adapter, Mime, MimeTypes, Ownership, READ_TIMEOUT, ReadRequest, Received, Source};
use file_explorer_core::clipboard_formats::ClipboardPayloads;
use futures::{
    channel::oneshot,
    future::{BoxFuture, Either, select},
};
use gpui_kit::BackgroundExecutor;
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::io::{self as fd_io, Errno};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Instant;
use wayland_client::backend::WaylandError;
use wayland_client::globals::Global;
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};

enum Command {
    Offer(Source, Arc<ClipboardPayloads>, oneshot::Sender<()>),
    Read {
        request: ReadRequest,
        deadline: Instant,
        reply: oneshot::Sender<io::Result<Option<Transfer>>>,
    },
    Shutdown,
}

struct Transfer {
    mime: Mime,
    selection: u64,
    mimes: MimeTypes,
    reader: OwnedFd,
}

pub(super) struct WaylandClipboard {
    sender: mpsc::Sender<Command>,
    wake: Arc<OwnedFd>,
    available: Arc<AtomicBool>,
    readers: pipe_io::TransferSlots,
    executor: BackgroundExecutor,
}

impl WaylandClipboard {
    pub(super) fn start(
        ownership: Arc<Ownership>,
        executor: BackgroundExecutor,
    ) -> io::Result<Self> {
        let (sender, commands) = mpsc::channel();
        let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
        let available = Arc::new(AtomicBool::new(true));
        let (worker_wake, worker_available) = (wake.clone(), available.clone());
        thread::Builder::new()
            .name("file-clipboard-wayland".into())
            .spawn(move || {
                let mut state = State::new(ownership);
                let result = run(&mut state, &worker_wake, commands);
                worker_available.store(false, Ordering::Release);
                for source in state.sources() {
                    state.ownership.report_lost(source.source.generation);
                }
                if let Err(error) = result {
                    eprintln!("Native file clipboard unavailable: {error}");
                }
            })?;
        Ok(Self {
            sender,
            wake,
            available,
            readers: pipe_io::TransferSlots::default(),
            executor,
        })
    }

    fn send(&self, command: Command) -> bool {
        if self.sender.send(command).is_err() {
            return false;
        }
        loop {
            match fd_io::write(&self.wake, &1u64.to_ne_bytes()) {
                Err(Errno::INTR) => continue,
                // A saturated eventfd already has a wake pending.
                Ok(_) | Err(Errno::AGAIN) => return true,
                Err(_) => return false,
            }
        }
    }
}

impl Drop for WaylandClipboard {
    fn drop(&mut self) {
        self.send(Command::Shutdown);
    }
}

impl Adapter for WaylandClipboard {
    fn available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }

    fn offer(&self, source: Source, initial: Arc<ClipboardPayloads>) -> oneshot::Receiver<()> {
        let (reply, confirmation) = oneshot::channel();
        if self.available() {
            self.send(Command::Offer(source, initial, reply));
        }
        confirmation
    }

    fn receive(
        &self,
        request: ReadRequest,
        deadline: Instant,
    ) -> BoxFuture<'_, io::Result<Option<Received>>> {
        Box::pin(async move {
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Err(pipe_io::timeout());
            }
            let slot = self.readers.try_acquire().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "too many clipboard reads in progress",
                )
            })?;
            let (reply, result) = oneshot::channel();
            if !self.send(Command::Read {
                request,
                deadline,
                reply,
            }) {
                return Err(io::ErrorKind::NotConnected.into());
            }
            let timer = self
                .executor
                .timer(deadline.saturating_duration_since(Instant::now()));
            let Either::Right((result, _)) = select(timer, result).await else {
                return Err(pipe_io::timeout());
            };
            pipe_io::remaining(deadline)?;
            let Some(transfer) = result.map_err(|_| io::ErrorKind::NotConnected)?? else {
                return Ok(None);
            };
            Ok(Some(Received {
                mime: transfer.mime,
                selection: transfer.selection,
                mimes: transfer.mimes,
                bytes: pipe_io::read_on_thread(transfer.reader, deadline, transfer.mime, slot)
                    .await,
            }))
        })
    }
}

/// The socket libwayland would pick: `WAYLAND_DISPLAY`, or `wayland-0` when it is
/// unset, relative to `XDG_RUNTIME_DIR` unless absolute.
fn display_path(
    display: Option<std::ffi::OsString>,
    runtime: Option<std::ffi::OsString>,
) -> io::Result<PathBuf> {
    let display = display.map_or_else(|| PathBuf::from("wayland-0"), PathBuf::from);
    if display.is_absolute() {
        return Ok(display);
    }
    let runtime = runtime
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("no Wayland runtime directory"))?;
    Ok(runtime.join(display))
}

fn connect_to_display() -> io::Result<Connection> {
    let path = display_path(
        std::env::var_os("WAYLAND_DISPLAY"),
        std::env::var_os("XDG_RUNTIME_DIR"),
    )?;
    // GPUI owns any inherited WAYLAND_SOCKET. This client connects independently.
    let addr = SocketAddrUnix::new(&path)?;
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    connect(&fd, &addr)?;
    Connection::from_socket(UnixStream::from(fd)).map_err(io::Error::other)
}

fn run(state: &mut State, wake: &OwnedFd, commands: mpsc::Receiver<Command>) -> io::Result<()> {
    let connection = connect_to_display()?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    let display = connection.display();
    let registry = display.get_registry(&handle, ());
    display.sync(&handle, Sync::Registry);
    let startup_deadline = Instant::now() + READ_TIMEOUT;
    loop {
        queue.dispatch_pending(state).map_err(io::Error::other)?;
        if state.finished {
            return Err(io::Error::other(
                "the compositor closed clipboard data control",
            ));
        }
        if state.registry_ready && state.device.is_none() {
            state.device = Some(Device::bind(&registry, &state.globals, &handle)?);
            display.sync(&handle, Sync::Device);
        }
        // Keep only one unconfirmed offer. The barrier wakes the loop even
        // if this command batch has already consumed the eventfd wake.
        if state.ready && state.publishing.is_none() {
            for command in commands.try_iter() {
                match command {
                    Command::Offer(source, initial, reply) => {
                        let generation = source.generation;
                        state.offer(source, &initial, &handle, reply);
                        display.sync(&handle, Sync::OfferBarrier(generation));
                        break;
                    }
                    Command::Read {
                        request,
                        deadline,
                        reply,
                    } => {
                        if !reply.is_canceled() {
                            reply.send(state.receive(request, deadline)).ok();
                        }
                    }
                    Command::Shutdown => return Ok(()),
                }
            }
        }
        let socket_flags = match queue.flush() {
            Ok(()) => PollFlags::IN,
            Err(error) if would_block(&error) => PollFlags::IN | PollFlags::OUT,
            Err(error) => return Err(io::Error::other(error)),
        };
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let timeout = if let Some(offer) = &state.publishing {
            Some(pipe_io::remaining(offer.deadline)?)
        } else if state.ready {
            None
        } else {
            Some(pipe_io::remaining(startup_deadline)?)
        };
        let mut fds = [
            PollFd::new(&connection, socket_flags),
            PollFd::new(wake, PollFlags::IN),
        ];
        match poll(&mut fds, timeout.as_ref()) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Wayland clipboard acknowledgment timed out",
                ));
            }
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        let socket = fds[0].revents();
        if socket.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Wayland clipboard disconnected",
            ));
        }
        if socket.contains(PollFlags::IN) {
            match guard.read() {
                Ok(_) => {}
                Err(error) if would_block(&error) => {}
                Err(error) => return Err(io::Error::other(error)),
            }
        } else {
            drop(guard);
        }
        if fds[1].revents().contains(PollFlags::IN) {
            match fd_io::read(wake, &mut [0u8; 8]) {
                Ok(_) | Err(Errno::AGAIN | Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

fn would_block(error: &WaylandError) -> bool {
    matches!(error, WaylandError::Io(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted))
}

struct MarkedSource {
    source: Source,
    marker: String,
}

struct Publishing {
    candidate: MarkedSource,
    deadline: Instant,
    reply: oneshot::Sender<()>,
}

struct State {
    globals: Vec<Global>,
    registry_ready: bool,
    ready: bool,
    finished: bool,
    device: Option<Device>,
    selection: Option<Offer>,
    selection_version: u64,
    current_source: Option<MarkedSource>,
    publishing: Option<Publishing>,
    ownership: Arc<Ownership>,
    writers: pipe_io::TransferSlots,
}

impl State {
    fn new(ownership: Arc<Ownership>) -> Self {
        Self {
            globals: Vec::new(),
            registry_ready: false,
            ready: false,
            finished: false,
            device: None,
            selection: None,
            selection_version: 0,
            current_source: None,
            publishing: None,
            ownership,
            writers: pipe_io::TransferSlots::default(),
        }
    }

    fn select(&mut self, offer: Option<Offer>) {
        if let Some(previous) = std::mem::replace(&mut self.selection, offer) {
            previous.destroy();
        }
        self.selection_version += 1;
        if let Some(current) = &self.current_source
            && self.selection.as_ref().and_then(Offer::generation)
                != Some(current.source.generation)
        {
            self.cancelled(current.source.generation);
        }
    }

    fn sources(&self) -> impl Iterator<Item = &MarkedSource> {
        self.current_source
            .iter()
            .chain(self.publishing.iter().map(|pending| &pending.candidate))
    }

    fn generation_for_marker(&self, mime: &str) -> Option<u64> {
        self.sources()
            .find(|offer| offer.marker == mime)
            .map(|offer| offer.source.generation)
    }

    fn offer(
        &mut self,
        source: Source,
        initial: &ClipboardPayloads,
        handle: &QueueHandle<Self>,
        reply: oneshot::Sender<()>,
    ) {
        use std::hash::{BuildHasher as _, RandomState};
        if let Some(device) = &self.device {
            let nonce = RandomState::new().hash_one(source.generation);
            let marker = format!("application/x-file-explorer-selection-{nonce:016x}");
            device.offer(initial, source.generation, &marker, handle);
            self.publishing = Some(Publishing {
                candidate: MarkedSource { source, marker },
                deadline: Instant::now() + READ_TIMEOUT,
                reply,
            });
        }
    }

    fn finish_offer(&mut self, generation: u64, selection: Option<u64>) {
        if self
            .publishing
            .as_ref()
            .is_some_and(|p| p.candidate.source.generation == generation)
            && let Some(pending) = self.publishing.take()
        {
            if selection == Some(generation) {
                self.current_source = Some(pending.candidate);
                let _ = pending.reply.send(());
            } else {
                // A rejected replacement must leave the accepted source live.
                self.ownership.report_lost(generation);
            }
        }
    }

    fn cancelled(&mut self, generation: u64) {
        if self
            .current_source
            .as_ref()
            .is_some_and(|s| s.source.generation == generation)
        {
            self.current_source = None;
        } else if self
            .publishing
            .as_ref()
            .is_some_and(|p| p.candidate.source.generation == generation)
        {
            self.publishing = None;
        } else {
            return;
        }
        self.ownership.report_lost(generation);
    }

    fn serve(&self, generation: u64, mime: String, fd: OwnedFd) {
        if let Some(offer) = self.sources().find(|s| s.source.generation == generation)
            && let Some(payloads) = offer.source.payloads()
        {
            pipe_io::serve(fd, payloads, mime, &self.writers);
        }
    }

    fn receive(&self, request: ReadRequest, deadline: Instant) -> io::Result<Option<Transfer>> {
        let Some(offer) = self
            .selection
            .as_ref()
            .filter(|offer| offer.generation().is_none())
        else {
            return Ok(None);
        };
        let mimes = offer.mimes();
        let Some(mime) = request.choose(mimes, self.selection_version) else {
            return Ok(None);
        };
        pipe_io::remaining(deadline)?;
        let (reader, writer) = pipe_io::reader_pipe()?;
        offer.receive(mime, writer.as_fd());
        Ok(Some(Transfer {
            mime,
            selection: self.selection_version,
            mimes,
            reader,
        }))
    }
}

enum Sync {
    OfferBarrier(u64),
    Registry,
    Device,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => state.globals.push(Global {
                name,
                interface,
                version,
            }),
            wl_registry::Event::GlobalRemove { name } => {
                state.globals.retain(|global| global.name != name)
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, Sync> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        sync: &Sync,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match sync {
            Sync::Registry => state.registry_ready = true,
            Sync::Device => state.ready = true,
            Sync::OfferBarrier(generation) => {
                let selected = state.selection.as_ref().and_then(Offer::generation);
                state.finish_offer(*generation, selected);
            }
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_defaults_to_wayland_0_in_the_runtime_directory() {
        use std::path::Path;
        let runtime = Some("/run/user/1000".into());
        assert_eq!(
            display_path(None, runtime.clone()).unwrap(),
            Path::new("/run/user/1000/wayland-0")
        );
        assert_eq!(
            display_path(Some("wayland-1".into()), runtime.clone()).unwrap(),
            Path::new("/run/user/1000/wayland-1")
        );
        assert_eq!(
            display_path(Some("/tmp/compositor".into()), None).unwrap(),
            Path::new("/tmp/compositor")
        );
        assert!(display_path(None, Some("relative".into())).is_err());
    }
    use crate::file_ops::native_clipboard::NativeClipboard;
    use file_explorer_core::clipboard_formats::{ClipboardMode, encode};

    #[gpui_kit::test]
    async fn waiting_for_the_wayland_worker_uses_the_read_deadline(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (sender, commands) = mpsc::channel();
        let adapter = WaylandClipboard {
            sender,
            wake: Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).unwrap()),
            available: Arc::new(AtomicBool::new(true)),
            readers: pipe_io::TransferSlots::default(),
            executor: cx.executor().clone(),
        };
        let deadline = Instant::now() + READ_TIMEOUT;
        let mut read = adapter.receive(ReadRequest::Preferred, deadline);
        assert!(futures::poll!(&mut read).is_pending());
        let Command::Read { reply, .. } = commands.try_recv().unwrap() else {
            panic!("expected a read request");
        };
        cx.run_until_parked();
        adapter.executor.advance_clock(READ_TIMEOUT);
        cx.run_until_parked();
        assert!(
            matches!(futures::poll!(&mut read), std::task::Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::TimedOut)
        );
        assert!(reply.is_canceled());
    }

    #[gpui_kit::test]
    async fn a_queued_offer_is_not_published_and_a_stopped_worker_releases_waiters(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (sender, commands) = mpsc::channel();
        let adapter = WaylandClipboard {
            sender,
            wake: Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).unwrap()),
            available: Arc::new(AtomicBool::new(true)),
            readers: pipe_io::TransferSlots::default(),
            executor: cx.executor().clone(),
        };
        let payloads = Arc::new(encode(ClipboardMode::Copy, &["/sample".into()]));
        let mut confirmation = adapter.offer(Source::new(1, payloads.clone()), payloads.clone());
        assert!(futures::poll!(&mut confirmation).is_pending());
        let Command::Offer(_, _, reply) = commands.try_recv().unwrap() else {
            panic!("missing offer")
        };
        assert!(futures::poll!(&mut confirmation).is_pending());
        reply.send(()).unwrap();
        assert_eq!(confirmation.await, Ok(()));
        let stopped = adapter.offer(Source::new(2, payloads.clone()), payloads);
        drop(commands);
        assert!(stopped.await.is_err());
    }

    fn receive_gnome(state: &State, generation: u64) -> Vec<u8> {
        let (reader, writer) = pipe_io::reader_pipe().unwrap();
        state.serve(generation, Mime::Gnome.name().into(), writer);
        let slot = pipe_io::TransferSlots::default().try_acquire().unwrap();
        futures::executor::block_on(pipe_io::read_on_thread(
            reader,
            Instant::now() + READ_TIMEOUT,
            Mime::Gnome,
            slot,
        ))
        .unwrap()
    }

    #[test]
    fn wayland_sends_read_the_shared_cut_slot() {
        let (client, _server) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(client).unwrap();
        let queue = connection.new_event_queue();
        let handle = queue.handle();
        let registry = connection.display().get_registry(&handle, ());
        let (ownership, _losses) = NativeClipboard::ownership_channel();
        let mut state = State::new(ownership);
        state.device = Some(
            Device::bind(
                &registry,
                &[
                    Global {
                        name: 1,
                        interface: "wl_seat".into(),
                        version: 1,
                    },
                    Global {
                        name: 2,
                        interface: "ext_data_control_manager_v1".into(),
                        version: 1,
                    },
                ],
                &handle,
            )
            .unwrap(),
        );

        let initial = Arc::new(encode(
            ClipboardMode::Cut,
            &["/moved".into(), "/remaining".into()],
        ));
        let cut = Source::new(1, initial.clone());
        let (reply, mut ack) = oneshot::channel();
        state.offer(cut.clone(), &initial, &handle, reply);
        state.finish_offer(1, Some(1));
        assert_eq!(ack.try_recv().unwrap(), Some(()));
        assert_eq!(
            receive_gnome(&state, 1),
            b"cut\nfile:///moved\nfile:///remaining"
        );
        let selection = state.selection_version;

        cut.set_payloads(None);
        assert!(receive_gnome(&state, 1).is_empty());
        let remaining = Arc::new(encode(ClipboardMode::Cut, &["/remaining".into()]));
        cut.set_payloads(Some(remaining));
        assert_eq!(receive_gnome(&state, 1), b"cut\nfile:///remaining");
        cut.set_payloads(None);
        assert!(receive_gnome(&state, 1).is_empty());
        assert_eq!(
            state
                .current_source
                .as_ref()
                .map(|source| source.source.generation),
            Some(1)
        );
        assert_eq!(state.selection_version, selection);

        let next = Arc::new(encode(ClipboardMode::Copy, &["/new".into()]));
        let marker = state.current_source.as_ref().unwrap().marker.clone();
        let (reply, mut ack) = oneshot::channel();
        cut.set_payloads(Some(initial));
        state.offer(Source::new(2, next.clone()), &next, &handle, reply);
        assert_eq!(state.generation_for_marker(&marker), Some(1));
        assert_eq!(
            receive_gnome(&state, 1),
            b"cut\nfile:///moved\nfile:///remaining"
        );
        state.finish_offer(2, Some(1));
        assert!(ack.try_recv().is_err());
        assert_eq!(state.generation_for_marker(&marker), Some(1));
        assert_eq!(
            receive_gnome(&state, 1),
            b"cut\nfile:///moved\nfile:///remaining"
        );
        assert!(receive_gnome(&state, 2).is_empty());
        state.offer(
            Source::new(3, next.clone()),
            &next,
            &handle,
            oneshot::channel().0,
        );
        state.cancelled(1);
        state.finish_offer(3, Some(3));
        assert_eq!(receive_gnome(&state, 3), b"copy\nfile:///new");
        assert!(receive_gnome(&state, 1).is_empty());
    }
}
