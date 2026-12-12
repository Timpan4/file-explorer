//! The inspector dock: metadata and a bounded preview of the active pane's cursor
//! entry. It follows one pane at a time; the workspace re-points it when the active
//! panel or tab changes.

pub(crate) mod image;
mod properties;
pub(crate) use properties::EditDisplayedMode;
mod text_preview;

use crate::actions::ToggleInspector;
use crate::format;
use crate::glass::Glass;
use crate::motion::{self, Enter, Speed};
use crate::overlay::ROW_TEXT;
use crate::pane::Pane;
use crate::panel::{BAR_HEIGHT, CHROME_TEXT};
use file_explorer_core::{Entry, EntryKind};
use file_explorer_fs::{
    CancelFlag, FileInspection, FsError, InspectKind, InspectLimits, PreviewContent,
    inspector::inspect_with_media,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::{
    Action as _, AnyElement, AppContext as _, Context, Div, Entity, EntityId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, RenderImage, SharedString,
    Styled as _, Subscription, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

/// Dock width in logical pixels.
pub const WIDTH: f32 = 300.0;

/// Preview bounds chosen in the Wave 2A brief: the first 64 KiB of a text file,
/// image files up to 16 MiB, and decoded images up to 25 million pixels.
pub const LIMITS: InspectLimits = InspectLimits {
    max_text_bytes: 64 * 1024,
    max_image_bytes: 16 * 1024 * 1024,
    max_image_pixels: 25_000_000,
};

/// What the followed pane asks the dock to show.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Empty,
    Many(usize),
    One(Request),
}

/// One inspection. A newer revision of the same path is a new request, so a refresh
/// or metadata pass re-reads the entry.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    pane: EntityId,
    path: PathBuf,
    revision: u64,
    media: bool,
}

