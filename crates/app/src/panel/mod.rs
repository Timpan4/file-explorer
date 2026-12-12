//! One panel: its tab strip, toolbar (navigation, breadcrumb/address, and filter), the
//! active tab's file list, and a bottom bar with the view controls and counts. The
//! workspace can lay out any combination of rows and columns.

use crate::actions::*;
use crate::file_list::HeaderResize;
use crate::file_ops::{FileClipboard, FileCommand};
use crate::glass::Glass;
use crate::pane::{Pane, PaneEvent};
use crate::thumbnails::Thumbnails;
use context_menu::ContextMenu;
use file_explorer_core::state::ColumnWidths;
use file_explorer_core::{GridDensity, TransferRequest, ViewMode, menu::PinnedActions};
use gpui_kit::component::input::InputState;
use gpui_kit::{
    AppContext as _, Context, Corners, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Rems, Render, ScrollHandle, SharedString, Styled as _,
    Subscription, Task, Window, div,
};
use list::GridState;
use std::path::PathBuf;

/// Height of the tab strip, the toolbar, and the dock headers level with them.
pub const BAR_HEIGHT: f32 = 32.0;
/// Label size of the tabs, the breadcrumb, and the inspector: 12.5px at a 16px rem.
pub(crate) const CHROME_TEXT: Rems = Rems(0.78125);

mod bottom_bar;
mod breadcrumb;
mod context_menu;
pub(crate) mod drag_drop;
mod list;
mod marquee;
mod tab_drag;
mod tabs;
pub(crate) use tab_drag::TabDrag;
mod toolbar;

pub(crate) enum PanelEvent {
    Vacated,
    /// The panel's last tab was closed.
    Closed,
    /// The title bar's close control was pressed.
    CloseWindow,
    /// One of the panel's tabs arrived at a folder.
    Visited(gpui_kit::EntityId, PathBuf),
    Activated(gpui_kit::EntityId),
    TransferTab {
        pane: gpui_kit::EntityId,
        detach: bool,
    },
    Scrolled(gpui_kit::EntityId),
    FileOperation(FileCommand),
    DropTransfer(TransferRequest),
    /// Show a folder in the other panel, splitting the window first. The other panel
    /// takes focus, as it does when a split opens.
    OpenInOtherPanel(PathBuf),
    /// Add the folder to the bookmarks, or remove it if it is already there.
    ToggleBookmarkPath(PathBuf),
    Connect(String),
}

struct Tab {
    pane: Entity<Pane>,
    pending_error: Option<String>,
    _subscription: Subscription,
}

/// Where a panel meets the window frame. The workspace sets it as it lays the
/// panels out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FrameEdge {
    /// The tab strip ends in the window controls.
    pub window_controls: bool,
    /// The panel's corners that are window corners; its fills round them.
    pub corners: Corners<Pixels>,
}

pub struct Panel {
    tabs: Vec<Tab>,
    active: usize,
    address: Entity<InputState>,
    /// The toolbar shows a clickable breadcrumb until the user asks to type a path.
    editing_address: bool,
    /// The address bar's prefilled text and the folder it was made from.
    address_origin: Option<(String, PathBuf)>,
    /// Checks that a typed address is a folder, off the UI thread.
    address_check: Option<Task<()>>,
    filter: Entity<InputState>,
    /// Last failed action, shown in the bottom bar until the next navigation.
    error: Option<String>,
    context_menu: Option<ContextMenu>,
    menu_pins: Entity<PinnedActions>,
    header_resize: HeaderResize,
    _column_widths_subscription: Subscription,
    clipboard: Entity<FileClipboard>,
    /// Details or grid, shared by the panel's tabs.
    view_mode: ViewMode,
    fallback_mode: ViewMode,
    /// The grid's tile size, kept while the details view shows.
    density: GridDensity,
    grid: GridState,
    marquee: Option<marquee::Marquee>,
    thumbnails: Entity<Thumbnails>,
    frame: FrameEdge,
    /// The tab strip's horizontal scroll, so an activated tab can be brought into view.
    tab_scroll: ScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// One zoom key press in logical pixels: the step core's density tests exercise
/// (128 px to 144 px).
const DENSITY_STEP_PX: i16 = 16;

impl EventEmitter<PanelEvent> for Panel {}

impl Panel {
    pub fn new(start: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let clipboard = cx.new(|_| FileClipboard::default());
        Self::with_clipboard(start, clipboard, window, cx)
    }

