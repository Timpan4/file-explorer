//! Grid thumbnails: decodes images on the background executor and keeps the results,
//! ready for the GPU, in a bounded least-recently-used cache.
//!
//! The cache holds `Arc<RenderImage>` rather than the decoded pixels that
//! `file_explorer_fs::thumbnails::ThumbnailCache` stores. Each `RenderImage` carries
//! its own atlas id, so a tile must get the same `Arc` on every frame, and an evicted
//! image must be released from the atlas, which needs to know what was evicted.

use crate::inspector;
use file_explorer_fs::thumbnails::{
    ThumbnailKey, ThumbnailLimits, ThumbnailStore, generate_cached_thumbnail,
};
use file_explorer_fs::{CancelFlag, FsError};
use gpui_kit::{App, AppContext as _, Context, RenderImage, Subscription, Task};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Clone)]
pub struct DiskCache {
    store: ThumbnailStore,
    available: bool,
}
impl DiskCache {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            store: ThumbnailStore::new(directory),
            available: true,
        }
    }
    pub(crate) fn available(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|cache| cache.available)
    }
    fn refresh(cx: &mut App) {
        let Some(cache) = cx.try_global::<Self>() else {
            return;
        };
        // Always read the current generation. A disabled cache may still
        // have a decoder finishing on a background worker.
        let available = cache.store.available();
        if available != cache.available {
            cx.global_mut::<Self>().available = available;
        }
    }

    pub(crate) fn configure(enabled: bool, cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        let cache = cx.global_mut::<Self>();
        if !enabled {
            let retiring = cache.store.reset();
            cache.available = true;
            cx.background_spawn(async move { retiring.revoke() })
                .detach();
            return;
        }
        #[cfg(target_os = "linux")]
        {
            let store = cache.store.clone();
            let probe = cx.background_spawn(async move { store.probe() });
            cx.spawn(async move |cx| {
                probe.await;
                cx.update(Self::refresh);
            })
            .detach();
        }
    }
}
impl gpui_kit::Global for DiskCache {}

/// The inspector's image bounds (16 MiB files, 25 million source pixels), so a file
/// that previews there also gets a tile thumbnail.
pub const LIMITS: ThumbnailLimits = ThumbnailLimits {
    max_file_bytes: inspector::LIMITS.max_image_bytes,
    max_source_pixels: inspector::LIMITS.max_image_pixels,
};

/// Entries kept when fewer tiles are visible. The Wave 5A brief sets 256.
pub const CAPACITY: usize = 256;

/// Admits half as many decodes as there are background workers. A 25 megapixel source
/// takes about 100 MB while it decodes, and listings and searches share the workers.
/// Waiting is asynchronous, so a dropped request also leaves the queue.
#[derive(Clone)]
struct DecodeSlots(async_channel::Sender<()>, async_channel::Receiver<()>);

impl gpui_kit::Global for DecodeSlots {}

impl Default for DecodeSlots {
    fn default() -> Self {
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self::new((workers / 2).max(1))
    }
}

impl DecodeSlots {
    fn new(limit: usize) -> Self {
        let (send, receive) = async_channel::bounded(limit);
        Self(send, receive)
    }

    async fn acquire(&self) -> DecodeSlot {
        self.0.send(()).await.expect("slot receiver stays open");
        DecodeSlot(self.1.clone())
    }
}

struct DecodeSlot(async_channel::Receiver<()>);

impl Drop for DecodeSlot {
    fn drop(&mut self) {
        let _ = self.0.try_recv();
    }
}

/// What a tile can show for one key.
#[derive(Clone)]
pub enum Thumbnail {
    /// Decoding has not finished.
    Pending,
    Ready(Arc<RenderImage>),
    /// Not decodable within [`LIMITS`]; the tile keeps its type icon.
    Unavailable,
}

/// Which folder and output size the in-flight requests belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    dir: PathBuf,
    max_edge: u32,
}

pub struct Thumbnails {
    /// Least recently used first. `None` records a file that has no thumbnail, so it
    /// is not decoded again on every frame.
    entries: VecDeque<(ThumbnailKey, Option<Arc<RenderImage>>)>,
    /// Tiles the grid showed in its last frame. The cache never shrinks below this,
    /// so a visible thumbnail is never evicted to make room for another visible one.
    visible: usize,
    in_flight: HashMap<ThumbnailKey, Task<()>>,
    scope: Option<Scope>,
    /// Shared by every request in the current scope; set when the scope ends.
    cancel: Arc<CancelFlag>,
    _release: Subscription,
}