/// What the dock currently shows, for tests and tooling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status<'a> {
    /// No cursor row.
    Empty,
    /// More than one entry selected.
    Many(usize),
    /// An inspection of this path is running.
    Loading(&'a Path),
    /// The snapshot of this path is current.
    Ready(&'a Path),
}

/// The last finished inspection, converted for rendering. Only one is kept.
struct Snapshot {
    path: PathBuf,
    details: Option<Details>,
    preview: Preview,
}

struct Details {
    kind: InspectKind,
    kind_label: SharedString,
    size: Option<u64>,
    mode: Option<u32>,
    identity: Option<file_explorer_fs::properties::Identity>,
    uid: Option<u32>,
    gid: Option<u32>,
    modified: Option<SystemTime>,
    accessed: Option<SystemTime>,
    created: Option<SystemTime>,
    symlink_target: Option<SharedString>,
}

enum Preview {
    PropertiesOnly,
    Text {
        text: SharedString,
        truncated: bool,
        line_count: usize,
    },
    Image {
        image: Arc<RenderImage>,
        width: u32,
        height: u32,
    },
    Status(SharedString),
}

impl Snapshot {
    fn from_archive_entry(path: PathBuf, entry: &Entry) -> Self {
        let kind = match entry.kind {
            EntryKind::File => InspectKind::File,
            EntryKind::Directory => InspectKind::Directory,
            EntryKind::Symlink | EntryKind::SymlinkToDirectory => InspectKind::Symlink,
            EntryKind::Other => InspectKind::Other,
        };
        Self {
            details: Some(Details {
                kind,
                kind_label: kind_label(kind, &path),
                size: entry.metadata.map(|metadata| metadata.size),
                mode: None,
                identity: None,
                uid: None,
                gid: None,
                modified: entry.metadata.and_then(|metadata| metadata.modified),
                accessed: None,
                created: None,
                symlink_target: None,
            }),
            path,
            preview: Preview::PropertiesOnly,
        }
    }

    /// Runs on the background executor: copies text into a shared string and wraps
    /// pixels in a GPUI image so the UI thread only swaps a pointer.
    fn from_inspection(inspection: FileInspection) -> Self {
        let preview = match inspection.preview {
            PreviewContent::Text {
                text,
                truncated,
                line_count,
            } => Preview::Text {
                // GPUI text does not expand tabs.
                text: text.replace('\t', "    ").into(),
                truncated,
                line_count,
            },
            PreviewContent::Image {
                width,
                height,
                bgra_pixels,
            } => match image::render_image(width, height, bgra_pixels) {
                Some(image) => Preview::Image {
                    image,
                    width,
                    height,
                },
                None => Preview::Status("Preview failed: image data is incomplete".into()),
            },
            PreviewContent::Directory => Preview::Status("No preview for folders".into()),
            PreviewContent::Symlink => Preview::Status("Links are not followed".into()),
            PreviewContent::Binary { byte_len } => {
                Preview::Status(format!("Binary file, {}", format::size(byte_len)).into())
            }
            PreviewContent::TooLarge { size } => Preview::Status(
                format!("Image too large to preview ({})", format::size(size)).into(),
            ),
            PreviewContent::Unsupported(message) => {
                Preview::Status(format!("No preview: {message}").into())
            }
            PreviewContent::Error(message) => {
                Preview::Status(format!("Preview failed: {message}").into())
            }
        };
        Self {
            details: Some(Details {
                kind: inspection.kind,
                kind_label: kind_label(inspection.kind, &inspection.path),
                size: Some(inspection.size),
                mode: inspection.mode,
                identity: Some(inspection.identity),
                uid: inspection.uid,
                gid: inspection.gid,
                modified: inspection.modified,
                accessed: inspection.accessed,
                created: inspection.created,
                symlink_target: inspection
                    .symlink_target
                    .map(|target| target.to_string_lossy().into_owned().into()),
            }),
            path: inspection.path,
            preview,
        }
    }

    fn failed(path: PathBuf, error: &FsError) -> Self {
        let message = format!("Could not inspect {}: {error}", path.display());
        Self {
            path,
            details: None,
            preview: Preview::Status(message.into()),
        }
    }

    fn image(&self) -> Option<&Arc<RenderImage>> {
        match &self.preview {
            Preview::Image { image, .. } => Some(image),
            _ => None,
        }
    }
}

pub struct Inspector {
    pane: WeakEntity<Pane>,
    target: Target,
    snapshot: Option<Snapshot>,
    loading: bool,
    /// Text previews wrap long lines unless the user switched to horizontal scrolling.
    wrap_text: bool,
    image_zoom: image::Zoom,
    /// Set when the running inspection is superseded or the dock closes.
    cancel: Arc<CancelFlag>,
    _load: Option<Task<()>>,
    checksum: properties::ChecksumState,
    _observe_pane: Subscription,
    _release: Subscription,
}

impl Inspector {
    pub fn new(pane: &Entity<Pane>, cx: &mut Context<Self>) -> Self {
        let release = cx.on_release(|this, cx| {
            if let Some(image) = this.snapshot.take().as_ref().and_then(Snapshot::image) {
                release_image(image.clone(), cx);
            }
        });
        let mut inspector = Self {
            pane: pane.downgrade(),
            target: Target::Empty,
            snapshot: None,
            loading: false,
            wrap_text: true,
            image_zoom: image::Zoom::Fit,
            cancel: Arc::default(),
            _load: None,
            checksum: properties::ChecksumState::default(),
            _observe_pane: cx.observe(pane, Self::sync),
            _release: release,
        };
        inspector.sync(pane.clone(), cx);
        inspector
    }

    /// Shows `pane`'s cursor entry from now on. Cheap when nothing changed.
    pub fn follow(&mut self, pane: &Entity<Pane>, cx: &mut Context<Self>) {
        if self.pane.entity_id() != pane.entity_id() {
            self.pane = pane.downgrade();
            self._observe_pane = cx.observe(pane, Self::sync);
        }
        self.sync(pane.clone(), cx);
    }

    pub fn status(&self) -> Status<'_> {
        match &self.target {
            Target::Empty => Status::Empty,
            Target::Many(count) => Status::Many(*count),
            Target::One(request) => match &self.snapshot {
                Some(snapshot) if !self.loading && snapshot.path == request.path => {
                    Status::Ready(&request.path)
                }
                _ => Status::Loading(&request.path),
            },
        }
    }

    /// The text preview of the current snapshot, if it has one.
    pub fn preview_text(&self) -> Option<&str> {
        match &self.snapshot.as_ref()?.preview {
            Preview::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    fn sync(&mut self, pane: Entity<Pane>, cx: &mut Context<Self>) {
        let state = pane.read(cx);
        let selected = state.selection().len();
        let target = if selected > 1 {
            Target::Many(selected)
        } else {
            match state.active_target_path() {
                Some(path) => Target::One(Request {
                    pane: pane.entity_id(),
                    path,
                    revision: state.revision(),
                    media: crate::preferences::current(cx).is_none_or(|p| p.media),
                }),
                None => Target::Empty,
            }
        };
        if target == self.target {
            return;
        }
        let archive_snapshot = match &target {
            Target::One(request) => state
                .active_archive_entry()
                .map(|entry| Snapshot::from_archive_entry(request.path.clone(), entry)),
            _ => None,
        };
        let same_target = matches!((&self.target, &target), (Target::One(old),Target::One(new))
            if old.pane == new.pane && old.path == new.path);

        let same_media = matches!((&self.target, &target), (Target::One(old),Target::One(new)) if old.media == new.media);
        self.cancel_load();
        self.checksum = if same_target && archive_snapshot.is_none() {
            self.checksum.restart()
        } else {
            properties::ChecksumState::default()
        };
        // A reload of the same path keeps its snapshot visible until the new one lands.
        let keep = same_target
            && same_media
            && matches!(
                (&target, &self.snapshot),
                (Target::One(request), Some(snapshot)) if request.path == snapshot.path
            );
        if !keep {
            self.image_zoom = image::Zoom::Fit;
            self.replace_snapshot(None, cx);
        }
        self.target = target;
        if let Some(snapshot) = archive_snapshot {
            self.replace_snapshot(Some(snapshot), cx);
        } else if let Target::One(request) = &self.target {
            self.start_load(request.clone(), cx);
        }
        cx.notify();
    }

    fn cancel_load(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self._load = None;
        self.loading = false;
    }

    fn start_load(&mut self, request: Request, cx: &mut Context<Self>) {
        let cancel = Arc::new(CancelFlag::new(false));
        self.cancel = cancel.clone();
        self.loading = true;
        let path = request.path.clone();
        let media = request.media;
        let work = cx.background_spawn(async move {
            inspect_with_media(&path, &LIMITS, &cancel, media).map(Snapshot::from_inspection)
        });
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| this.finish(request, result, cx))
                .ok();
        }));
    }

    /// Applies a finished inspection unless a newer request replaced it.
    fn finish(
        &mut self,
        request: Request,
        result: Result<Snapshot, FsError>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(&self.target, Target::One(current) if *current == request) {
            return;
        }
        let snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(FsError::Cancelled) => return,
            Err(error) => Snapshot::failed(request.path, &error),
        };
        self.loading = false;
        self._load = None;
        self.replace_snapshot(Some(snapshot), cx);
        if std::mem::take(&mut self.checksum.requested) {
            self.request_hash(cx);
        }
        cx.notify();
    }

    fn replace_snapshot(&mut self, snapshot: Option<Snapshot>, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.snapshot, snapshot);
        if let Some(image) = old.as_ref().and_then(Snapshot::image) {
            release_image(image.clone(), cx);
        }
    }

    // Rendering

    fn render_header(&self, path: &Path, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let details = self
            .snapshot
            .as_ref()
            .filter(|snapshot| snapshot.path == path)
            .and_then(|snapshot| snapshot.details.as_ref());
        let name = path
            .file_name()
            .map(|name| display_name(&name.to_string_lossy()))
            .unwrap_or_else(|| path.display().to_string());
        let location = path
            .parent()
            .map(|parent| parent.display().to_string())
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_0p5()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(Glass::of(cx).hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex_auto()
                            .min_w_0()
                            .truncate()
                            .text_size(ROW_TEXT)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(name),
                    )
                    .when_some(details, |el, details| {
                        el.child(
                            Label::new(details.kind_label.clone())
                                .id("inspector-header-kind")
                                .min_w_0()
                                .truncate()
                                .px_1p5()
                                .rounded(px(4.0))
                                .bg(Glass::of(cx).raised)
                                .border_1()
                                .border_color(Glass::of(cx).edge)
                                .text_xs()
                                .text_color(theme.muted_foreground),
                        )
                    }),
            )
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_start()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(location),
            )
            .when_some(
                details.and_then(|details| details.symlink_target.clone()),
                |el, target| {
                    el.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("→ {target}")),
                    )
                },
            )
    }

    fn render_preview(&self, path: &Path, cx: &Context<Self>) -> Div {
        let frame = div().flex().flex_col().min_h_0();
        let preview = self
            .snapshot
            .as_ref()
            .filter(|snapshot| snapshot.path == path)
            .map(|snapshot| &snapshot.preview);
        match preview {
            Some(Preview::PropertiesOnly) => frame,
            Some(Preview::Image {
                image,
                width,
                height,
            }) => frame.child(self.render_image_preview(path, image, *width, *height, cx)),
            Some(Preview::Text {
                text,
                truncated,
                line_count,
            }) => frame
                .flex_1()
                .child(self.render_text_preview(text, *truncated, *line_count, cx)),
            Some(Preview::Status(message)) => frame.flex_1().child(status_message(
                message.clone(),
                "inspector-preview-status",
                cx,
            )),
            None => frame
                .flex_1()
                .child(status_message("Loading…", "inspector-loading", cx)),
        }
    }

    fn render_properties(&self, path: &Path, cx: &Context<Self>) -> Option<impl IntoElement> {
        let details = self
            .snapshot
            .as_ref()
            .filter(|snapshot| snapshot.path == path)?
            .details
            .as_ref()?;
        let theme = cx.theme();
        let mut rows = vec![("Kind", details.kind_label.clone())];
        if details.kind != InspectKind::Directory {
            let size = details
                .size
                .map_or_else(|| "—".into(), |size| size_label(size).into());
            rows.push(("Size", size));
        }
        if let Some(mode) = details.mode {
            rows.push(("Permissions", format!("{mode:04o}  {}", rwx(mode)).into()));
        }
        if let Some(uid) = details.uid {
            rows.push(("Owner", format!("uid {uid}").into()));
        }
        if let Some(gid) = details.gid {
            rows.push(("Group", format!("gid {gid}").into()));
        }
        for (label, time) in [
            ("Modified", details.modified),
            ("Accessed", details.accessed),
            ("Created", details.created),
        ] {
            if let Some(time) = time {
                rows.push((label, format::modified(time).into()));
            }
        }
        Some(
            div()
                .debug_selector(|| "inspector-properties".into())
                .flex()
                .flex_col()
                .flex_none()
                .px_3()
                .py_2()
                .gap_0p5()
                .border_t_1()
                .border_color(Glass::of(cx).hairline)
                .text_size(CHROME_TEXT)
                .children(rows.into_iter().map(|(label, value)| {
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .w(px(80.0))
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(
                            Label::new(value)
                                .id(label)
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.foreground),
                        )
                }))
                .when_some(
                    details.identity.filter(|_| {
                        matches!(details.kind, InspectKind::Directory | InspectKind::File)
                    }),
                    |div, identity| div.child(self.property_actions(path, identity, details, cx)),
                ),
        )
    }
}

