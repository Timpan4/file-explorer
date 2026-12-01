//! The window: a places sidebar and one or two panels side by side. Window-level
//! actions (split, switch panel) live here; everything about a folder view lives in
//! `Panel` and `Pane`.

mod overlays;

use crate::actions::*;
use crate::file_list::ROW_HEIGHT;
use crate::file_ops::{FileClipboard, FileCommand, FileOpsQueue, Finished};
use crate::format;
use crate::glass::{Glass, GlassStyled as _};
use crate::inspector::Inspector;
use crate::motion::{self, Speed};
use crate::pane::Pane;
use crate::panel::{BAR_HEIGHT, Panel, PanelEvent};
use crate::persistence::{self, Persistence, StartupState};
use file_explorer_core::state::{
    Bookmark, PanelSnapshot, SessionSnapshot, TabSnapshot, add_bookmark, move_bookmark,
    remove_bookmark,
};
use file_explorer_core::{RecentFolders, TransferRequest};
use file_explorer_fs::{Place, PlaceKind, Usage, places, usage};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    Action, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, prelude::FluentBuilder as _, px, relative, rems,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const SIDEBAR_WIDTH: f32 = 210.0;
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
    recents_open: bool,
    bookmarks_open: bool,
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
    /// The right-hand dock, following the active pane. `None` while hidden.
    inspector: Option<Entity<Inspector>>,
    clipboard: Entity<FileClipboard>,
    file_ops: Entity<FileOpsQueue>,
    _file_ops_subscription: Subscription,
}

