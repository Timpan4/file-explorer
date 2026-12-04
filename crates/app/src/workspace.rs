//! The window: a places sidebar and one or two panels side by side. Window-level
//! actions (split, switch panel) live here; everything about a folder view lives in
//! `Panel` and `Pane`.

#[path = "batch_rename/mod.rs"]
mod batch_rename;
mod details;
mod folder_sizes;
mod overlays;
pub mod titlebar;

use crate::actions::*;
use crate::file_ops::{FileClipboard, FileCommand, FileOpsQueue, Finished};
use crate::format;
use crate::glass::{Glass, GlassStyled as _};
use crate::inspector::Inspector;
use crate::motion::{self, Speed};
use crate::pane::Pane;
use crate::panel::{BAR_HEIGHT, FrameEdge, Panel, PanelEvent};
use crate::persistence::{self, Persistence, StartupState};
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
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, Theme};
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
    /// The panel that last held focus; sidebar clicks and window actions target it.
    active: usize,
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
    bookmark_navigation: Option<Task<()>>,
    bookmark_error: Option<String>,
    startup_warnings: Vec<String>,
    persistence: Option<Entity<Persistence>>,
    last_session: Option<SessionSnapshot>,
    _persistence_subscription: Option<Subscription>,
    /// Folders visited this session in any panel.
    recent: RecentFolders,
    overlay: Option<overlays::Overlay>,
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
            home,
            cli_dir,
            session,
            bookmarks,
            unavailable,
            warnings,
        } = startup;
        let clipboard = cx.new(|_| FileClipboard::default());
        let file_ops = cx.new(|cx| FileOpsQueue::new(clipboard.clone(), cx));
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
        let persistence = locations.map(|locations| Persistence::attach(locations, cx));
        let persistence_subscription = persistence
            .as_ref()
            .map(|writer| cx.observe(writer, |_, _, cx| cx.notify()));
        let queue = file_ops.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            queue.update(cx, FileOpsQueue::can_close).unwrap_or(true)
        });
        let mut workspace = Self {
            panels: Vec::new(),
            active: 0,
            places: places(),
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
            bookmark_navigation: None,
            bookmark_error: None,
            startup_warnings: warnings,
            persistence,
            last_session: None,
            _persistence_subscription: persistence_subscription,
            recent: RecentFolders::default(),
            overlay: None,
            batch_rename: batch_rename::BatchRename::default(),
            inspector: None,
            clipboard,
            menu_pins,
            file_ops,
            _subscriptions: subscriptions,
        };
        let restored = session.is_some();
        if let Some(session) = session {
            workspace.sidebar_open = !session.sidebar_collapsed;
            for snapshot in session.panels {
                let panel = cx.new(|cx| {
                    let mut panel = Panel::empty(workspace.clipboard.clone(), window, cx);
                    panel.restore_tabs(
                        snapshot.tabs.into_iter().map(|tab| tab.dir),
                        snapshot.active_tab,
                        window,
                        cx,
                    );
                    panel.set_view_mode(snapshot.view_mode.into(), cx);
                    panel
                });
                workspace.register_panel(panel, window, cx);
            }
            workspace.active = session.active_panel;
            if session.inspector_open {
                workspace.open_inspector(cx);
            }
        } else {
            let start = cli_dir.clone().unwrap_or(home);
            let panel =
                cx.new(|cx| Panel::with_clipboard(start, workspace.clipboard.clone(), window, cx));
            workspace.register_panel(panel, window, cx);
        }
        let dir = workspace.active_pane(cx).read(cx).dir().to_path_buf();
        workspace.recent.visit(&dir);
        if cli_dir.is_none() || restored {
            workspace.last_session = workspace
                .persistence
                .as_ref()
                .map(|_| workspace.session_snapshot(cx));
        }
        if let Some(cli_dir) = cli_dir.filter(|path| restored && path != &dir) {
            workspace
                .active_panel()
                .update(cx, |panel, cx| panel.navigate(cli_dir, window, cx));
        } else {
            workspace.focus_list(window, cx);
        }
        workspace.remember_session(cx);
        workspace.read_usage(cx);
        workspace
    }

    fn session_snapshot(&self, cx: &gpui_kit::App) -> SessionSnapshot {
        SessionSnapshot {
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
        let Some(persistence) = self.persistence.as_ref() else {
            return;
        };
        let snapshot = self.session_snapshot(cx);
        if self.last_session.as_ref() != Some(&snapshot) {
            self.last_session = Some(snapshot.clone());
            persistence.update(cx, |persistence, cx| {
                persistence.schedule_session(snapshot, cx)
            });
        }
    }

    fn read_usage(&self, cx: &mut Context<Self>) {
        let devices: Vec<PathBuf> = self
            .places
            .iter()
            .filter(|place| is_device(place))
            .map(|place| place.path.clone())
            .collect();
        cx.spawn(async move |this, cx| {
            let usage = cx
                .background_spawn(async move {
                    devices
                        .into_iter()
                        .filter_map(|path| Some((path.clone(), usage(&path)?)))
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.usage = usage;
                cx.notify();
            })
            .ok();
        })
        .detach();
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
        self.sync_folder_sizes(&pane, cx);
        let focus = panel.read(cx).focus_handle().clone();
        let panel_events =
            cx.subscribe_in(
                &panel,
                window,
                |this, panel, event, window, cx| match event {
                    PanelEvent::Closed => this.close_panel(panel, window, cx),
                    PanelEvent::CloseWindow => this.close_window(window, cx),
                    PanelEvent::Visited(dir) => {
                        this.recent.visit(dir);
                        this.bookmark_navigation = None;
                        this.bookmark_error = None;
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
        self.panels.retain(|slot| &slot.panel != panel);
        self.active = 0;
        self.focus_active(window, cx);
    }

    /// Call after `active` changes: focuses its list and re-points the inspector.
    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            self.active = 0;
            self.focus_active(window, cx);
        } else {
            let dir = self.active_pane(cx).read(cx).dir().to_path_buf();
            self.add_panel(dir, window, cx);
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

    fn toggle_bookmark(&mut self, _: &ToggleBookmark, _: &mut Window, cx: &mut Context<Self>) {
        let path = self.active_pane(cx).read(cx).dir().to_path_buf();
        self.toggle_bookmark_path(path, cx);
    }

    fn toggle_bookmark_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !remove_bookmark(&mut self.bookmarks, &path) {
            let label = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            add_bookmark(&mut self.bookmarks, Bookmark { path, label });
            self.bookmarks_open = true;
        }
        self.save_bookmarks(cx);
        cx.notify();
    }

    fn save_bookmarks(&mut self, cx: &mut Context<Self>) {
        if let Some(persistence) = &self.persistence {
            persistence.update(cx, |persistence, cx| {
                persistence.write_bookmarks(self.bookmarks.clone(), cx)
            });
        }
        self.refresh_bookmarks(cx);
        cx.notify();
    }

    fn reorder_bookmark(&mut self, path: &Path, offset: isize, cx: &mut Context<Self>) {
        let Some(index) = self
            .bookmarks
            .iter()
            .position(|bookmark| bookmark.path.as_os_str() == path.as_os_str())
        else {
            return;
        };
        if let Some(to) = index.checked_add_signed(offset)
            && move_bookmark(&mut self.bookmarks, index, to)
        {
            self.save_bookmarks(cx);
        }
    }

    fn refresh_bookmarks(&mut self, cx: &mut Context<Self>) {
        if self.bookmarks.is_empty() {
            self.bookmark_probe = None;
            self.unavailable_bookmarks.clear();
            return;
        }
        let bookmarks = self.bookmarks.clone();
        let task =
            cx.background_spawn(async move { persistence::unavailable_bookmarks(&bookmarks) });
        self.bookmark_probe = Some(cx.spawn(async move |this, cx| {
            let unavailable = task.await;
            this.update(cx, |this, cx| {
                this.unavailable_bookmarks = unavailable;
                cx.notify();
            })
            .ok();
        }));
    }

    fn open_bookmark(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        let pane = self.active_pane(cx);
        let dir = pane.read(cx).dir().to_path_buf();
        let task = cx.background_spawn({
            let path = path.clone();
            async move { persistence::bookmark_available(&path) }
        });
        self.bookmark_navigation = Some(cx.spawn_in(window, async move |this, cx| {
            let available = task.await;
            this.update_in(cx, |this, window, cx| {
                let active = this.active_pane(cx);
                if active != pane
                    || active.read(cx).dir() != dir
                    || !this
                        .bookmarks
                        .iter()
                        .any(|bookmark| bookmark.path.as_os_str() == path.as_os_str())
                {
                    return;
                }
                if available {
                    this.unavailable_bookmarks.remove(path.as_os_str());
                    this.active_panel()
                        .update(cx, |panel, cx| panel.navigate(path, window, cx));
                } else {
                    this.unavailable_bookmarks
                        .insert(path.as_os_str().to_os_string());
                    this.bookmark_error = Some(format!(
                        "Could not open bookmark {}: folder unavailable",
                        path.display()
                    ));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The filter text, trimmed and lowercased for [`label_matches`].
    fn sidebar_needle(&self, cx: &gpui_kit::App) -> String {
        self.sidebar_filter.read(cx).value().trim().to_lowercase()
    }

    fn places_in<'a>(
        &'a self,
        devices: bool,
        needle: &'a str,
    ) -> impl Iterator<Item = (usize, &'a Place)> {
        self.places.iter().enumerate().filter(move |(_, place)| {
            is_device(place) == devices && label_matches(&place.label, needle)
        })
    }

    fn recents_in<'a>(&'a self, needle: &'a str) -> impl Iterator<Item = &'a PathBuf> {
        self.recent
            .paths()
            .iter()
            .filter(move |path| label_matches(&recent_label(path), needle))
    }

    fn on_sidebar_filter_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => self.open_first_sidebar_match(window, cx),
            _ => {}
        }
    }

    /// Enter in the filter opens the topmost row that is left and hands the keys
    /// back to the list.
    fn open_first_sidebar_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needle = self.sidebar_needle(cx);
        if !needle.is_empty() {
            let bookmark = self
                .bookmarks
                .iter()
                .find(|bookmark| label_matches(&bookmark.label, &needle))
                .map(|bookmark| bookmark.path.clone());
            let folder = self
                .places_in(false, &needle)
                .chain(self.places_in(true, &needle))
                .map(|(_, place)| &place.path)
                .chain(self.recents_in(&needle))
                .next()
                .cloned();
            if let Some(path) = bookmark {
                self.open_bookmark(path, window, cx);
            } else if let Some(path) = folder {
                self.active_panel()
                    .update(cx, |panel, cx| panel.navigate(path, window, cx));
            }
        }
        self.focus_list(window, cx);
    }

    fn clear_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_filter
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_list(window, cx);
        cx.notify();
    }

    fn render_bookmarks(
        &self,
        current: &Path,
        needle: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let filtering = !needle.is_empty();
        let open = self.bookmarks_open || filtering;
        let pinned = self
            .bookmarks
            .iter()
            .any(|bookmark| bookmark.path.as_os_str() == current.as_os_str());
        let pin_label = if pinned {
            "Remove current folder bookmark"
        } else {
            "Bookmark current folder"
        };
        let disclosure = section_heading(
            "bookmarks-toggle",
            "Bookmarks",
            AssetIcon::Bookmark,
            open,
            theme.muted_foreground,
        )
        .flex_1()
        .on_click(cx.listener(|this, _, _, cx| {
            this.bookmarks_open = !this.bookmarks_open;
            if this.bookmarks_open {
                this.refresh_bookmarks(cx);
            }
            cx.notify();
        }));

        div()
            .flex()
            .flex_none()
            .flex_col()
            .child(
                div().flex().items_center().child(disclosure).child(
                    Button::new("bookmark-current")
                        .debug_selector(|| "bookmark-current".into())
                        .ghost()
                        .xsmall()
                        .icon(if pinned {
                            AssetIcon::StarFill
                        } else {
                            AssetIcon::Star
                        })
                        .toggled(pinned)
                        .accessibility_label(pin_label)
                        .tooltip_with_action(pin_label, &ToggleBookmark, Some(WORKSPACE))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_bookmark(&ToggleBookmark, window, cx)
                        })),
                ),
            )
            .when(open && self.bookmarks.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "bookmarks-empty".into())
                        .flex()
                        .items_center()
                        .h(px(SIDEBAR_ROW))
                        .pl(px(SIDEBAR_INDENT))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No bookmarks (Ctrl+B)"),
                )
            })
            .when(open, |el| {
                // Rows keep their position in the full list: it names their
                // selectors and bounds the reorder buttons.
                el.children(
                    self.bookmarks
                        .iter()
                        .enumerate()
                        .filter(|(_, bookmark)| label_matches(&bookmark.label, needle))
                        .map(|(index, bookmark)| {
                            self.render_bookmark(index, bookmark, current, cx)
                        }),
                )
            })
    }

    fn render_bookmark(
        &self,
        index: usize,
        bookmark: &Bookmark,
        current: &Path,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let path = &bookmark.path;
        let unavailable = self.unavailable_bookmarks.contains(path.as_os_str());
        let label = if unavailable {
            format!("{} (unavailable)", bookmark.label)
        } else {
            bookmark.label.clone()
        };
        let control = |id, icon, name: &str| {
            let label = format!("{name} {}", bookmark.label);
            Button::new(id)
                .debug_selector(move || format!("bookmark-{id}-{index}"))
                .ghost()
                .xsmall()
                .flex_none()
                .text_color(theme.muted_foreground)
                .icon(icon)
                .accessibility_label(label.clone())
                .tooltip(label)
        };
        div()
            .id(format!("bookmark:{:?}", path.as_os_str()))
            .flex()
            .items_center()
            .h(px(SIDEBAR_ROW))
            .rounded(px(ITEM_RADIUS))
            .when(path.as_os_str() == current.as_os_str(), |el| {
                el.glass_raised(cx)
            })
            .child(
                Button::new("open")
                    .debug_selector(move || {
                        if unavailable {
                            format!("bookmark-unavailable-{index}")
                        } else {
                            format!("bookmark-open-{index}")
                        }
                    })
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(SIDEBAR_INDENT))
                    .pr_1()
                    .text_color(if unavailable {
                        theme.muted_foreground
                    } else {
                        theme.sidebar_foreground
                    })
                    .accessibility_label(label.clone())
                    .tooltip(format!("{label}\n{}", path.display()))
                    .child(if unavailable {
                        Icon::new(AssetIcon::TriangleAlert)
                            .small()
                            .text_color(theme.warning)
                    } else {
                        Icon::new(AssetIcon::Folder)
                            .small()
                            .text_color(theme.yellow)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SIDEBAR_LABEL))
                            .child(bookmark.label.clone()),
                    )
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, window, cx| this.open_bookmark(path.clone(), window, cx)
                    })),
            )
            .child(
                control("up", AssetIcon::ArrowUp, "Move up")
                    .disabled(index == 0)
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.reorder_bookmark(&path, -1, cx)
                    })),
            )
            .child(
                control("down", AssetIcon::ArrowDown, "Move down")
                    .disabled(index + 1 == self.bookmarks.len())
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.reorder_bookmark(&path, 1, cx)
                    })),
            )
            .child(
                control("remove", AssetIcon::Close, "Remove bookmark").on_click(cx.listener({
                    let path = path.clone();
                    move |this, _, _, cx| {
                        if remove_bookmark(&mut this.bookmarks, &path) {
                            this.save_bookmarks(cx);
                        }
                    }
                })),
            )
    }

    fn render_persistence_warnings(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let warnings: Vec<_> = self
            .startup_warnings
            .iter()
            .cloned()
            .chain(self.bookmark_error.iter().cloned())
            .chain(
                self.persistence
                    .iter()
                    .flat_map(|writer| writer.read(cx).warnings()),
            )
            .collect();
        (!warnings.is_empty()).then(|| {
            div()
                .id("persistence-warning")
                .debug_selector(|| "persistence-warning".into())
                .absolute()
                .bottom(px(BAR_HEIGHT))
                .left_0()
                .right_0()
                .glass_floating(cx)
                .text_color(cx.theme().warning)
                .text_xs()
                .px_2()
                .py_1()
                .children(warnings.into_iter().map(|warning| div().child(warning)))
        })
    }

    fn render_sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let glass = Glass::of(cx);
        let current = self.active_pane(cx).read(cx).dir().to_path_buf();
        let sidebar_open = self.sidebar_open;
        // Sampled while collapsed too: the transition's state lives only as long as
        // it is sampled, and reopening animates from the collapsed value.
        let reveal = motion::value(
            ("sidebar", "reveal"),
            if sidebar_open { 1.0_f32 } else { 0.0 },
            Speed::Fast,
            window,
            cx,
        );
        let sidebar_label = if sidebar_open {
            "Hide sidebar"
        } else {
            "Show sidebar"
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT))
            .px_1()
            .gap_2()
            .border_b_1()
            .border_color(glass.hairline)
            .child(
                Button::new("sidebar-toggle")
                    .debug_selector(|| "sidebar-toggle".into())
                    .ghost()
                    .small()
                    .icon(if sidebar_open {
                        AssetIcon::PanelLeftClose
                    } else {
                        AssetIcon::PanelLeftOpen
                    })
                    .aria_expanded(sidebar_open)
                    .accessibility_label(sidebar_label)
                    .tooltip(sidebar_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_open = !this.sidebar_open;
                        if this.sidebar_open {
                            this.refresh_bookmarks(cx);
                        }
                        this.remember_session(cx);
                        cx.notify();
                    })),
            )
            .child(DragRegion::new("sidebar-drag").when(sidebar_open, |el| {
                el.child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(AssetIcon::FolderOpen)
                                .small()
                                .flex_none()
                                .text_color(glass.accent),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(SIDEBAR_LABEL))
                                .text_color(theme.muted_foreground)
                                .child(APP_TITLE),
                        ),
                )
            }));
        let corners = titlebar::workspace_corners(window, cx);
        // The sidebar paints the window sheet itself. Nothing paints it under the
        // content well, whose own fill is translucent over a translucent backdrop.
        let shell = div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if sidebar_open {
                SIDEBAR_WIDTH
            } else {
                BAR_HEIGHT
            }))
            .h_full()
            .border_r_1()
            .border_color(glass.hairline)
            .rounded_tl(corners.top_left)
            .rounded_bl(corners.bottom_left)
            .bg(glass.sheet)
            .text_xs()
            .child(header);
        if !sidebar_open {
            return shell;
        }

        let needle = self.sidebar_needle(cx);
        let filtering = !needle.is_empty();
        let filter = div()
            .debug_selector(|| "sidebar-filter".into())
            .flex()
            .flex_none()
            .items_center()
            .h(px(SIDEBAR_FILTER_ROW))
            .px_1()
            .border_b_1()
            .border_color(glass.hairline)
            .when(reveal < 1.0, |el| el.opacity(reveal))
            .on_action(
                cx.listener(|this, _: &Escape, window, cx| this.clear_sidebar_filter(window, cx)),
            )
            .child(
                Input::new(&self.sidebar_filter)
                    .xsmall()
                    .appearance(false)
                    .cleanable(true)
                    .prefix(
                        Icon::new(AssetIcon::Search)
                            .small()
                            .text_color(theme.muted_foreground),
                    ),
            );

        let bookmarks = (!filtering
            || self
                .bookmarks
                .iter()
                .any(|bookmark| label_matches(&bookmark.label, &needle)))
        .then(|| {
            self.render_bookmarks(&current, &needle, cx)
                .into_any_element()
        });
        let place_rows = |devices: bool, cx: &mut Context<Self>| {
            self.places_in(devices, &needle)
                .map(|(index, place)| {
                    self.render_sidebar_item(
                        SidebarItem {
                            id: ("place", index).into(),
                            path: &place.path,
                            label: place.label.clone().into(),
                            icon: place_icon(place.kind),
                            tint: place_tint(place.kind, &theme),
                            usage: self.usage.get(&place.path).copied(),
                        },
                        &current,
                        cx,
                    )
                })
                .collect::<Vec<_>>()
        };
        let places = place_rows(false, cx);
        let devices = place_rows(true, cx);
        let recents: Vec<_> = self
            .recents_in(&needle)
            .map(|path| {
                self.render_sidebar_item(
                    SidebarItem {
                        id: Arc::<Path>::from(path.as_path()).into(),
                        path,
                        label: recent_label(path).into(),
                        icon: AssetIcon::Folder,
                        tint: theme.yellow,
                        usage: None,
                    },
                    &current,
                    cx,
                )
            })
            .collect();
        let no_matches =
            bookmarks.is_none() && places.is_empty() && devices.is_empty() && recents.is_empty();

        // A section with no rows left is dropped, heading and all. The filter
        // shows its matches whether or not their section is collapsed.
        let section = |heading: Button, open: bool, rows: Vec<Button>| {
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .child(heading.flex_none().w_full())
                    .when(open || filtering, |el| el.children(rows))
            })
        };
        let heading = |selector, label, icon, open: bool| {
            section_heading(
                selector,
                label,
                icon,
                open || filtering,
                theme.muted_foreground,
            )
        };
        let places = section(
            heading(
                "places-toggle",
                "Places",
                AssetIcon::Folder,
                self.places_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.places_open = !this.places_open;
                cx.notify();
            })),
            self.places_open,
            places,
        );
        let devices = section(
            heading(
                "devices-toggle",
                "Devices",
                AssetIcon::HardDrive,
                self.devices_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.devices_open = !this.devices_open;
                cx.notify();
            })),
            self.devices_open,
            devices,
        );
        let recents = section(
            heading(
                "recents-toggle",
                "Recents",
                AssetIcon::Clock,
                self.recents_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.recents_open = !this.recents_open;
                cx.notify();
            })),
            self.recents_open,
            recents,
        );

        let slide = theme.motion.distance_short.0;
        shell.child(filter).child(
            div()
                .id("sidebar-items")
                .debug_selector(|| "sidebar-items".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_1p5()
                .px_1p5()
                .py_1p5()
                .overflow_y_scroll()
                .when(reveal < 1.0, |el| {
                    el.opacity(reveal).left(rems(-(1.0 - reveal) * slide))
                })
                .children(bookmarks)
                .children(places)
                .children(devices)
                .children(recents)
                .when(no_matches, |el| {
                    el.child(
                        div()
                            .debug_selector(|| "sidebar-no-matches".into())
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(SIDEBAR_ROW))
                            .px_1p5()
                            .text_color(theme.muted_foreground)
                            .child("No matches"),
                    )
                }),
        )
    }

    fn render_sidebar_item(
        &self,
        item: SidebarItem<'_>,
        current: &Path,
        cx: &mut Context<Self>,
    ) -> Button {
        let SidebarItem {
            id,
            path,
            label,
            icon,
            tint,
            usage,
        } = item;
        let glass = Glass::of(cx);
        let foreground = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let active = path == current;
        let path = path.to_path_buf();
        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(SIDEBAR_LABEL))
            .child(label.clone());
        let tooltip = match usage {
            Some(usage) => format!(
                "{}\n{} free of {}",
                path.display(),
                format::size(usage.free),
                format::size(usage.total)
            ),
            None => path.display().to_string(),
        };
        Button::new(id)
            .ghost()
            .xsmall()
            .flex_none()
            .h(px(SIDEBAR_ROW))
            .w_full()
            .pl(px(SIDEBAR_INDENT))
            .pr_2()
            .rounded(px(ITEM_RADIUS))
            .accessibility_label(label)
            .tooltip(tooltip)
            .text_color(foreground)
            .when(active, |el| el.glass_raised(cx))
            .child(Icon::new(icon).small().text_color(tint))
            .map(|el| match usage {
                None => el.child(name),
                // A device row grows by the bar under its label.
                Some(usage) => el.h_auto().py_1().child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.0))
                        .child(
                            div().flex().items_center().gap_2().child(name).child(
                                div()
                                    .flex_none()
                                    .text_color(muted)
                                    .child(format!("{} free", format::size(usage.free))),
                            ),
                        )
                        .child(
                            div()
                                .h(px(3.0))
                                .w_full()
                                .rounded_full()
                                .bg(glass.edge)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(glass.accent)
                                        .w(relative(usage.used_fraction())),
                                ),
                        ),
                ),
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let path = path.clone();
                this.active_panel()
                    .update(cx, |panel, cx| panel.navigate(path, window, cx));
            }))
    }
}