impl Drop for Inspector {
    fn drop(&mut self) {
        // Dropping the task does not stop a blocking read already running.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Render for Inspector {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let glass = Glass::of(cx);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(BAR_HEIGHT))
            .pl_3()
            .pr_1()
            .border_b_1()
            .border_color(glass.hairline)
            .text_size(CHROME_TEXT)
            .text_color(theme.muted_foreground)
            .child("Inspector")
            .child(
                Button::new("inspector-close")
                    .debug_selector(|| "inspector-close".into())
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .accessibility_label("Hide inspector")
                    .tooltip("Hide inspector")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(ToggleInspector.boxed_clone(), cx)
                    }),
            );
        let body = match &self.target {
            Target::Empty => status_message("Select an item to inspect", "inspector-empty", cx),
            Target::Many(count) => {
                status_message(format!("{count} items selected"), "inspector-multi", cx)
            }
            Target::One(request) => {
                let path = request.path.clone();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_header(&path, cx))
                    .child(self.render_preview(&path, cx))
                    .children(self.render_properties(&path, cx))
                    .into_any_element()
            }
        };
        let content = div()
            .debug_selector(|| "inspector-content".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(body);
        // The dock paints no fill: it sits on the window sheet. Its width is final
        // at once, so the panels reflow a single time, and only the content moves.
        div()
            .id("inspector")
            .debug_selector(|| "inspector-dock".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(WIDTH))
            .h_full()
            .border_l_1()
            .border_color(glass.hairline)
            .child(motion::enter(
                content,
                "inspector-enter",
                Enter::FromRight,
                Speed::Normal,
                cx,
            ))
    }
}

