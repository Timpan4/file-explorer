//! The window: a places sidebar and a tree of split panels. Window-level
//! actions (split, switch panel) live here; everything about a folder view lives in
//! `Panel` and `Pane`.

#[path = "batch_rename/mod.rs"]
mod batch_rename;
mod bookmarks;
mod desktop;
mod details;
mod folder_sizes;
mod indexes;
mod overlays;
mod properties;
mod settings;
mod sheet;
mod sidebar;
pub(crate) use sidebar::{place_icon, place_tint};
pub mod titlebar;
mod trash;
mod view;
mod volumes;
mod windows;

use crate::actions::*;
use crate::file_ops::{FileClipboard, FileCommand, FileOpsQueue, Finished};
use crate::format;
use crate::glass::{Glass, GlassStyled as _};
use crate::inspector::Inspector;
use crate::motion::{self, Speed};
use crate::pane::Pane;
use crate::panel::{BAR_HEIGHT, FrameEdge, Panel, PanelEvent};
use crate::persistence::{self, Persistence, StartupState};
use file_explorer_core::layout::{PanelLayout, SplitAxis};
use file_explorer_core::menu::PinnedActions;
use file_explorer_core::state::{
    Bookmark, ColumnWidths, PanelSnapshot, SessionSnapshot, TabSnapshot, add_bookmark,
    move_bookmark, remove_bookmark,
};
use file_explorer_core::{RecentFolders, TransferRequest};
use file_explorer_fs::{Place, PlaceKind, Usage, places, usage};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Theme};
use gpui_kit::{
    Action, AppContext as _, Context, Corners, ElementId, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _, px, relative, rems,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use titlebar::{DragRegion, WindowControls};

/// The window title, also shown at the head of the sidebar.
pub const APP_TITLE: &str = "File Explorer";
pub(crate) const SIDEBAR_WIDTH: f32 = 210.0;
/// Height of a sidebar row and of a section heading.
const SIDEBAR_ROW: f32 = 24.0;
/// Font size of a sidebar row label.
const SIDEBAR_LABEL: f32 = 12.5;
/// Left inset of a row, which puts its icon under the section heading's label.
const SIDEBAR_INDENT: f32 = 22.0;
/// Height of the sidebar filter row. Equal to the panel toolbar's, so the two
/// dividers meet in one line.
const SIDEBAR_FILTER_ROW: f32 = BAR_HEIGHT;
/// Corner radius of a sidebar row.
const ITEM_RADIUS: f32 = 4.0;
/// How far the content fill covers the panel that does not hold focus in a split.
const INACTIVE_PANEL_DIM: f32 = 0.20;

struct PanelSlot {
    panel: Entity<Panel>,
    _subscriptions: [Subscription; 3],
}

pub struct Workspace {
    panels: Vec<PanelSlot>,
    layout: PanelLayout,
    /// The panel that last held focus; sidebar clicks and window actions target it.
    active: usize,
    volumes: volumes::Volumes,
    places: Vec<Place>,
    /// Capacity of each device place, filled in by a background read.
    usage: HashMap<PathBuf, Usage>,
    sidebar_open: bool,
    show_folder_sizes: bool,
    column_widths: Entity<ColumnWidths>,
    /// Narrows every sidebar section to the rows whose label contains its text.
    sidebar_filter: Entity<InputState>,
    recents_open: bool,
    bookmarks_open: bool,
    places_open: bool,
    devices_open: bool,
    bookmarks: Vec<Bookmark>,
    unavailable_bookmarks: HashSet<OsString>,
    bookmark_probe: Option<Task<()>>,
    bookmark_overrides: HashSet<OsString>,
    bookmark_navigation: Option<(gpui_kit::EntityId, Task<()>)>,
    bookmark_error: Option<String>,
    bookmark_refresh_error: Option<String>,
    startup_warnings: Vec<String>,
    persistence: Option<Entity<Persistence>>,
    _persistence_subscription: Option<Subscription>,
    /// Folders visited this session in any panel.
    recent: RecentFolders,
    overlay: Option<overlays::Overlay>,
    index_lookup: Option<Task<()>>,
    permission_read: Option<Task<()>>,
    batch_rename: batch_rename::BatchRename,
    /// The right-hand dock, following the active pane. `None` while hidden.
    inspector: Option<Entity<Inspector>>,
    clipboard: Entity<FileClipboard>,
    menu_pins: Entity<PinnedActions>,
    file_ops: Entity<FileOpsQueue>,
    _subscriptions: [Subscription; 4],
}

fn is_device(place: &Place) -> bool {
    matches!(place.kind, PlaceKind::Root | PlaceKind::Mount)
}

/// Whether a sidebar row passes the filter. `needle` is trimmed and lowercased.
fn label_matches(label: &str, needle: &str) -> bool {
    needle.is_empty() || label.to_lowercase().contains(needle)
}

fn recent_label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// One navigation row of the sidebar.
struct SidebarItem<'a> {
    id: ElementId,
    path: &'a Path,
    label: SharedString,
    icon: AssetIcon,
    tint: Hsla,
    usage: Option<Usage>,
}