    pub(crate) fn with_clipboard(
        start: PathBuf,
        clipboard: Entity<FileClipboard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self::empty(clipboard, window, cx);
        panel.open_tab(start, window, cx);
        panel
    }

    pub(crate) fn empty(
        clipboard: Entity<FileClipboard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let thumbnails = cx.new(Thumbnails::new);
        let column_widths = cx.new(|_| ColumnWidths::default());
        let column_widths_subscription = cx.observe(&column_widths, |_, _, cx| cx.notify());
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::on_address_event),
            cx.subscribe_in(&filter, window, Self::on_filter_event),
            cx.observe(&clipboard, |_, _, cx| cx.notify()),
            cx.observe(&thumbnails, |_, _, cx| cx.notify()),
        ];
        Self {
            tabs: Vec::new(),
            active: 0,
            address,
            editing_address: false,
            address_origin: None,
            address_check: None,
            filter,
            error: None,
            context_menu: None,
            menu_pins: cx.new(|_| PinnedActions::default()),
            header_resize: HeaderResize::new(column_widths, cx.entity_id()),
            _column_widths_subscription: column_widths_subscription,
            clipboard,
            view_mode: ViewMode::default(),
            fallback_mode: ViewMode::default(),
            density: GridDensity::default(),
            grid: GridState::default(),
            marquee: None,
            thumbnails,
            frame: FrameEdge::default(),
            tab_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn frame_corners(&self) -> Corners<Pixels> {
        self.frame.corners
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub(crate) fn attach_column_widths(
        &mut self,
        widths: Entity<ColumnWidths>,
        cx: &mut Context<Self>,
    ) {
        self._column_widths_subscription = cx.observe(&widths, |_, _, cx| cx.notify());
        self.header_resize = HeaderResize::new(widths, cx.entity_id());
    }

    pub(crate) fn set_frame_edge(&mut self, frame: FrameEdge, cx: &mut Context<Self>) {
        if self.frame != frame {
            self.frame = frame;
            cx.notify();
        }
    }

    pub fn active_pane(&self) -> &Entity<Pane> {
        &self.tabs[self.active].pane
    }

    pub(crate) fn panes(&self) -> impl Iterator<Item = &Entity<Pane>> {
        self.tabs.iter().map(|tab| &tab.pane)
    }

    pub fn view_mode(&self) -> ViewMode {
        self.view_mode
    }

    /// Switches between details and grid. A grid mode also sets the remembered density.
    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if !crate::preferences::current(cx).is_some_and(|p| p.remember_views) {
            self.fallback_mode = mode;
        }
        self.apply_mode_with_anchor(mode, false, cx);
        let pane = self.active_pane().read(cx);
        let mut view = self.folder_view(pane.dir(), pane.sort(), pane.show_hidden(), cx);
        view.mode = mode.into();
        crate::preferences::remember(view, cx);
    }

    fn folder_view(
        &self,
        dir: &std::path::Path,
        sort: file_explorer_core::SortSpec,
        hidden: bool,
        cx: &gpui_kit::App,
    ) -> file_explorer_core::state::FolderView {
        crate::preferences::folder(dir, cx)
            .cloned()
            .unwrap_or_else(|| file_explorer_core::state::FolderView {
                path: dir.to_owned(),
                mode: self.view_mode.into(),
                sort,
                hidden,
            })
    }

    fn use_folder_view(&mut self, cx: &mut Context<Self>) {
        let mode = crate::preferences::folder(self.active_pane().read(cx).dir(), cx)
            .map_or(self.fallback_mode, |v| v.mode.into());
        self.apply_mode_with_anchor(mode, true, cx);
    }

    pub(crate) fn apply_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.fallback_mode = mode;
        self.use_folder_view(cx);
    }