/// Frees an image's atlas texture once the current window update ends; during an
/// update that window is absent from the app's window list.
fn release_image(image: Arc<RenderImage>, cx: &mut gpui_kit::App) {
    cx.defer(move |cx| cx.drop_image(image, None));
}

fn status_message(
    message: impl Into<SharedString>,
    selector: &'static str,
    cx: &Context<Inspector>,
) -> AnyElement {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .px_3()
        .text_size(CHROME_TEXT)
        .text_center()
        .text_color(cx.theme().muted_foreground)
        .child(message.into())
        .into_any_element()
}

fn display_name(name: &str) -> String {
    name.replace('\n', "\\n").replace('\r', "\\r")
}

fn kind_label(kind: InspectKind, path: &Path) -> SharedString {
    let entry_kind = match kind {
        InspectKind::File => EntryKind::File,
        InspectKind::Directory => EntryKind::Directory,
        InspectKind::Symlink => EntryKind::Symlink,
        InspectKind::Fifo => return "FIFO".into(),
        InspectKind::Socket => return "Socket".into(),
        InspectKind::BlockDevice => return "Block device".into(),
        InspectKind::CharDevice => return "Char device".into(),
        InspectKind::Other => EntryKind::Other,
    };
    format::entry_type(
        entry_kind,
        &path.file_name().unwrap_or_default().to_string_lossy(),
    )
}