/// A section heading: its icon, its label, and a chevron showing whether the
/// section is open.
fn section_heading(
    selector: &'static str,
    label: &'static str,
    icon: AssetIcon,
    open: bool,
    color: Hsla,
) -> Button {
    Button::new(selector)
        .debug_selector(move || selector.into())
        .ghost()
        .xsmall()
        .h(px(SIDEBAR_ROW))
        .px_1p5()
        .text_color(color)
        .aria_expanded(open)
        .accessibility_label(label)
        .child(Icon::new(icon).xsmall())
        .child(div().flex_1().child(label))
        .child(
            Icon::new(if open {
                AssetIcon::ChevronDown
            } else {
                AssetIcon::ChevronRight
            })
            .xsmall(),
        )
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.render_sidebar(window, cx).into_any_element();
        let content = self.render_content(window, cx).into_any_element();
        div()
            .id("workspace")
            .when(!self.batch_dialog_open(), |root| {
                root.key_context(WORKSPACE)
            })
            .flex()
            .relative()
            .size_full()
            .text_color(cx.theme().foreground)
            .capture_action(cx.listener(Self::batch_rename_on_f2))
            .on_action(cx.listener(Self::batch_rename_command))
            .on_action(cx.listener(Self::undo_batch_rename))
            .on_action(cx.listener(Self::toggle_split))
            .on_action(cx.listener(Self::toggle_folder_sizes))
            .on_action(cx.listener(Self::reset_column_widths))
            .on_action(cx.listener(Self::focus_other_panel))
            .on_action(cx.listener(Self::toggle_inspector))
            .on_action(cx.listener(Self::show_inspector))
            .on_action(cx.listener(Self::toggle_bookmark))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| this.focus_list(window, cx)))
            .on_action(cx.listener(|this, _: &FocusFileOperations, window, cx| {
                this.file_ops
                    .update(cx, |queue, cx| queue.focus(window, cx));
            }))
            .on_action(cx.listener(Self::forward_to_panel::<GoBack>))
            .on_action(cx.listener(Self::forward_to_panel::<GoForward>))
            .on_action(cx.listener(Self::forward_to_panel::<GoUp>))
            .capture_action(cx.listener(|this, _: &Refresh, _, cx| {
                this.refresh_bookmarks(cx);
            }))
            .on_action(cx.listener(Self::forward_to_panel::<Refresh>))
            .on_action(cx.listener(Self::forward_to_panel::<ToggleHidden>))
            .on_action(cx.listener(Self::forward_to_panel::<NewFolder>))
            .on_action(cx.listener(Self::forward_to_panel::<NewTab>))
            .on_action(cx.listener(Self::forward_to_panel::<CloseTab>))
            .on_action(cx.listener(Self::forward_to_panel::<NextTab>))
            .on_action(cx.listener(Self::forward_to_panel::<PreviousTab>))
            .on_action(cx.listener(Self::forward_to_panel::<FocusAddress>))
            .on_action(cx.listener(Self::forward_to_panel::<FocusFilter>))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.toggle_palette("", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &GoToFolder, window, cx| this.toggle_goto("", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenSearch, window, cx| this.toggle_search(window, cx)),
            )
            .child(sidebar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .h_full()
                    .child(content)
                    .child(self.file_ops.clone())
                    .children(self.render_persistence_warnings(cx)),
            )
            .children(self.overlay.as_ref().map(|overlay| overlay.view.clone()))
    }
}