    fn apply_mode_with_anchor(&mut self, mode: ViewMode, restore: bool, cx: &mut Context<Self>) {
        if let ViewMode::Grid(density) = mode {
            self.density = density;
        }
        if mode == self.view_mode {
            return;
        }
        match mode {
            ViewMode::Details => {
                self.thumbnails
                    .update(cx, |thumbnails, cx| thumbnails.cancel(cx));
                // `Pane` keeps its own handle in step with the cursor only while
                // details shows, so bring it back to the cursor.
                let pane = self.active_pane().read(cx);
                if restore && pane.filter().is_empty() && pane.has_complete_listing() {
                    pane.restore_viewport(&pane.scroll, 1);
                } else if let Some(position) = pane.selection().cursor_position(pane.rows()) {
                    pane.scroll
                        .scroll_to_item(position, gpui_kit::ScrollStrategy::Nearest);
                } else if pane.has_complete_listing() {
                    pane.restore_viewport(&pane.scroll, 1);
                }
            }
            ViewMode::Grid(_) if matches!(self.view_mode, ViewMode::Details) => {
                self.grid.reset(restore)
            }
            ViewMode::Grid(_) => {}
        }
        self.marquee = None;
        self.view_mode = mode;
        cx.notify();
    }

    /// Resizes grid tiles by `step` pixels, or back to the default with `None`. Does
    /// nothing in the details view.
    fn zoom(&mut self, step: Option<i16>, cx: &mut Context<Self>) {
        if let ViewMode::Grid(density) = self.view_mode {
            let density = step.map_or_else(GridDensity::default, |step| density.stepped(step));
            self.set_view_mode(ViewMode::Grid(density), cx);
        }
    }

    /// Grid columns of the last laid-out frame.
    pub fn grid_columns(&self) -> usize {
        self.grid.columns()
    }

    pub fn thumbnails(&self) -> &Entity<Thumbnails> {
        &self.thumbnails
    }

    /// The error currently shown in the panel's status bar.
    pub fn action_error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn file_operation(
        &mut self,
        cx: &mut Context<Self>,
        command: impl FnOnce(&Pane) -> FileCommand,
    ) {
        let command = command(self.active_pane().read(cx));
        self.emit_file_command(command, cx);
    }

    fn emit_file_command(&mut self, command: FileCommand, cx: &mut Context<Self>) {
        use crate::file_ops::ClipboardMode;
        use file_explorer_core::TransferKind;

        let (action, paths) = match &command {
            FileCommand::Capture(ClipboardMode::Copy, paths) => ("Copy", paths.as_slice()),
            FileCommand::Capture(ClipboardMode::Cut, paths) => ("Cut", paths.as_slice()),
            FileCommand::Compress(paths) => ("Compress", paths.as_slice()),
            FileCommand::Extract(path) => ("Extract", std::slice::from_ref(path)),
            FileCommand::Paste(dir) => ("Paste", std::slice::from_ref(dir)),
            FileCommand::Transfer(kind, paths) => {
                let action = match kind {
                    TransferKind::Trash => "Move to trash",
                    TransferKind::Duplicate => "Duplicate",
                    TransferKind::Copy => "Copy",
                    TransferKind::Move => "Move",
                };
                (action, paths.as_slice())
            }
        };
        let pane = self.active_pane().read(cx);
        if let Some(message) = paths
            .iter()
            .find_map(|path| pane.archive_action_error(action, path))
        {
            self.show_action_error(message, cx);
            return;
        }
        cx.emit(PanelEvent::FileOperation(command));
    }

    fn refuse_archive_action(&mut self, action: &str, cx: &mut Context<Self>) -> bool {
        let pane = self.active_pane().read(cx);
        if let Some(message) = pane.archive_action_error(action, pane.dir()) {
            self.show_action_error(message, cx);
            true
        } else {
            false
        }
    }

    pub fn navigate(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.active_pane()
            .update(cx, |pane, cx| pane.navigate(dir, cx));
        self.focus_list(window, cx);
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.active_pane().update(cx, |pane, cx| {
            pane.ensure_loaded(cx);
            pane.focus.clone()
        });
        window.focus(&focus, cx);
    }