fn size_label(bytes: u64) -> String {
    if bytes < 1000 {
        format::size(bytes)
    } else {
        format!("{} ({bytes} bytes)", format::size(bytes))
    }
}

/// `ls -l` style permission string for the low twelve mode bits.
fn rwx(mode: u32) -> String {
    let mut out = String::with_capacity(9);
    // (shift of the rwx triple, special bit, special char with x, without x)
    for (shift, special, with_x, without_x) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = (mode >> shift) & 0o7;
        out.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        out.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        let execute = bits & 0o1 != 0;
        out.push(match (mode & special != 0, execute) {
            (true, true) => with_x,
            (true, false) => without_x,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_render_like_ls() {
        assert_eq!(rwx(0o644), "rw-r--r--");
        assert_eq!(rwx(0o755), "rwxr-xr-x");
        assert_eq!(rwx(0o4755), "rwsr-xr-x");
        assert_eq!(rwx(0o2644), "rw-r-Sr--");
        assert_eq!(rwx(0o1777), "rwxrwxrwt");
    }

    #[gpui_kit::test]
    fn pending_hash_survives_a_restart_of_the_same_entry_once(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"abc").unwrap();
        std::fs::write(dir.path().join("b"), b"other").unwrap();
        let pane = cx.new(|cx| Pane::new(dir.path().into(), cx));
        cx.run_until_parked();
        let inspector = cx.new(|cx| Inspector::new(&pane, cx));
        pane.update(cx, |p, cx| p.move_cursor_to(0, false, cx));
        inspector.update(cx, |view, cx| {
            assert!(view.loading);
            view.request_hash(cx);
            assert!(view.checksum.requested);
        });
        pane.update(cx, |pane, cx| pane.toggle_lock(cx));
        inspector.read_with(cx, |view, _| assert!(view.checksum.requested));
        cx.run_until_parked();
        inspector.read_with(cx, |view, _| {
            assert!(!view.checksum.requested);
            assert_eq!(
                view.checksum(),
                Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
            );
        });
        // A second request verifies the checksum before copying it. Restart
        // while the read is already in flight, then check the clipboard.
        inspector.update(cx, |view, cx| view.request_hash(cx));
        pane.update(cx, |pane, cx| pane.toggle_lock(cx));
        inspector.read_with(cx, |view, _| {
            assert!(view.checksum.requested && view.checksum.copy.is_some())
        });
        cx.run_until_parked();
        inspector.read_with(cx, |view, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                view.checksum()
            );
            assert!(view.checksum().is_some());
        });
        inspector.update(cx, |view, cx| view.request_hash(cx));
        std::fs::rename(dir.path().join("b"), dir.path().join("a")).unwrap();
        pane.update(cx, |pane, cx| pane.toggle_lock(cx));
        cx.run_until_parked();
        inspector.read_with(cx, |view, cx| {
            let previous = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap();
            assert!(previous.starts_with("ba7816bf"));
            assert_ne!(view.checksum().unwrap(), previous);
            assert!(view.checksum.copy.is_none());
        });
        let path = dir.path().join("a");
        std::fs::write(&path, "different contents").unwrap();
        pane.update(cx, |pane, cx| pane.toggle_lock(cx));
        inspector.update(cx, |view, cx| {
            assert!(view.loading);
            let identity = view
                .snapshot
                .as_ref()
                .unwrap()
                .details
                .as_ref()
                .unwrap()
                .identity
                .unwrap();
            view.hash_displayed(&path, identity, cx);
        });
        cx.run_until_parked();
        inspector.read_with(cx, |view, _| assert!(view.checksum().is_none()));
        pane.update(cx, |pane, cx| pane.toggle_lock(cx));
        inspector.update(cx, |view, cx| view.request_hash(cx));
        pane.update(cx, |p, cx| p.move_cursor_to(1, false, cx));
        cx.run_until_parked();
        inspector.read_with(cx, |view, _| {
            assert!(!view.checksum.requested);
            assert!(view.checksum().is_none());
        });
    }

    #[gpui_kit::test]
    fn results_of_a_superseded_request_are_dropped(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write file");
        let pane = cx.new(|cx| Pane::new(dir.path().to_path_buf(), cx));
        cx.run_until_parked();
        let inspector = cx.new(|cx| Inspector::new(&pane, cx));
        pane.update(cx, |pane, cx| pane.move_cursor_to(0, false, cx));
        let stale = inspector.read_with(cx, |inspector, _| match &inspector.target {
            Target::One(request) => request.clone(),
            other => panic!("expected one target, got {other:?}"),
        });
        pane.update(cx, |pane, cx| pane.clear_selection(cx));

        inspector.update(cx, |inspector, cx| {
            let snapshot = Snapshot::failed(stale.path.clone(), &FsError::InvalidName("stale"));
            inspector.finish(stale, Ok(snapshot), cx);
        });
        cx.run_until_parked();

        inspector.read_with(cx, |inspector, _| {
            assert_eq!(inspector.status(), Status::Empty);
            assert!(inspector.snapshot.is_none());
        });
    }
}