impl Workspace {
    /// The panels and the inspector. The file-operations bar sits below them only
    /// while it has something to show.
    ///
    /// The inspector paints no fill behind its chrome, so the sheet goes under the
    /// whole dock here. A panel's tab strip paints its own.
    ///
    /// The rightmost column meets the window's right-hand corners, and its top
    /// row ends in the window controls on a client-decorated window. When the
    /// inspector is open it is that column, and the controls get a row above it.
    fn render_content(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let glass = Glass::of(cx);
        let split = self.panels.len() > 1;
        let active = self.active;
        let corners = titlebar::workspace_corners(window, cx);
        let right = Corners {
            top_right: corners.top_right,
            bottom_right: corners.bottom_right,
            ..Corners::default()
        };
        let controls = titlebar::client_decorated(window, cx);
        let last = self.panels.len() - 1;
        let docked = self.inspector.is_some();
        for (index, slot) in self.panels.iter().enumerate() {
            let frame = if index == last && !docked {
                FrameEdge {
                    window_controls: controls,
                    corners: right,
                }
            } else {
                FrameEdge::default()
            };
            slot.panel
                .update(cx, |panel, cx| panel.set_frame_edge(frame, cx));
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .children(self.panels.iter().enumerate().map(|(index, slot)| {
                let corners = if index == last && !docked {
                    right
                } else {
                    Corners::default()
                };
                // 1 on the active panel, 0 on the other.
                let on = motion::value(
                    (("panel", index), "active"),
                    if index == active { 1.0_f32 } else { 0.0 },
                    Speed::Fast,
                    window,
                    cx,
                );
                div()
                    .flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(index > 0, |el| el.border_l_1().border_color(glass.hairline))
                    .child(slot.panel.clone())
                    .when(split && on > 0.0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.0))
                                .rounded_tr(corners.top_right)
                                .bg(glass.accent.opacity(on)),
                        )
                    })
                    .when(split && on < 1.0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded_tr(corners.top_right)
                                .rounded_br(corners.bottom_right)
                                .bg(glass.content.opacity(INACTIVE_PANEL_DIM * (1.0 - on))),
                        )
                    })
            }))
            .children(self.inspector.clone().map(|inspector| {
                let workspace = cx.weak_entity();
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h_full()
                    .rounded_tr(right.top_right)
                    .rounded_br(right.bottom_right)
                    .bg(glass.sheet)
                    .when(controls, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_none()
                                .h(px(BAR_HEIGHT))
                                .child(DragRegion::new("dock-drag"))
                                .child(WindowControls::new(move |window, cx| {
                                    workspace
                                        .update(cx, |this, cx| this.close_window(window, cx))
                                        .ok();
                                })),
                        )
                    })
                    .child(div().flex().flex_1().min_h_0().child(inspector))
            }))
    }
}