    fn with_pane(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Pane, &mut Context<Pane>)) {
        self.active_pane().update(cx, f);
    }

    fn on_pane_event(
        &mut self,
        pane: &Entity<Pane>,
        event: &PaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PaneEvent::Navigated => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.pane == *pane) {
                    tab.pending_error = None;
                }
                cx.emit(PanelEvent::Visited(
                    pane.entity_id(),
                    pane.read(cx).dir().to_path_buf(),
                ));
                if pane == self.active_pane() {
                    self.error = None;
                    self.editing_address = false;
                    if !pane.read(cx).is_showing_previous_folder() {
                        self.use_folder_view(cx);
                    }
                    self.sync_filter(window, cx);
                }
            }
            PaneEvent::FolderShown => {
                if pane == self.active_pane() && !pane.read(cx).is_showing_previous_folder() {
                    self.use_folder_view(cx);
                }
            }
            // Prepaint already showed the new viewport. Saving it needs no redraw.
            PaneEvent::Scrolled => return cx.emit(PanelEvent::Scrolled(pane.entity_id())),
            PaneEvent::ViewChanged {
                dir,
                sort,
                hidden,
                sorting,
            } => {
                let mut view = self.folder_view(dir, *sort, *hidden, cx);
                if *sorting {
                    view.sort = *sort;
                } else {
                    view.hidden = *hidden;
                }
                crate::preferences::remember(view, cx);
            }
            PaneEvent::Failed(message) => {
                if pane == self.active_pane() {
                    self.error = Some(message.clone());
                } else if let Some(tab) = self.tabs.iter_mut().find(|t| t.pane == *pane) {
                    tab.pending_error = Some(message.clone());
                }
            }
        }
        cx.notify();
    }

    fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        if self.refuse_archive_action("New folder", cx) {
            return;
        }
        let pane = self.active_pane();
        let filtered = !pane.read(cx).filter().is_empty();
        let task = pane.update(cx, |pane, cx| pane.new_folder(window, cx));
        if filtered {
            self.sync_filter(window, cx);
        }
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                this.update(cx, |panel, cx| {
                    panel.error = Some(format!("New folder failed: {error}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("panel")
            .key_context(PANEL)
            .track_focus(&self.focus)
            .on_mouse_down(
                gpui_kit::MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
                cx.listener(|this, _, w, cx| {
                    this.focus_list(w, cx);
                    this.with_pane(cx, |p, cx| p.go_back(cx));
                }),
            )
            .on_mouse_down(
                gpui_kit::MouseButton::Navigate(gpui_kit::NavigationDirection::Forward),
                cx.listener(|this, _, w, cx| {
                    this.focus_list(w, cx);
                    this.with_pane(cx, |p, cx| p.go_forward(cx));
                }),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .on_action(
                cx.listener(|this, _: &GoBack, _, cx| this.with_pane(cx, |p, cx| p.go_back(cx))),
            )
            .on_action(cx.listener(|this, _: &GoForward, _, cx| {
                this.with_pane(cx, |p, cx| p.go_forward(cx))
            }))
            .on_action(cx.listener(|this, _: &GoUp, _, cx| this.with_pane(cx, |p, cx| p.go_up(cx))))
            .on_action(
                cx.listener(|this, _: &Refresh, _, cx| this.with_pane(cx, |p, cx| p.retry(cx))),
            )
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| {
                this.with_pane(cx, |p, cx| p.toggle_hidden(cx))
            }))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(Self::new_file))
            .on_action(cx.listener(Self::open_terminal_here))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                let dir = this.active_pane().read(cx).dir().to_path_buf();
                this.open_tab(dir, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TabLeft, w, cx| this.reorder(-1, w, cx)))
            .on_action(cx.listener(|this, _: &TabRight, w, cx| this.reorder(1, w, cx)))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(Self::toggle_tab_lock))
            .on_action(cx.listener(Self::duplicate_tab))
            .on_action(cx.listener(Self::close_other_tabs_action))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(1, window, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousTab, window, cx| this.cycle_tab(-1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FocusAddress, window, cx| this.edit_address(window, cx)),
            )
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                this.filter.update(cx, |input, cx| input.focus(window, cx));
            }))
            .on_action(
                cx.listener(|this, _: &ViewDetails, _, cx| {
                    this.set_view_mode(ViewMode::Details, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ViewGrid, _, cx| {
                this.set_view_mode(ViewMode::Grid(this.density), cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(Some(DENSITY_STEP_PX), cx)))
            .on_action(
                cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(Some(-DENSITY_STEP_PX), cx)),
            )
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom(None, cx)))
            .child(self.render_tabs(window, cx))
            .child(
                // The content well. The tab strip above it paints the window
                // sheet around the active tab, which is part of the well.
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .rounded_bl(self.frame.corners.bottom_left)
                    .rounded_br(self.frame.corners.bottom_right)
                    .bg(Glass::of(cx).content)
                    .child(self.render_toolbar(cx))
                    .child(self.render_list(cx))
                    .child(self.render_bottom_bar(cx)),
            )
            .children(self.context_menu.as_ref().map(ContextMenu::render))
    }
}

