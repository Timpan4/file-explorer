mod pipe_io;
mod protocol;

use protocol::{Device, Offer};

use super::{Adapter, CutUpdate, Mime, MimeTypes, Ownership, READ_TIMEOUT, ReadRequest, Received};
use file_explorer_core::clipboard_formats::ClipboardMode;
use futures::{channel::oneshot, future::BoxFuture};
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
    Offer(ClipboardMode, Arc<Vec<PathBuf>>, u64),
    UpdateCut(CutUpdate),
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
}

impl WaylandClipboard {
    pub(super) fn start(ownership: Arc<Ownership>) -> io::Result<Self> {
        let (sender, commands) = mpsc::channel();
        let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
        let available = Arc::new(AtomicBool::new(true));
        let (worker_wake, worker_available) = (wake.clone(), available.clone());
        thread::Builder::new()
            .name("file-clipboard-wayland".into())
            .spawn(move || {
                let mut state = State::new(ownership);
                let result = run(&mut state, &worker_wake, commands);
                if let Some(pending) = state.pending_cut {
                    state.ownership.report_lost(pending.update.generation);
                }
                if let Some(generation) = state.current_source {
                    state.ownership.report_lost(generation);
                }
                worker_available.store(false, Ordering::Release);
                if let Err(error) = result {
                    eprintln!("Native file clipboard unavailable: {error}");
                }
            })?;
        Ok(Self {
            sender,
            wake,
            available,
            readers: pipe_io::TransferSlots::default(),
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

    fn offer(&self, mode: ClipboardMode, paths: Arc<Vec<PathBuf>>, generation: u64) -> bool {
        self.available() && self.send(Command::Offer(mode, paths, generation))
    }

    fn update_cut(&self, update: CutUpdate) -> bool {
        self.available() && self.send(Command::UpdateCut(update))
    }

    fn receive(
        &self,
        request: ReadRequest,
        deadline: Instant,
    ) -> BoxFuture<'_, io::Result<Option<Received>>> {
        Box::pin(async move {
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
            let Some(transfer) = result.await.map_err(|_| io::ErrorKind::NotConnected)?? else {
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

fn connect_to_display() -> io::Result<Connection> {
    let display = std::env::var_os("WAYLAND_DISPLAY")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("no Wayland display"))?;
    let path = if display.is_absolute() {
        display
    } else {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other("no Wayland runtime directory"))?;
        runtime.join(display)
    };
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
        if state.pending_cut.as_ref().is_some_and(|cut| cut.synced)
            && let Some(cut) = state.pending_cut.take()
        {
            state.update_cut(cut.update, &handle);
        }
        if state.ready && state.pending_cut.is_none() {
            for command in commands.try_iter() {
                match command {
                    Command::Offer(mode, paths, generation) => {
                        state.select(None);
                        if let Some(device) = &state.device {
                            device.offer(mode, &paths, generation, &handle);
                            state.current_source = Some(generation);
                        }
                    }
                    Command::UpdateCut(update) => {
                        if state.current_source != Some(update.expected) {
                            state.ownership.report_lost(update.generation);
                            continue;
                        }
                        // Process cancellation already sent by the compositor before replacing.
                        display.sync(&handle, Sync::Cut);
                        state.pending_cut = Some(PendingCut {
                            update,
                            deadline: Instant::now() + READ_TIMEOUT,
                            synced: false,
                        });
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
        let deadline = if state.ready {
            state.pending_cut.as_ref().map(|cut| cut.deadline)
        } else {
            Some(startup_deadline)
        };
        let timeout = deadline.map(pipe_io::remaining).transpose()?;
        let mut fds = [
            PollFd::new(&connection, socket_flags),
            PollFd::new(wake, PollFlags::IN),
        ];
        match poll(&mut fds, timeout.as_ref()) {
            Ok(0) if state.ready => {
                // The compositor did not confirm ownership in time. Stop serving the
                // old cut, which may name moved paths, and treat it as lost rather
                // than ending the client.
                if let Some(cut) = state.pending_cut.take() {
                    state.current_source = None;
                    state.ownership.report_lost(cut.update.generation);
                }
                continue;
            }
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Wayland clipboard setup timed out",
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

struct State {
    globals: Vec<Global>,
    registry_ready: bool,
    ready: bool,
    finished: bool,
    device: Option<Device>,
    selection: Option<Offer>,
    selection_version: u64,
    current_source: Option<u64>,
    pending_cut: Option<PendingCut>,
    ownership: Arc<Ownership>,
    writers: pipe_io::TransferSlots,
}

struct PendingCut {
    update: CutUpdate,
    deadline: Instant,
    synced: bool,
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
            pending_cut: None,
            ownership,
            writers: pipe_io::TransferSlots::default(),
        }
    }

    fn select(&mut self, offer: Option<Offer>) {
        if let Some(previous) = std::mem::replace(&mut self.selection, offer) {
            previous.destroy();
        }
        self.selection_version += 1;
    }

    fn cancelled(&mut self, generation: u64) {
        if self.current_source == Some(generation) {
            self.current_source = None;
            self.ownership.report_lost(generation);
        }
    }

    fn update_cut(&mut self, update: CutUpdate, handle: &QueueHandle<Self>) {
        if self.current_source != Some(update.expected) {
            self.ownership.report_lost(update.generation);
            return;
        }
        self.select(None);
        if let Some(device) = &self.device {
            if let Some(paths) = update.remaining {
                device.offer(ClipboardMode::Cut, &paths, update.generation, handle);
                self.current_source = Some(update.generation);
            } else {
                device.clear_selection();
                self.current_source = None;
            }
        }
    }

    fn receive(&self, request: ReadRequest, deadline: Instant) -> io::Result<Option<Transfer>> {
        let Some(offer) = self
            .selection
            .as_ref()
            .filter(|_| self.current_source.is_none())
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
    Registry,
    Device,
    Cut,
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
            Sync::Cut => {
                if let Some(cut) = &mut state.pending_cut {
                    cut.synced = true;
                }
            }
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