impl Workspace {
    /// Opens a standalone workspace at the given directory.
    pub fn new(start: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_startup(StartupState::at(start), window, cx)
    }

    /// Opens a workspace using the startup state loaded by the app.
    pub fn with_startup(
        startup: StartupState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let StartupState {
            locations,
            preferences,
            home,
            cli_dir,
            session,
            additional: _,
            bookmarks,
            unavailable,
            warnings,
        } = startup;
        let (clipboard, file_ops, persistence) = Self::register_window(locations, window, cx);
        let sidebar_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter..."));
        let column_widths = cx.new(|_| {
            session
                .as_ref()
                .map(|session| session.column_widths)
                .unwrap_or_default()
        });
        let menu_pins = cx.new(|_| {
            session
                .as_ref()
                .map(|session| session.pinned_menu_actions.clone())
                .unwrap_or_default()
        });
        let subscriptions = [
            cx.subscribe(&file_ops, Self::on_file_ops_finished),
            cx.subscribe_in(&sidebar_filter, window, Self::on_sidebar_filter_event),
            cx.observe(&column_widths, |this, _, cx| this.remember_session(cx)),
            cx.observe(&menu_pins, |this, _, cx| this.remember_session(cx)),
        ];
        crate::preferences::install(preferences, persistence.clone(), cx);
        let persistence_subscription = persistence
            .as_ref()
            .map(|writer| cx.observe(writer, |_, _, cx| cx.notify()));
        let queue = file_ops.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            queue.update(cx, FileOpsQueue::can_close).unwrap_or(true)
        });
        let mut workspace = Self {
            panels: Vec::new(),
            layout: PanelLayout::default(),
            active: 0,
            volumes: volumes::Volumes::default(),
            places: Vec::new(),
            usage: HashMap::new(),
            sidebar_open: true,
            show_folder_sizes: session.as_ref().is_some_and(|session| session.folder_sizes),
            column_widths,
            sidebar_filter,
            recents_open: true,
            bookmarks_open: true,
            places_open: true,
            devices_open: true,
            bookmarks,
            unavailable_bookmarks: unavailable,
            bookmark_probe: None,
            bookmark_overrides: Default::default(),
            bookmark_navigation: None,
            bookmark_error: None,
            bookmark_refresh_error: None,
            startup_warnings: warnings,
            persistence,
            _persistence_subscription: persistence_subscription,
            recent: RecentFolders::default(),
            overlay: None,
            index_lookup: None,
            permission_read: None,
            batch_rename: batch_rename::BatchRename::default(),
            inspector: None,
            clipboard,
            menu_pins,
            file_ops,
            _subscriptions: subscriptions,
        };
        let restored = session.is_some();
        if let Some(session) = session {
            workspace.restore_layout(session, window, cx);
        } else {
            let start = cli_dir.clone().unwrap_or(home);
            let panel =
                cx.new(|cx| Panel::with_clipboard(start, workspace.clipboard.clone(), window, cx));
            workspace.register_panel(panel, window, cx);
        }
        let dir = workspace.active_pane(cx).read(cx).dir().to_path_buf();
        workspace.recent.visit(&dir);
        if let Some(cli_dir) = cli_dir.clone().filter(|path| restored && path != &dir) {
            workspace
                .active_panel()
                .update(cx, |panel, cx| panel.navigate(cli_dir, window, cx));
        } else {
            workspace.focus_list(window, cx);
        }
        workspace.record_window(cli_dir.is_some() && !restored, cx);
        workspace.start_volumes(window, cx);
        workspace.refresh_bookmarks(cx);
        workspace
    }

    fn session_snapshot(&self, cx: &gpui_kit::App) -> SessionSnapshot {
        SessionSnapshot {
            layout: self.layout.clone(),
            panels: self
                .panels
                .iter()
                .map(|slot| {
                    let panel = slot.panel.read(cx);
                    let active = panel.active_pane();
                    let mut active_tab = 0;
                    let tabs = panel
                        .panes()
                        .enumerate()
                        .map(|(index, pane)| {
                            if pane == active {
                                active_tab = index;
                            }
                            TabSnapshot {
                                first_visible: pane.read(cx).first_visible(),
                                mount: pane.read(cx).mount().cloned(),
                                locked: pane.read(cx).is_locked(),
                                dir: pane.read(cx).dir().to_path_buf(),
                            }
                        })
                        .collect();
                    PanelSnapshot {
                        tabs,
                        active_tab,
                        view_mode: panel.view_mode().into(),
                    }
                })
                .collect(),
            active_panel: self.active,
            sidebar_collapsed: !self.sidebar_open,
            inspector_open: self.inspector.is_some(),
            column_widths: self.column_widths(cx),
            folder_sizes: self.show_folder_sizes(),
            pinned_menu_actions: self.pinned_actions(cx).clone(),
        }
    }

    fn remember_session(&mut self, cx: &mut Context<Self>) {
        self.record_window(true, cx);
    }

    fn read_usage(&self, cx: &mut Context<Self>) {
        let epoch = self.volumes.generation;
        let devices: Vec<PathBuf> = self
            .places
            .iter()
            .filter(|place| is_device(place))
            .map(|place| place.path.clone())
            .collect();
        let isolate = cx.has_global::<crate::devices::Enabled>();
        cx.spawn(async move |this, cx| {
            let usage = cx
                .background_spawn(crate::pane::read_location(isolate, move || {
                    Ok(devices
                        .into_iter()
                        .filter_map(|path| Some((path.clone(), usage(&path)?)))
                        .collect::<HashMap<_, _>>())
                }))
                .await;
            this.update(cx, |this, cx| {
                if epoch != this.volumes.generation {
                    return;
                }
                this.merge_usage(usage.ok());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn merge_usage(&mut self, measured: Option<HashMap<PathBuf, Usage>>) {
        self.usage = measured.unwrap_or_default();
    }

    pub fn panel_layout(&self) -> &PanelLayout {
        &self.layout
    }

    pub fn panel_count(&self) -> usize {
        self.panels.len()
    }

    pub fn active_panel(&self) -> &Entity<Panel> {
        &self.panels[self.active].panel
    }

    pub fn active_pane(&self, cx: &gpui_kit::App) -> Entity<Pane> {
        self.active_panel().read(cx).active_pane().clone()
    }

    pub fn pinned_actions<'a>(&self, cx: &'a gpui_kit::App) -> &'a PinnedActions {
        self.menu_pins.read(cx)
    }

    pub fn set_pinned_actions(&mut self, pins: PinnedActions, cx: &mut Context<Self>) {
        self.menu_pins.update(cx, |current, cx| {
            *current = pins;
            cx.notify();
        });
    }

    pub fn file_operations(&self) -> &Entity<FileOpsQueue> {
        &self.file_ops
    }

    /// Schedules a transfer using the supplied source and destination paths.
    pub fn enqueue(&self, request: TransferRequest, cx: &mut Context<Self>) {
        self.file_ops
            .update(cx, |queue, cx| queue.enqueue(request, cx));
    }

    pub fn is_cut(&self, path: &Path, cx: &gpui_kit::App) -> bool {
        self.clipboard.read(cx).is_cut(path)
    }

    fn file_operation(&self, panel: &Entity<Panel>, command: &FileCommand, cx: &mut Context<Self>) {
        match command {
            FileCommand::Capture(mode, paths) => self.file_ops.update(cx, |queue, cx| {
                queue.capture(*mode, paths.clone(), cx);
            }),
            FileCommand::Paste(dir) => {
                let pane = panel.read(cx).active_pane().downgrade();
                self.file_ops
                    .update(cx, |queue, cx| queue.paste(dir.clone(), pane, cx));
            }
            FileCommand::Compress(paths) => self.file_ops.update(cx, |queue, cx| {
                queue.work(crate::file_ops::Work::Compress(paths.clone()), cx);
            }),
            FileCommand::Extract(path) => self.file_ops.update(cx, |queue, cx| {
                queue.work(crate::file_ops::Work::Extract(path.clone()), cx);
            }),
            FileCommand::Transfer(kind, paths) => self.enqueue(
                TransferRequest {
                    id: 0,
                    kind: *kind,
                    sources: paths.clone(),
                    destination: None,
                },
                cx,
            ),
        }
    }

    fn on_file_ops_finished(
        &mut self,
        _: Entity<FileOpsQueue>,
        event: &Finished,
        cx: &mut Context<Self>,
    ) {
        self.clipboard.update(cx, |_, cx| cx.notify());
        let affected: Vec<_> = self
            .panels
            .iter()
            .flat_map(|slot| slot.panel.read(cx).panes())
            .filter(|pane| {
                let pane = pane.read(cx);
                !pane.is_deferred() && event.directories.contains(pane.dir())
            })
            .cloned()
            .collect();
        for pane in affected {
            pane.update(cx, |pane, cx| {
                pane.refresh_after_transfer(&event.trashed, cx)
            });
        }
        self.refresh_bookmarks(cx);
    }

    fn add_panel(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.split_at(dir, SplitAxis::Across, window, cx);
    }

    fn split_at(
        &mut self,
        dir: PathBuf,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.layout.split(self.active, self.panels.len(), axis) {
            self.active_panel().update(cx, |p, cx| {
                p.show_action_error("Close a panel before splitting again".into(), cx)
            });
            return;
        }
        self.recent.visit(&dir);
        let panel = cx.new(|cx| Panel::with_clipboard(dir, self.clipboard.clone(), window, cx));
        self.register_panel(panel, window, cx);
        self.active = self.panels.len() - 1;
        self.focus_active(window, cx);
    }

    fn register_panel(
        &mut self,
        panel: Entity<Panel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        panel.update(cx, |panel, cx| {
            panel.attach_menu_pins(self.menu_pins.clone());
            panel.attach_column_widths(self.column_widths.clone(), cx);
        });
        let pane = panel.read(cx).active_pane().clone();
        if let Some(mounts) = &self.volumes.mounts {
            pane.update(cx, |pane, cx| pane.sync_mount(mounts, cx));
        }
        self.sync_folder_sizes(&pane, cx);
        let focus = panel.read(cx).focus_handle().clone();
        let panel_events =
            cx.subscribe_in(
                &panel,
                window,
                |this, panel, event, window, cx| match event {
                    PanelEvent::Connect(uri) => this.connect(panel, uri.clone(), cx),
                    PanelEvent::Vacated => {
                        if this.panels.len() > 1 {
                            this.close_panel(panel, window, cx);
                        }
                    }
                    PanelEvent::Closed => this.close_panel(panel, window, cx),
                    PanelEvent::CloseWindow => this.close_window(window, cx),
                    PanelEvent::TransferTab { pane, detach } => {
                        if panel.read(cx).active_pane().entity_id() != *pane {
                            return;
                        }
                        let Some(index) = this.panels.iter().position(|slot| slot.panel == *panel)
                        else {
                            return;
                        };
                        this.active = index;
                        if *detach {
                            this.new_window(true, window, cx);
                        } else {
                            this.send_tab(window, cx);
                        }
                    }
                    PanelEvent::Activated(pane) => {
                        if panel == this.active_panel() {
                            this.index_lookup = None;
                            this.bookmark_error = None;
                        }
                        if panel == this.active_panel()
                            && this
                                .bookmark_navigation
                                .as_ref()
                                .is_some_and(|(id, _)| id != pane)
                        {
                            this.bookmark_navigation = None;
                        }
                    }
                    PanelEvent::Scrolled(pane) => this.record_scroll(panel, *pane, cx),
                    PanelEvent::Visited(origin, dir) => {
                        this.recent.visit(dir);
                        if this.active_pane(cx).entity_id() == *origin {
                            this.index_lookup = None;
                            this.bookmark_error = None;
                        }
                        if this
                            .bookmark_navigation
                            .as_ref()
                            .is_some_and(|(id, _)| id == origin)
                        {
                            this.bookmark_navigation = None;
                        }
                        this.remember_session(cx);
                        cx.notify();
                    }
                    PanelEvent::FileOperation(command) => this.file_operation(panel, command, cx),
                    PanelEvent::DropTransfer(request) => this.enqueue(request.clone(), cx),
                    PanelEvent::OpenInOtherPanel(dir) => {
                        this.open_in_other_panel(panel, dir.clone(), window, cx)
                    }
                    PanelEvent::ToggleBookmarkPath(path) => {
                        this.toggle_bookmark_path(path.clone(), cx)
                    }
                },
            );
        let focused = cx.on_focus_in(&focus, window, {
            let panel = panel.downgrade();
            move |this, _window, cx| {
                if let Some(index) = this.panels.iter().position(|slot| slot.panel == panel)
                    && this.active != index
                {
                    this.index_lookup = None;
                    this.bookmark_error = None;
                    this.bookmark_navigation = None;
                    this.active = index;
                    this.active_pane(cx).update(cx, Pane::ensure_loaded);
                    this.sync_inspector(cx);
                    this.remember_session(cx);
                    cx.notify();
                }
            }
        });
        let changed = cx.observe(&panel, |this, panel, cx| {
            let pane = panel.read(cx).active_pane().clone();
            if let Some(mounts) = &this.volumes.mounts {
                pane.update(cx, |pane, cx| pane.sync_mount(mounts, cx));
            }
            this.sync_folder_sizes(&pane, cx);
            this.sync_inspector(cx);
            this.remember_session(cx);
            cx.notify();
        });
        self.panels.push(PanelSlot {
            panel,
            _subscriptions: [panel_events, focused, changed],
        });
    }

    /// The inspector dock, while it is shown.
    pub fn inspector(&self) -> Option<&Entity<Inspector>> {
        self.inspector.as_ref()
    }

    /// Points the inspector at the active panel's active tab.
    fn sync_inspector(&self, cx: &mut Context<Self>) {
        if let Some(inspector) = &self.inspector {
            let pane = self.active_pane(cx);
            inspector.update(cx, |inspector, cx| inspector.follow(&pane, cx));
        }
    }

    /// Opens or closes the dock. Focus stays where it is, so the list keeps the keys.
    fn toggle_inspector(&mut self, _: &ToggleInspector, _: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.take().is_none() {
            self.open_inspector(cx);
        }
        self.remember_session(cx);
        cx.notify();
    }

    fn show_inspector(&mut self, _: &ShowInspector, _: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.is_none() {
            self.open_inspector(cx);
            self.remember_session(cx);
            cx.notify();
        }
    }

    fn open_inspector(&mut self, cx: &mut Context<Self>) {
        let pane = self.active_pane(cx);
        self.inspector = Some(cx.new(|cx| Inspector::new(&pane, cx)));
    }

    /// Closes the window unless file operations are running, the check the
    /// platform's own close request also makes.
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_ops.update(cx, FileOpsQueue::can_close) {
            window.remove_window();
        }
    }

    fn close_panel(&mut self, panel: &Entity<Panel>, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() == 1 {
            self.close_window(window, cx);
            return;
        }
        let Some(index) = self.panels.iter().position(|slot| &slot.panel == panel) else {
            return;
        };
        self.panels.remove(index);
        self.layout.remove(index);
        self.active = self
            .active
            .saturating_sub(usize::from(index < self.active))
            .min(self.panels.len() - 1);
        self.focus_active(window, cx);
    }

    /// Call after `active` changes: focuses its list and re-points the inspector.
    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.index_lookup = None;
        self.bookmark_error = None;
        self.bookmark_navigation = None;
        self.focus_list(window, cx);
        self.sync_inspector(cx);
        self.remember_session(cx);
        cx.notify();
    }

    /// Panel actions pressed while focus sits outside every panel (in an overlay)
    /// run in the active panel, as if pressed in its list.
    fn forward_to_panel<A: Action>(
        &mut self,
        action: &A,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel_focused = self.panels.iter().any(|slot| {
            slot.panel
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
        });
        if panel_focused {
            return;
        }
        self.focus_list(window, cx);
        window.dispatch_action(action.boxed_clone(), cx);
    }

    fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_panel()
            .update(cx, |panel, cx| panel.focus_list(window, cx));
    }

    /// One panel splits into two showing the same folder; two collapse into the
    /// active one.
    fn toggle_split(&mut self, _: &ToggleSplit, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() > 1 {
            let keep = self.panels.remove(self.active);
            self.panels = vec![keep];
            self.layout = PanelLayout::default();
            self.active = 0;
            self.focus_active(window, cx);
        } else {
            let dir = self.active_pane(cx).read(cx).dir().to_path_buf();
            self.add_panel(dir, window, cx);
        }
    }

    fn split_current(&mut self, axis: SplitAxis, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.active_pane(cx).read(cx).dir().to_owned();
        self.split_at(dir, axis, window, cx);
    }

    fn adjust_panel(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.layout.adjust(self.active, delta) {
            self.remember_session(cx);
            cx.notify();
        }
    }

    fn focus_other_panel(
        &mut self,
        _: &FocusOtherPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panels.len() > 1 {
            self.active = (self.active + 1) % self.panels.len();
            self.focus_active(window, cx);
        }
    }

    fn open_in_other_panel(
        &mut self,
        source: &Entity<Panel>,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(other) = self.panels.iter().position(|slot| &slot.panel != source) else {
            self.add_panel(dir, window, cx);
            return;
        };
        self.active = other;
        let panel = self.active_panel().clone();
        panel.update(cx, |panel, cx| panel.navigate(dir, window, cx));
        self.focus_active(window, cx);
    }
}

#[cfg(test)]
mod tests;