/// Width of `text` in the current font at `font_size`.
fn shaped_width(window: &Window, text: SharedString, font_size: Pixels) -> Pixels {
    let run = window.text_style().to_run(text.len());
    window
        .text_system()
        .shape_line(text, font_size, &[run], None)
        .width()
}

#[cfg(test)]
mod tests {
    use super::breadcrumb::CRUMB_INSET;
    use gpui_kit::{Pixels, px};

    /// A 225px panel is what a 960px window leaves each panel with the sidebar, a
    /// split, and the inspector open. The toolbar's buttons beside the breadcrumb
    /// give way to the folder name there and work once the panel is wide.
    #[gpui_kit::test]
    fn narrow_panel_keeps_the_folder_name_and_the_filter(cx: &mut gpui_kit::TestAppContext) {
        use crate::workspace::SIDEBAR_WIDTH;
        use crate::{Workspace, inspector::WIDTH as INSPECTOR_WIDTH};
        use gpui_kit::{Bounds, Modifiers, size};

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let current = root.path().join("quarterly-reports-archive-2026");
        std::fs::create_dir(&current).expect("create folder");
        std::fs::write(current.join("notes.txt"), "data").expect("write file");
        let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::new(current, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(SIDEBAR_WIDTH + 225.0 + INSPECTOR_WIDTH), px(640.0)));
        cx.run_until_parked();
        cx.simulate_keystrokes("down ctrl-i");
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, _| workspace.inspector().is_some()));

        let bounds = |cx: &mut gpui_kit::VisualTestContext, selector| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is not rendered"))
        };
        let breadcrumb = bounds(cx, "breadcrumb");
        let label = bounds(cx, "breadcrumb-current");
        assert!(cx.debug_bounds("breadcrumb-overflow").is_none());
        assert!(cx.debug_bounds("toggle-search").is_none());
        assert!(cx.debug_bounds("toolbar-lock").is_none());
        assert!(cx.debug_bounds("toolbar-bookmark").is_none());
        assert_eq!(label.left(), breadcrumb.left() + CRUMB_INSET);
        assert_eq!(label.right(), breadcrumb.right() - CRUMB_INSET);

        let body = bounds(cx, "file-list-body");
        let mut previous: Option<Bounds<Pixels>> = None;
        for selector in ["bottom-counts", "bottom-status", "bottom-view"] {
            let Some(item) = cx.debug_bounds(selector) else {
                continue;
            };
            assert!(item.size.width > px(0.0), "{selector} collapsed");
            if let Some(previous) = previous {
                assert!(previous.right() <= item.left(), "{selector} overlaps");
            }
            assert!(
                item.right() <= body.right(),
                "{selector} overflows the panel"
            );
            previous = Some(item);
        }

        cx.simulate_resize(size(px(1400.0), px(640.0)));
        cx.run_until_parked();
        let lock = bounds(cx, "toolbar-lock").center();
        cx.simulate_click(lock, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| workspace.read(cx).active_pane(cx).read(cx).is_locked()));
        assert!(cx.debug_bounds("bookmarks-empty").is_some());
        let bookmark = bounds(cx, "toolbar-bookmark").center();
        cx.simulate_click(bookmark, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("bookmarks-empty").is_none());
        let toggle = bounds(cx, "toggle-inspector").center();
        cx.simulate_click(toggle, Modifiers::none());
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, _| workspace.inspector().is_none()));
        let search = bounds(cx, "toggle-search").center();
        cx.simulate_click(search, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| workspace.read(cx).search_results(cx).is_some()));
    }
}
