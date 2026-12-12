mod paste;
#[cfg(target_os = "linux")]
mod wayland;

pub(super) use paste::NativePaste;

use file_explorer_core::clipboard_formats::{
    ClipboardFiles, ClipboardMode, ClipboardPayloads, GNOME_FILES, KDE_CUT_SELECTION, URI_LIST,
    parse_gnome, parse_kde_cut, parse_uri_list,
};
use futures::{
    FutureExt as _,
    channel::{mpsc, oneshot},
    future::{BoxFuture, Shared},
};
use gpui_kit::Global;
use std::cell::RefCell;
use std::io;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

const READ_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
enum Mime {
    Gnome = 1,
    UriList = 2,
    KdeCut = 4,
}

impl Mime {
    fn name(self) -> &'static str {
        match self {
            Self::Gnome => GNOME_FILES,
            Self::UriList => URI_LIST,
            Self::KdeCut => KDE_CUT_SELECTION,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct MimeTypes(u8);

impl MimeTypes {
    fn contains(self, mime: Mime) -> bool {
        self.0 & mime as u8 != 0
    }
}

enum ReadRequest {
    Preferred,
    FromSelection { selection: u64, mime: Mime },
}

impl ReadRequest {
    fn choose(self, mimes: MimeTypes, current: u64) -> Option<Mime> {
        match self {
            Self::Preferred => [Mime::Gnome, Mime::UriList]
                .into_iter()
                .find(|&mime| mimes.contains(mime)),
            Self::FromSelection { selection, mime }
                if selection == current && mimes.contains(mime) =>
            {
                Some(mime)
            }
            Self::FromSelection { .. } => None,
        }
    }
}

struct Received {
    mime: Mime,
    selection: u64,
    mimes: MimeTypes,
    bytes: io::Result<Vec<u8>>,
}

#[derive(Clone)]
struct Source {
    generation: u64,
    payloads: Arc<Mutex<Option<Arc<ClipboardPayloads>>>>,
}

impl Source {
    fn new(generation: u64, payloads: Arc<ClipboardPayloads>) -> Self {
        Self {
            generation,
            payloads: Arc::new(Mutex::new(Some(payloads))),
        }
    }

    fn payloads(&self) -> Option<Arc<ClipboardPayloads>> {
        self.payloads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_payloads(&self, payloads: Option<Arc<ClipboardPayloads>>) {
        let previous = std::mem::replace(
            &mut *self.payloads.lock().unwrap_or_else(PoisonError::into_inner),
            payloads,
        );
        drop(previous);
    }
}

trait Adapter: Send + Sync {
    fn offer(&self, source: Source, initial: Arc<ClipboardPayloads>) -> oneshot::Receiver<()>;
    fn available(&self) -> bool;
    fn rejected(&self, _generation: u64) {}
    fn receive(
        &self,
        request: ReadRequest,
        deadline: Instant,
    ) -> BoxFuture<'_, io::Result<Option<Received>>>;
}

struct Ownership {
    lost: AtomicU64,
    notify: mpsc::UnboundedSender<u64>,
}

impl Ownership {
    fn report_lost(&self, generation: u64) {
        self.lost.fetch_max(generation, Ordering::Release);
        self.notify.unbounded_send(generation).ok();
    }

    fn is_lost(&self, generation: u64) -> bool {
        generation != 0 && generation <= self.lost.load(Ordering::Acquire)
    }
}

/// File clipboard adapter installed by the app binary or by a test.
pub struct NativeClipboard {
    adapter: Arc<dyn Adapter>,
    ownership: Arc<Ownership>,
    losses: RefCell<Option<mpsc::UnboundedReceiver<u64>>>,
}

impl Global for NativeClipboard {}

impl NativeClipboard {
    #[cfg(target_os = "linux")]
    pub fn wayland(cx: &gpui_kit::App) -> io::Result<Self> {
        if cx.compositor_name() != "Wayland" {
            return Err(io::Error::other("no Wayland session"));
        }
        Self::connect_display(cx)
    }

    /// Start a worker for WAYLAND_DISPLAY, including on an offscreen GPUI host.
    /// The connection is asynchronous. Success here means the worker started.
    /// A later connection failure disables native exchange and keeps local paste.
    #[cfg(target_os = "linux")]
    pub fn connect_display(cx: &gpui_kit::App) -> io::Result<Self> {
        let (ownership, losses) = Self::ownership_channel();
        let adapter = Arc::new(wayland::WaylandClipboard::start(
            ownership.clone(),
            cx.background_executor().clone(),
        )?);
        Ok(Self {
            adapter,
            ownership,
            losses: RefCell::new(Some(losses)),
        })
    }

    pub fn recording() -> (Self, ClipboardRecorder) {
        let (ownership, losses) = Self::ownership_channel();
        let recorder = ClipboardRecorder {
            state: Arc::default(),
            ownership: ownership.clone(),
        };
        (
            Self {
                adapter: Arc::new(recorder.clone()),
                ownership,
                losses: RefCell::new(Some(losses)),
            },
            recorder,
        )
    }

    fn ownership_channel() -> (Arc<Ownership>, mpsc::UnboundedReceiver<u64>) {
        let (notify, losses) = mpsc::unbounded();
        (
            Arc::new(Ownership {
                lost: AtomicU64::new(0),
                notify,
            }),
            losses,
        )
    }
}

#[derive(Clone, Debug)]
pub struct RecordedOffer {
    pub generation: u64,
    pub payloads: ClipboardPayloads,
}

#[derive(Clone)]
pub struct ClipboardRecorder {
    state: Arc<Mutex<Recording>>,
    ownership: Arc<Ownership>,
}

#[derive(Default)]
struct Recording {
    offers: Vec<RecordedOffer>,
    active: Option<Source>,
    gnome: Option<Vec<u8>>,
    uri_list: Option<Vec<u8>>,
    kde_cut: Option<Vec<u8>>,
    selection: u64,
    read_gate: Option<Shared<oneshot::Receiver<()>>>,
    next_offer: Option<oneshot::Receiver<()>>,
}

impl ClipboardRecorder {
    pub fn offers(&self) -> Vec<RecordedOffer> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .offers
            .clone()
    }

    pub fn lose_selection(&self, generation: u64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state
            .active
            .as_ref()
            .is_some_and(|source| source.generation == generation)
        {
            state.active = None;
        }
        self.ownership.report_lost(generation);
    }

    pub fn active_generation(&self) -> Option<u64> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .as_ref()
            .map(|source| source.generation)
    }

    pub fn active_payloads(&self) -> Option<ClipboardPayloads> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .as_ref()?
            .payloads()
            .as_deref()
            .cloned()
    }

