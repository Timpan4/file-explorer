mod pipe_io;
mod protocol;

use protocol::{Device, Offer};

use super::{Adapter, CutUpdate, Mime, MimeTypes, Ownership, READ_TIMEOUT, ReadRequest, Received};
use file_explorer_core::clipboard_formats::{ClipboardMode, ClipboardPayloads, encode};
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
                if let Some(source) = state.current_source {
                    state.ownership.report_lost(source.generation);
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
        if state.ready {
            for command in commands.try_iter() {
                match command {
                    Command::Offer(mode, paths, generation) => {
                        state.offer(mode, &paths, generation, &handle);
                    }
                    Command::UpdateCut(update) => state.update_cut(update),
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
        let timeout = if state.ready {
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
    current_source: Option<Source>,
    ownership: Arc<Ownership>,
    writers: pipe_io::TransferSlots,
}

struct Source {
    generation: u64,
    payloads: Option<Arc<ClipboardPayloads>>,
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

    fn offer(
        &mut self,
        mode: ClipboardMode,
        paths: &[PathBuf],
        generation: u64,
        handle: &QueueHandle<Self>,
    ) {
        self.select(None);
        if let Some(device) = &self.device {
            let payloads = Arc::new(encode(mode, paths));
            device.offer(&payloads, generation, handle);
            self.current_source = Some(Source {
                generation,
                payloads: Some(payloads),
            });
        }
    }

    fn cancelled(&mut self, generation: u64) {
        if self
            .current_source
            .as_ref()
            .is_some_and(|source| source.generation == generation)
        {
            self.current_source = None;
            self.ownership.report_lost(generation);
        }
    }

    fn update_cut(&mut self, update: CutUpdate) {
        if let Some(source) = &mut self.current_source
            && source.generation == update.generation
        {
            source.payloads = update
                .remaining
                .map(|paths| Arc::new(encode(ClipboardMode::Cut, &paths)));
        }
    }

    fn serve(&self, generation: u64, mime: String, fd: OwnedFd) {
        if let Some(source) = &self.current_source
            && source.generation == generation
            && let Some(payloads) = &source.payloads
        {
            pipe_io::serve(fd, payloads.clone(), mime, &self.writers);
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
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_ops::native_clipboard::NativeClipboard;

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
    fn cut_source_serves_updated_payload_until_the_next_offer() {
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

        state.offer(
            ClipboardMode::Cut,
            &["/moved".into(), "/remaining".into()],
            1,
            &handle,
        );
        assert_eq!(
            receive_gnome(&state, 1),
            b"cut\nfile:///moved\nfile:///remaining"
        );
        let selection = state.selection_version;

        state.update_cut(CutUpdate {
            generation: 1,
            remaining: Some(Arc::new(vec!["/remaining".into()])),
        });
        assert_eq!(receive_gnome(&state, 1), b"cut\nfile:///remaining");
        state.update_cut(CutUpdate {
            generation: 1,
            remaining: None,
        });
        assert!(receive_gnome(&state, 1).is_empty());
        assert_eq!(
            state
                .current_source
                .as_ref()
                .map(|source| source.generation),
            Some(1)
        );
        assert_eq!(state.selection_version, selection);

        state.offer(ClipboardMode::Copy, &["/new".into()], 2, &handle);
        state.cancelled(1);
        state.update_cut(CutUpdate {
            generation: 1,
            remaining: None,
        });
        assert_eq!(receive_gnome(&state, 2), b"copy\nfile:///new");
        assert!(receive_gnome(&state, 1).is_empty());
    }
}
