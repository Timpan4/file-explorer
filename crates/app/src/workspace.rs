//! The window: tabs, toolbar with the address bar, places sidebar, the active pane's
//! list, and the bottom bar with the filter and status.

use crate::actions::*;
use crate::file_list::{self, ROW_HEIGHT};
use crate::goto::GoTo;
use crate::overlay::OverlayEvent;
use crate::palette::Palette;
use crate::pane::{LoadState, Pane, PaneEvent};
use file_explorer_core::RecentFolders;
use file_explorer_fs::{Place, PlaceKind, places};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AnyView, AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};

const SIDEBAR_WIDTH: f32 = 200.0;
const BAR_HEIGHT: f32 = 36.0;

struct Tab {
    pane: Entity<Pane>,
    _subscription: Subscription,
}

/// The open command palette or GoTo bar.
struct Overlay {
    view: AnyView,
    _subscription: Subscription,
}

pub struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    address: Entity<InputState>,
    filter: Entity<InputState>,
    places: Vec<Place>,
    /// Last failed action, shown in the status bar until the next navigation.
    error: Option<String>,
    /// Folders visited this session, for GoTo.
    recent: RecentFolders,
    overlay: Option<Overlay>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(start: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| InputState::new(window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::on_address_event),
            cx.subscribe_in(&filter, window, Self::on_filter_event),
        ];
        let mut workspace = Self {
            tabs: Vec::new(),
            active: 0,
            address,
            filter,
            places: places(),
            error: None,
            recent: RecentFolders::default(),
            overlay: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        workspace.open_tab(start, window, cx);
        workspace
    }

    pub fn active_pane(&self) -> &Entity<Pane> {
        &self.tabs[self.active].pane
    }

    fn open_tab(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.recent.visit(&dir);
        let pane = cx.new(|cx| Pane::new(dir, cx));
        let subscription = cx.subscribe_in(&pane, window, Self::on_pane_event);
        self.tabs.push(Tab {
            pane,
            _subscription: subscription,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        self.sync_inputs(window, cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    /// Mirrors the active pane's folder and filter into the bar inputs.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.active_pane().read(cx);
        let dir = pane.dir().display().to_string();
        let filter = pane.filter().to_string();
        self.address
            .update(cx, |input, cx| input.set_value(dir, window, cx));
        self.filter
            .update(cx, |input, cx| input.set_value(filter, window, cx));
    }

    fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.active_pane().read(cx).focus.clone();
        window.focus(&focus, cx);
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
                self.error = None;
                self.recent.visit(pane.read(cx).dir());
                if pane == self.active_pane() {
                    self.sync_inputs(window, cx);
                }
            }
            PaneEvent::Failed(message) => self.error = Some(message.clone()),
        }
        cx.notify();
    }

    fn on_address_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, InputEvent::PressEnter { .. }) {
            return;
        }
        let typed = input.read(cx).value().to_string();
        let target = expand_home(typed.trim());
        if target.is_dir() {
            self.active_pane()
                .update(cx, |pane, cx| pane.navigate(target, cx));
            self.focus_list(window, cx);
        } else {
            self.error = Some(format!("Not a folder: {}", target.display()));
            cx.notify();
        }
    }

    fn on_filter_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let filter = input.read(cx).value().to_string();
                self.active_pane()
                    .update(cx, |pane, cx| pane.set_filter(&filter, cx));
            }
            InputEvent::PressEnter { .. } => {
                // Enter in the filter jumps to the first match.
                let pane = self.active_pane().clone();
                pane.update(cx, |pane, cx| pane.move_cursor_to(0, false, cx));
                self.focus_list(window, cx);
            }
            _ => {}
        }
    }

    // Actions

    fn with_pane(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Pane, &mut Context<Pane>)) {
        self.active_pane().update(cx, f);
    }

    fn page(&self, cx: &mut Context<Self>) -> isize {
        self.active_pane().read(cx).page_rows(ROW_HEIGHT) as isize
    }

    fn new_folder(&mut self, _: &NewFolder, _window: &mut Window, cx: &mut Context<Self>) {
        let task = self
            .active_pane()
            .update(cx, |pane, cx| pane.new_folder(cx));
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                this.update(cx, |workspace, cx| {
                    workspace.error = Some(format!("New folder failed: {error}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            window.remove_window();
            return;
        }
        self.tabs.remove(self.active);
        let index = self.active.min(self.tabs.len() - 1);
        self.activate(index, window, cx);
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len() as isize;
        let index = (self.active as isize + step).rem_euclid(count) as usize;
        self.activate(index, window, cx);
    }

    // Overlays

    /// Whether the command palette or GoTo bar is open.
    pub fn overlay_open(&self) -> bool {
        self.overlay.is_some()
    }

    /// Opens the command palette with `query` typed, or closes it if it is open.
    pub fn toggle_palette(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = query.to_string();
        self.toggle_overlay(window, cx, move |window, cx| {
            Palette::new(&query, window, cx)
        });
    }

    /// Opens the GoTo bar with `query` typed, or closes it if it is open.
    pub fn toggle_goto(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active_pane().read(cx).dir().to_path_buf();
        let recent = self
            .recent
            .paths()
            .iter()
            .filter(|path| **path != current)
            .cloned()
            .collect();
        let query = query.to_string();
        self.toggle_overlay(window, cx, move |window, cx| {
            GoTo::new(recent, file_explorer_fs::home_dir(), &query, window, cx)
        });
    }

    fn toggle_overlay<V: Render + EventEmitter<OverlayEvent>>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
    ) {
        let was_open = self
            .overlay
            .take()
            .is_some_and(|overlay| overlay.view.downcast::<V>().is_ok());
        if was_open {
            self.focus_list(window, cx);
        } else {
            let view = cx.new(|cx| build(window, cx));
            let subscription = cx.subscribe_in(&view, window, Self::on_overlay_event);
            self.overlay = Some(Overlay {
                view: view.into(),
                _subscription: subscription,
            });
        }
        cx.notify();
    }

    fn on_overlay_event<V>(
        &mut self,
        _: &Entity<V>,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = None;
        match event {
            OverlayEvent::Dismiss { refocus } => {
                if *refocus {
                    self.focus_list(window, cx);
                }
            }
            OverlayEvent::Run(action) => {
                // Dispatch is deferred and starts from the focused element, so the
                // list must hold focus first for file list commands to reach it.
                self.focus_list(window, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }
            OverlayEvent::Navigate(path) => {
                let path = path.clone();
                self.with_pane(cx, |pane, cx| pane.navigate(path, cx));
                self.focus_list(window, cx);
            }
        }
        cx.notify();
    }

    // Rendering

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_none()
            .items_end()
            .h(px(BAR_HEIGHT))
            .px_2()
            .gap_1()
            .bg(theme.tab_bar)
            .border_b_1()
            .border_color(theme.border)
            .children(self.tabs.iter().enumerate().map(|(index, tab)| {
                let active = index == self.active;
                let title = tab.pane.read(cx).title();
                div()
                    .id(("tab", tab.pane.entity_id()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.0))
                    .px_3()
                    .max_w(px(220.0))
                    .rounded_t(px(6.0))
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(theme.background).text_color(theme.foreground)
                    })
                    .when(!active, |el| {
                        el.text_color(theme.muted_foreground)
                            .hover(|style| style.bg(theme.tab))
                    })
                    .child(
                        Icon::new(IconName::Folder)
                            .small()
                            .text_color(theme.warning),
                    )
                    .child(div().truncate().child(title))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.activate(index, window, cx)),
                    )
            }))
            .child(
                div()
                    .id("new-tab")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(28.0))
                    .mb(px(1.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|style| style.bg(theme.tab))
                    .child(Icon::new(IconName::Plus).small())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let dir = this.active_pane().read(cx).dir().to_path_buf();
                        this.open_tab(dir, window, cx);
                    })),
            )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane().read(cx);
        let (can_back, can_forward) = (pane.can_go_back(), pane.can_go_forward());
        let can_up = pane.dir().parent().is_some();
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT + 4.0))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(tool_button(
                "back",
                IconName::ArrowLeft,
                can_back,
                cx,
                |this, cx| this.with_pane(cx, |pane, cx| pane.go_back(cx)),
            ))
            .child(tool_button(
                "forward",
                IconName::ArrowRight,
                can_forward,
                cx,
                |this, cx| this.with_pane(cx, |pane, cx| pane.go_forward(cx)),
            ))
            .child(tool_button(
                "up",
                IconName::ArrowUp,
                can_up,
                cx,
                |this, cx| this.with_pane(cx, |pane, cx| pane.go_up(cx)),
            ))
            .child(tool_button(
                "refresh",
                IconName::RefreshCw,
                true,
                cx,
                |this, cx| this.with_pane(cx, |pane, cx| pane.refresh(cx)),
            ))
            .child(
                div()
                    .flex_1()
                    .ml_1()
                    .on_action(
                        cx.listener(|this, _: &Escape, window, cx| this.focus_list(window, cx)),
                    )
                    .child(Input::new(&self.address).small()),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let current = self.active_pane().read(cx).dir().to_path_buf();
        div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .py_2()
            .gap(px(1.0))
            .overflow_y_scroll()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .text_sm()
            .children(self.places.iter().enumerate().map(|(index, place)| {
                let active = place.path == current;
                let path = place.path.clone();
                div()
                    .id(("place", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(ROW_HEIGHT))
                    .mx_2()
                    .px_2()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_color(theme.sidebar_foreground)
                    .when(active, |el| el.bg(theme.sidebar_accent))
                    .when(!active, |el| {
                        el.hover(|style| style.bg(theme.sidebar_accent))
                    })
                    .child(
                        Icon::new(place_icon(place.kind))
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(div().truncate().child(place.label.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let path = path.clone();
                        this.with_pane(cx, |pane, cx| pane.navigate(path, cx));
                        this.focus_list(window, cx);
                    }))
            }))
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pane = self.active_pane().read(cx);
        let visible = pane.rows().len();
        let total = pane.entries().len();
        let selected = pane.selection().len();
        let mut parts: Vec<String> = Vec::new();
        parts.push(if visible == total {
            format!("{total} items")
        } else {
            format!("{visible} of {total} items")
        });
        if selected > 0 {
            parts.push(format!("{selected} selected"));
        }
        if pane.show_hidden() {
            parts.push("hidden shown".into());
        }
        match pane.load_state() {
            LoadState::Loading { .. } => parts.push("loading".into()),
            LoadState::Ready { took } => parts.push(format!("{} ms", took.as_millis())),
            LoadState::Failed(_) => {}
        }
        let status: SharedString = parts.join("  ·  ").into();

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT))
            .px_2()
            .gap_3()
            .bg(theme.status_bar)
            .border_t_1()
            .border_color(theme.status_bar_border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .w(px(SIDEBAR_WIDTH + 60.0))
                    .on_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.filter
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.with_pane(cx, |pane, cx| pane.set_filter("", cx));
                        this.focus_list(window, cx);
                    }))
                    .child(
                        Input::new(&self.filter)
                            .small()
                            .prefix(Icon::new(IconName::Search).small()),
                    ),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(theme.danger)
                        .child(error),
                )
            })
            .when(self.error.is_none(), |el| el.child(div().flex_1()))
            .child(status)
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane().clone();
        let state = pane.read(cx);
        let focus = state.focus.clone();
        let scroll = state.scroll.clone();
        let dimmed = state.is_showing_previous_folder();
        div()
            .id("file-list")
            .key_context(FILE_LIST)
            .track_focus(&focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .when(dimmed, |el| el.opacity(0.5))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(-1, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(1, false, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(-1, true, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor(1, true, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                let page = this.page(cx);
                this.with_pane(cx, |p, cx| p.move_cursor(-page, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                let page = this.page(cx);
                this.with_pane(cx, |p, cx| p.move_cursor(page, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(0, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(usize::MAX, false, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendFirst, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(0, true, cx))
            }))
            .on_action(cx.listener(|this, _: &ExtendLast, _, cx| {
                this.with_pane(cx, |p, cx| p.move_cursor_to(usize::MAX, true, cx))
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.with_pane(cx, |p, cx| p.select_all(cx))
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| {
                this.with_pane(cx, |p, cx| p.clear_selection(cx))
            }))
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| {
                this.with_pane(cx, |p, cx| p.open_cursor(cx))
            }))
            .on_action(cx.listener(|this, _: &TrashSelected, _, cx| {
                this.with_pane(cx, |p, cx| p.trash_selected(cx))
            }))
            .child(file_list::header(&pane, cx))
            .child(
                div()
                    .id("file-list-body")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(file_list::body(&pane, cx))
                    .vertical_scrollbar(&scroll),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("workspace")
            .key_context(WORKSPACE)
            .track_focus(&self.focus)
            .flex()
            .relative()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(
                cx.listener(|this, _: &GoBack, _, cx| this.with_pane(cx, |p, cx| p.go_back(cx))),
            )
            .on_action(cx.listener(|this, _: &GoForward, _, cx| {
                this.with_pane(cx, |p, cx| p.go_forward(cx))
            }))
            .on_action(cx.listener(|this, _: &GoUp, _, cx| this.with_pane(cx, |p, cx| p.go_up(cx))))
            .on_action(
                cx.listener(|this, _: &Refresh, _, cx| this.with_pane(cx, |p, cx| p.refresh(cx))),
            )
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| {
                this.with_pane(cx, |p, cx| p.toggle_hidden(cx))
            }))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                let dir = this.active_pane().read(cx).dir().to_path_buf();
                this.open_tab(dir, window, cx);
            }))
            .on_action(cx.listener(Self::close_tab))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(1, window, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousTab, window, cx| this.cycle_tab(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| {
                this.address.update(cx, |input, cx| input.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                this.filter.update(cx, |input, cx| input.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| this.focus_list(window, cx)))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.toggle_palette("", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &GoToFolder, window, cx| this.toggle_goto("", window, cx)),
            )
            .child(self.render_tabs(cx))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(self.render_list(cx)),
            )
            .child(self.render_status(cx))
            .children(self.overlay.as_ref().map(|overlay| overlay.view.clone()))
    }
}

fn tool_button(
    id: &'static str,
    icon: IconName,
    enabled: bool,
    cx: &mut Context<Workspace>,
    on_click: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(px(6.0))
        .text_color(if enabled {
            theme.foreground
        } else {
            theme.muted_foreground.opacity(0.5)
        })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|style| style.bg(theme.secondary_hover))
        })
        .child(Icon::new(icon).small())
        .when(enabled, |el| {
            el.on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        })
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

fn expand_home(typed: &str) -> PathBuf {
    match typed.strip_prefix('~') {
        Some(rest) => file_explorer_fs::home_dir().join(rest.trim_start_matches('/')),
        None => Path::new(typed).to_path_buf(),
    }
}