    pub fn pause_next_offer(&self) -> oneshot::Sender<()> {
        let (send, receive) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_offer = Some(receive);
        send
    }

    pub fn pause_reads(&self) -> oneshot::Sender<()> {
        let (resume, gate) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .read_gate = Some(gate.shared());
        resume
    }

    pub fn set_foreign(
        &self,
        gnome: Option<Vec<u8>>,
        uri_list: Option<Vec<u8>>,
        kde_cut: Option<Vec<u8>>,
    ) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(source) = state.active.take() {
            self.ownership.report_lost(source.generation);
        }
        state.selection += 1;
        state.gnome = gnome;
        state.uri_list = uri_list;
        state.kde_cut = kde_cut;
    }
}

impl Adapter for ClipboardRecorder {
    fn rejected(&self, generation: u64) {
        self.lose_selection(generation);
    }

    fn offer(&self, source: Source, initial: Arc<ClipboardPayloads>) -> oneshot::Receiver<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.selection += 1;
        state.gnome = None;
        state.uri_list = None;
        state.kde_cut = None;
        state.offers.push(RecordedOffer {
            generation: source.generation,
            payloads: initial.as_ref().clone(),
        });
        state.active = Some(source);
        if let Some(confirmation) = state.next_offer.take() {
            return confirmation;
        }
        let (reply, published) = oneshot::channel();
        let _ = reply.send(());
        published
    }

    fn available(&self) -> bool {
        true
    }

    fn receive(
        &self,
        request: ReadRequest,
        _deadline: Instant,
    ) -> BoxFuture<'_, io::Result<Option<Received>>> {
        Box::pin(async move {
            let (gate, received) = {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.active.is_some() {
                    return Ok(None);
                }
                let contents = [
                    (Mime::Gnome, &state.gnome),
                    (Mime::UriList, &state.uri_list),
                    (Mime::KdeCut, &state.kde_cut),
                ];
                let mimes = MimeTypes(
                    contents
                        .iter()
                        .filter(|(_, bytes)| bytes.is_some())
                        .fold(0, |bits, &(mime, _)| bits | mime as u8),
                );
                let Some(mime) = request.choose(mimes, state.selection) else {
                    return Ok(None);
                };
                let bytes = match mime {
                    Mime::Gnome => &state.gnome,
                    Mime::UriList => &state.uri_list,
                    Mime::KdeCut => &state.kde_cut,
                };
                let received = bytes.clone().map(|bytes| Received {
                    mime,
                    selection: state.selection,
                    mimes,
                    bytes: Ok(bytes),
                });
                (state.read_gate.clone(), received)
            };
            if let Some(gate) = gate {
                gate.await.ok();
            }
            Ok(received)
        })
    }
}

async fn read_files(adapter: &dyn Adapter) -> io::Result<Option<ClipboardFiles>> {
    let deadline = Instant::now() + READ_TIMEOUT;
    let Some(preferred) = adapter.receive(ReadRequest::Preferred, deadline).await? else {
        return Ok(None);
    };
    match preferred.mime {
        Mime::Gnome => {}
        Mime::UriList => return read_uri_list(adapter, preferred, deadline).await.map(Some),
        Mime::KdeCut => return Ok(None),
    }
    let files = preferred.bytes.map(|bytes| parse_gnome(&bytes));
    if matches!(&files, Ok(Some(files)) if !files.paths.is_empty()) {
        return files;
    }
    if preferred.mimes.contains(Mime::UriList)
        && Instant::now() < deadline
        && let Some(fallback) = adapter
            .receive(
                ReadRequest::FromSelection {
                    selection: preferred.selection,
                    mime: Mime::UriList,
                },
                deadline,
            )
            .await?
    {
        let fallback = read_uri_list(adapter, fallback, deadline).await?;
        if !fallback.paths.is_empty() || matches!(&files, Ok(None) | Err(_)) {
            return Ok(Some(fallback));
        }
        return files.map(|files| {
            files.map(|mut files| {
                files.skipped = files.skipped.max(fallback.skipped);
                files
            })
        });
    }
    files
}

async fn read_uri_list(
    adapter: &dyn Adapter,
    received: Received,
    deadline: Instant,
) -> io::Result<ClipboardFiles> {
    let mut files = parse_uri_list(&received.bytes?);
    if !files.paths.is_empty()
        && received.mimes.contains(Mime::KdeCut)
        && Instant::now() < deadline
        && let Ok(Some(marker)) = adapter
            .receive(
                ReadRequest::FromSelection {
                    selection: received.selection,
                    mime: Mime::KdeCut,
                },
                deadline,
            )
            .await
        && let Ok(bytes) = marker.bytes
        && parse_kde_cut(&bytes)
    {
        files.mode = ClipboardMode::Cut;
    }
    Ok(files)
}