fn is_device(place: &Place) -> bool {
    matches!(place.kind, PlaceKind::Root | PlaceKind::Mount)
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
        let file_ops_subscription = cx.subscribe(&file_ops, Self::on_file_ops_finished);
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
            recents_open: true,
            bookmarks_open: true,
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
            inspector: None,
            clipboard,
            file_ops,
            _file_ops_subscription: file_ops_subscription,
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

    fn file_operation(&self, command: &FileCommand, cx: &mut Context<Self>) {
        match command {
            FileCommand::Capture(mode, paths) => self.clipboard.update(cx, |clipboard, cx| {
                clipboard.capture(*mode, paths.clone());
                cx.notify();
            }),
            FileCommand::Paste(dir) => self.file_ops.update(cx, |queue, cx| {
                queue.paste(dir.clone(), cx);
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
        let focus = panel.read(cx).focus_handle().clone();
        let panel_events =
            cx.subscribe_in(
                &panel,
                window,
                |this, panel, event, window, cx| match event {
                    PanelEvent::Closed => this.close_panel(panel, window, cx),
                    PanelEvent::Visited(dir) => {
                        this.recent.visit(dir);
                        this.bookmark_navigation = None;
                        this.bookmark_error = None;
                        this.remember_session(cx);
                        cx.notify();
                    }
                    PanelEvent::FileOperation(command) => this.file_operation(command, cx),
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
        let changed = cx.observe(&panel, |this, _, cx| {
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

    fn close_panel(&mut self, panel: &Entity<Panel>, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() == 1 {
            if self.file_ops.update(cx, FileOpsQueue::can_close) {
                window.remove_window();
            }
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

    fn render_bookmarks(&self, current: &Path, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let open = self.bookmarks_open;
        let pinned = self
            .bookmarks
            .iter()
            .any(|bookmark| bookmark.path.as_os_str() == current.as_os_str());
        let pin_label = if pinned {
            "Remove current folder bookmark"
        } else {
            "Bookmark current folder"
        };
        let disclosure = Button::new("bookmarks-toggle")
            .debug_selector(|| "bookmarks-toggle".into())
            .ghost()
            .xsmall()
            .flex_1()
            .h(px(ROW_HEIGHT))
            .px_2()
            .text_color(theme.muted_foreground)
            .aria_expanded(open)
            .accessibility_label("Bookmarks")
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(div().flex_1().child("Bookmarks"))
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
            .mt_2()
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
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No bookmarks (Ctrl+B)"),
                )
            })
            .when(open, |el| {
                el.children(
                    self.bookmarks.iter().enumerate().map(|(index, bookmark)| {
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
            .h(px(ROW_HEIGHT))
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
                    .small()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px_2()
                    .text_color(if unavailable {
                        theme.muted_foreground
                    } else {
                        theme.sidebar_foreground
                    })
                    .accessibility_label(label.clone())
                    .tooltip(format!("{label}\n{}", path.display()))
                    .child(
                        Icon::new(if unavailable {
                            AssetIcon::TriangleAlert
                        } else {
                            AssetIcon::Folder
                        })
                        .text_color(theme.muted_foreground)
                        .xsmall(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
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
            .when(sidebar_open, |el| el.child("Folders"));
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
            .text_sm()
            .child(header);
        if !sidebar_open {
            return shell;
        }

        let section = |label: &'static str| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(ROW_HEIGHT))
                .px_2()
                .mt_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
        };
        let item = |id: ElementId,
                    path: &Path,
                    label: SharedString,
                    icon,
                    usage: Option<Usage>,
                    cx: &mut Context<Self>| {
            let active = path == current;
            let path = path.to_path_buf();
            Button::new(id)
                .ghost()
                .small()
                .flex_none()
                .h(px(ROW_HEIGHT))
                .w_full()
                .px_2()
                .rounded(px(ITEM_RADIUS))
                .accessibility_label(label.clone())
                .tooltip(path.display().to_string())
                .text_color(cx.theme().sidebar_foreground)
                .when(active, |el| el.glass_raised(cx))
                .child(
                    Icon::new(icon)
                        .small()
                        .text_color(cx.theme().muted_foreground),
                )
                .when(usage.is_none(), |el| {
                    el.child(div().flex_1().min_w_0().truncate().child(label.clone()))
                })
                .when_some(usage, |el, usage| {
                    el.h_auto().py_1().child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().truncate().child(label))
                            .child(
                                div()
                                    .h(px(4.0))
                                    .w_full()
                                    .rounded_full()
                                    .bg(glass.edge)
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(cx.theme().blue)
                                            .w(relative(usage.used_fraction())),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{} free of {}",
                                        format::size(usage.free),
                                        format::size(usage.total)
                                    )),
                            ),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let path = path.clone();
                    this.active_panel()
                        .update(cx, |panel, cx| panel.navigate(path, window, cx));
                }))
        };

        let places = |devices: bool, cx: &mut Context<Self>| {
            self.places
                .iter()
                .enumerate()
                .filter(|(_, place)| is_device(place) == devices)
                .map(|(index, place)| {
                    item(
                        ("place", index).into(),
                        &place.path,
                        place.label.clone().into(),
                        place_icon(place.kind),
                        self.usage.get(&place.path).copied(),
                        cx,
                    )
                })
                .collect::<Vec<_>>()
        };
        let recents_open = self.recents_open;
        let recents = Button::new("recents-toggle")
            .debug_selector(|| "recents-toggle".into())
            .ghost()
            .xsmall()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_2()
            .text_color(theme.muted_foreground)
            .aria_expanded(recents_open)
            .accessibility_label("Recents")
            .child(
                Icon::new(if recents_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(div().flex_1().child("Recents"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.recents_open = !this.recents_open;
                cx.notify();
            }));
        let slide = theme.motion.distance_short.0;
        shell.child(
            div()
                .id("sidebar-items")
                .debug_selector(|| "sidebar-items".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px_2()
                .pb_2()
                .overflow_y_scroll()
                .when(reveal < 1.0, |el| {
                    el.opacity(reveal).left(rems(-(1.0 - reveal) * slide))
                })
                .child(self.render_bookmarks(&current, cx))
                .child(section("Places"))
                .children(places(false, cx))
                .child(section("Devices"))
                .children(places(true, cx))
                .child(recents.mt_2())
                .when(recents_open, |el| {
                    el.children(self.recent.paths().iter().map(|path| {
                        let label = path.file_name().unwrap_or(path.as_os_str());
                        item(
                            Arc::<Path>::from(path.as_path()).into(),
                            path,
                            label.to_string_lossy().into_owned().into(),
                            IconName::Folder,
                            None,
                            cx,
                        )
                    }))
                }),
        )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.render_sidebar(window, cx).into_any_element();
        let content = self.render_content(window, cx).into_any_element();
        div()
            .id("workspace")
            .key_context(WORKSPACE)
            .flex()
            .relative()
            .size_full()
            .bg(Glass::of(cx).sheet)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::toggle_split))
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
    fn render_content(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let glass = Glass::of(cx);
        let split = self.panels.len() > 1;
        let active = self.active;
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .children(self.panels.iter().enumerate().map(|(index, slot)| {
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
                                .bg(glass.accent.opacity(on)),
                        )
                    })
                    .when(split && on < 1.0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(glass.content.opacity(INACTIVE_PANEL_DIM * (1.0 - on))),
                        )
                    })
            }))
            .children(self.inspector.clone())
    }
}

fn place_icon(kind: PlaceKind) -> IconName {
    match kind {
        PlaceKind::Home => IconName::Inbox,
        PlaceKind::Root | PlaceKind::Mount => IconName::HardDrive,
        PlaceKind::Desktop => IconName::LayoutDashboard,
        PlaceKind::Documents => IconName::FileText,
        PlaceKind::Downloads => IconName::ArrowDown,
        PlaceKind::Music => IconName::Mic,
        PlaceKind::Pictures => IconName::Frame,
        PlaceKind::Videos => IconName::Play,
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

        let filter_bottom = |cx: &mut VisualTestContext| {
            cx.debug_bounds("filter-input")
                .expect("filter input")
                .bottom()
        };
        let idle = |cx: &mut VisualTestContext| {
            assert!(cx.debug_bounds("file-ops-bar").is_none());
            assert!(filter_bottom(cx) > height - px(BAR_HEIGHT));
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
        assert!(filter_bottom(cx) <= bar.top());

        click(cx, "file-ops-skip");
        cx.condition(&queue, |queue, _| !queue.is_busy()).await;
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-ops-outcome").is_some());
        click(cx, "file-ops-dismiss");
        idle(cx);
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
        let previous_folder = point(recents.center().x, recents.bottom() + px(1.5 * ROW_HEIGHT));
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