impl Thumbnails {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let release = cx.on_release(|this, cx| {
            for image in this.entries.drain(..).filter_map(|(_, image)| image) {
                release_image(image, cx);
            }
        });
        Self {
            entries: VecDeque::new(),
            visible: 0,
            in_flight: HashMap::new(),
            scope: None,
            cancel: Arc::default(),
            _release: release,
        }
    }

    /// Starts a scope for `dir` at `max_edge`. Requests from another folder or size are
    /// cancelled; their finished thumbnails stay cached.
    pub(crate) fn enter(&mut self, dir: &Path, max_edge: u32, visible: usize) {
        self.visible = visible;
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| scope.dir == dir && scope.max_edge == max_edge)
        {
            return;
        }
        self.cancel_requests();
        self.scope = Some(Scope {
            dir: dir.to_path_buf(),
            max_edge,
        });
    }

    /// Stops every running request, for example when the grid closes. No tile is
    /// visible then, so the cache shrinks back to [`CAPACITY`].
    pub fn cancel(&mut self, cx: &mut App) {
        self.cancel_requests();
        self.scope = None;
        self.visible = 0;
        self.trim(cx);
    }

    /// Evicts the least recently used results beyond what the visible tiles need.
    /// Not called while the grid renders: `uniform_list` also renders a single row
    /// to measure it, which would report far fewer visible tiles than are shown.
    fn trim(&mut self, cx: &mut App) {
        while self.entries.len() > CAPACITY.max(self.visible) {
            if let Some((_, Some(image))) = self.entries.pop_front() {
                release_image(image, cx);
            }
        }
    }

    fn cancel_requests(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.in_flight.clear();
    }

    /// The cached result for `key`, or starts decoding it once.
    pub(crate) fn request(&mut self, key: ThumbnailKey, cx: &mut Context<Self>) -> Thumbnail {
        if let Some(thumbnail) = self.cached(&key) {
            return thumbnail;
        }
        if self.in_flight.contains_key(&key) {
            return Thumbnail::Pending;
        }
        let cancel = self.cancel.clone();
        let path = key.path.clone();
        let max_edge = key.max_edge;
        let cache = cx
            .try_global::<DiskCache>()
            .filter(|_| crate::preferences::current(cx).is_some_and(|p| p.disk_thumbnails))
            .cloned();
        let slots = cx.default_global::<DecodeSlots>().clone();
        let work = cx.background_spawn(async move {
            let _slot = slots.acquire().await;
            let thumbnail = generate_cached_thumbnail(
                cache.as_ref().map(|d| &d.store),
                &path,
                max_edge,
                &LIMITS,
                &cancel,
            )?;
            Ok::<_, FsError>(thumbnail.and_then(|thumbnail| {
                inspector::image::render_image(
                    thumbnail.width,
                    thumbnail.height,
                    thumbnail.bgra_pixels,
                )
            }))
        });
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let result = work.await;
                cx.update(DiskCache::refresh);
                this.update(cx, |this, cx| this.finish(key, result, cx))
                    .ok();
            }
        });
        self.in_flight.insert(key, task);
        Thumbnail::Pending
    }

    /// The cached result for `key`, marked most recently used. Starts no decode.
    pub(crate) fn cached(&mut self, key: &ThumbnailKey) -> Option<Thumbnail> {
        let index = self.entries.iter().rposition(|(cached, _)| cached == key)?;
        let entry = self.entries.remove(index)?;
        let thumbnail = match &entry.1 {
            Some(image) => Thumbnail::Ready(image.clone()),
            None => Thumbnail::Unavailable,
        };
        self.entries.push_back(entry);
        Some(thumbnail)
    }

    fn finish(
        &mut self,
        key: ThumbnailKey,
        result: Result<Option<Arc<RenderImage>>, FsError>,
        cx: &mut Context<Self>,
    ) {
        // A cancelled request was removed from `in_flight` when its scope ended.
        if self.in_flight.remove(&key).is_none() {
            return;
        }
        let image = match result {
            Ok(image) => image,
            Err(FsError::Cancelled) => return,
            Err(_) => None,
        };
        self.entries.push_back((key, image));
        self.trim(cx);
        cx.notify();
    }

    /// Requests still decoding.
    pub fn pending(&self) -> usize {
        self.in_flight.len()
    }

    /// Whether a decoded thumbnail of `path` is cached at any size.
    pub fn is_ready(&self, path: &Path) -> bool {
        self.entries
            .iter()
            .any(|(key, image)| key.path == path && image.is_some())
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        // Dropping a task does not stop a decode already running on a worker.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Frees an image's atlas texture once the current window update ends; during an
/// update that window is absent from the app's window list.
fn release_image(image: Arc<RenderImage>, cx: &mut App) {
    cx.defer(move |cx| cx.drop_image(image, None));
}

#[cfg(test)]
mod tests {
    use super::{CAPACITY, DecodeSlots, Thumbnails};
    use file_explorer_fs::thumbnails::ThumbnailKey;
    use futures::FutureExt as _;
    use gpui_kit::{AppContext as _, TestAppContext};
    use std::path::Path;

    fn key(index: usize) -> ThumbnailKey {
        ThumbnailKey {
            path: Path::new("/pictures").join(format!("{index}.png")),
            modified: None,
            size: 0,
            max_edge: 64,
        }
    }

    #[test]
    fn decodes_past_the_limit_wait_and_leave_the_queue_when_dropped() {
        let slots = DecodeSlots::new(1);
        let first = slots.acquire().now_or_never().expect("a free slot");
        let mut abandoned = Box::pin(slots.acquire());
        assert!(abandoned.as_mut().now_or_never().is_none());
        drop(abandoned);
        drop(first);
        let next = slots.acquire().now_or_never();
        assert!(next.is_some(), "the dropped request kept a slot");
        assert!(slots.acquire().now_or_never().is_none());
    }

    #[gpui_kit::test]
    fn closing_the_grid_shrinks_the_cache_to_capacity(cx: &mut TestAppContext) {
        let thumbnails = cx.new(Thumbnails::new);
        let wide = CAPACITY + 40;
        cx.update(|cx| {
            thumbnails.update(cx, |thumbnails, cx| {
                // A viewport with more tiles than the capacity keeps them all.
                thumbnails.enter(Path::new("/pictures"), 64, wide);
                thumbnails
                    .entries
                    .extend((0..wide).map(|index| (key(index), None)));
                thumbnails.trim(cx);
                assert_eq!(thumbnails.entries.len(), wide);

                thumbnails.cancel(cx);
                assert_eq!(thumbnails.entries.len(), CAPACITY);
                assert!(thumbnails.cached(&key(wide - 1)).is_some());
                assert!(thumbnails.cached(&key(0)).is_none());
            })
        });
    }
}