fn place_icon(kind: PlaceKind) -> AssetIcon {
    match kind {
        PlaceKind::Home => AssetIcon::House,
        PlaceKind::Root | PlaceKind::Mount => AssetIcon::HardDrive,
        PlaceKind::Desktop => AssetIcon::Monitor,
        PlaceKind::Documents => AssetIcon::FileText,
        PlaceKind::Downloads => AssetIcon::Download,
        PlaceKind::Music => AssetIcon::Music,
        PlaceKind::Pictures => AssetIcon::Image,
        PlaceKind::Videos => AssetIcon::Video,
    }
}

/// The colour of a place's icon. Each kind keeps one hue, so a place is found by
/// colour as well as by shape; the label still names it.
fn place_tint(kind: PlaceKind, theme: &Theme) -> Hsla {
    match kind {
        PlaceKind::Home => theme.yellow,
        PlaceKind::Root | PlaceKind::Mount => theme.sidebar_foreground,
        PlaceKind::Desktop => theme.blue,
        PlaceKind::Documents => theme.cyan,
        PlaceKind::Downloads => theme.green,
        PlaceKind::Music => theme.magenta,
        PlaceKind::Pictures => theme.blue_light,
        PlaceKind::Videos => theme.red,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use file_explorer_core::TransferKind;
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, size};

    #[gpui_kit::test]
    async fn file_operations_bar_takes_space_only_while_it_has_content(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        cx.executor().allow_parking();
        let root = tempfile::tempdir().expect("temp dir");
        let source = root.path().join("notes.txt");
        let destination = root.path().join("destination");
        std::fs::write(&source, "new").expect("write source");
        std::fs::create_dir(&destination).expect("create destination");
        std::fs::write(destination.join("notes.txt"), "old").expect("write existing");
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
        cx.update(|window, _| window.activate_window());
        let height = px(640.0);
        cx.simulate_resize(size(px(960.0), height));
        cx.run_until_parked();

        let view_bottom = |cx: &mut VisualTestContext| {
            cx.debug_bounds("bottom-view")
                .expect("bottom view")
                .bottom()
        };
        let idle = |cx: &mut VisualTestContext| {
            assert!(cx.debug_bounds("file-ops-bar").is_none());
            assert!(view_bottom(cx) > height - px(BAR_HEIGHT));
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        };
        idle(cx);

        workspace.update(cx, |workspace, cx| {
            workspace.enqueue(
                TransferRequest {
                    id: 0,
                    kind: TransferKind::Copy,
                    sources: vec![source],
                    destination: Some(destination),
                },
                cx,
            )
        });
        let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
        cx.condition(&queue, |queue, _| queue.conflict().is_some())
            .await;
        cx.run_until_parked();
        let bar = cx.debug_bounds("file-ops-bar").expect("bar while busy");
        assert_eq!(bar.bottom(), height);
        assert!(view_bottom(cx) <= bar.top());

        click(cx, "file-ops-skip");
        cx.condition(&queue, |queue, _| !queue.is_busy()).await;
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-ops-outcome").is_some());
        click(cx, "file-ops-dismiss");
        idle(cx);
    }

    // Windows routes the control through native hit testing, not this click handler.
    #[cfg(not(target_os = "windows"))]
    #[gpui_kit::test]
    async fn the_title_bar_close_control_waits_for_running_file_operations(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        cx.executor().allow_parking();
        let root = tempfile::tempdir().expect("temp dir");
        let source = root.path().join("notes.txt");
        let destination = root.path().join("destination");
        std::fs::write(&source, "new").expect("write source");
        std::fs::create_dir(&destination).expect("create destination");
        std::fs::write(destination.join("notes.txt"), "old").expect("write existing");
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(960.0), px(640.0)));
        let handle = cx.update(|window, _| window.window_handle());
        cx.cx.simulate_window_decorations_change(
            handle,
            gpui_kit::Decorations::Client {
                tiling: gpui_kit::Tiling::default(),
            },
        );
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        workspace.update(cx, |workspace, cx| {
            workspace.enqueue(
                TransferRequest {
                    id: 0,
                    kind: TransferKind::Copy,
                    sources: vec![source],
                    destination: Some(destination),
                },
                cx,
            )
        });
        let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
        cx.condition(&queue, |queue, _| queue.conflict().is_some())
            .await;
        cx.run_until_parked();

        // The tab strip's controls, then the inspector dock's.
        for docked in [false, true] {
            if docked {
                cx.dispatch_action(ShowInspector);
                cx.run_until_parked();
            }
            let close = cx.debug_bounds("window-close").expect("close control");
            cx.simulate_click(close.center(), Modifiers::none());
            cx.run_until_parked();
            assert!(
                !cx.cx.update(|cx| cx.windows().is_empty()),
                "docked: {docked}"
            );
        }
        assert!(cx.debug_bounds("file-ops-bar").is_some());

        let skip = cx.debug_bounds("file-ops-skip").expect("skip");
        cx.simulate_click(skip.center(), Modifiers::none());
        cx.condition(&queue, |queue, _| !queue.is_busy()).await;
        let close = cx.debug_bounds("window-close").expect("close control");
        cx.simulate_click(close.center(), Modifiers::none());
        assert!(cx.cx.update(|cx| cx.windows().is_empty()));
    }

    #[gpui_kit::test]
    fn sidebar_disclosures_keep_recents_available_to_the_active_panel(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let child = root.path().join("child");
        std::fs::create_dir(&child).expect("create child");
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1000.0), px(900.0)));
        workspace.update(cx, |workspace, cx| {
            workspace.places.clear();
            cx.notify();
        });
        cx.run_until_parked();
        cx.dispatch_action(ToggleSplit);
        cx.update(|window, cx| {
            let panel = workspace.read(cx).active_panel().clone();
            panel.update(cx, |panel, cx| {
                panel.navigate(child.clone(), window, cx);
            });
        });
        cx.run_until_parked();

        for (selector, sidebar_open, recents_open) in [
            ("recents-toggle", true, false),
            ("sidebar-toggle", false, false),
            ("sidebar-toggle", true, false),
            ("recents-toggle", true, true),
        ] {
            let button = cx.debug_bounds(selector).expect("disclosure button");
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("recents-toggle").is_some(), sidebar_open);
            assert_eq!(
                cx.update(|_, cx| workspace.read(cx).recents_open),
                recents_open
            );
        }
        let recents = cx.debug_bounds("recents-toggle").expect("Recents heading");
        let previous_folder = point(recents.center().x, recents.bottom() + px(1.5 * SIDEBAR_ROW));
        cx.simulate_click(previous_folder, Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let workspace = workspace.read(cx);
            assert_eq!(workspace.active, 1);
            assert_eq!(workspace.active_pane(cx).read(cx).dir(), root.path());
        });
    }

    #[gpui_kit::test]
    fn empty_bookmarks_show_a_hint_until_one_is_added(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let (_, cx) =
            cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(960.0), px(640.0)));
        cx.run_until_parked();

        let hint = cx.debug_bounds("bookmarks-empty").expect("empty hint");
        let toggle = cx
            .debug_bounds("bookmarks-toggle")
            .expect("Bookmarks heading");
        assert!(hint.top() >= toggle.bottom());
        assert!(hint.size.height > px(0.0));
        cx.simulate_keystrokes("ctrl-b");
        cx.run_until_parked();
        assert!(cx.debug_bounds("bookmarks-empty").is_none());
        assert!(cx.debug_bounds("bookmark-open-0").is_some());
        cx.simulate_keystrokes("ctrl-b");
        cx.run_until_parked();
        assert!(cx.debug_bounds("bookmarks-empty").is_some());

        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("bookmarks-empty").is_none());
    }
}
