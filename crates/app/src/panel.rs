//! One panel: its tab strip, toolbar (navigation and breadcrumb/address), the active
//! tab's file list, and a bottom bar with the filter and counts. The window shows one
//! panel or two side by side.

use crate::actions::*;
use crate::file_list::{self, Columns, ROW_HEIGHT};
use crate::file_ops::{ClipboardMode, FileClipboard, FileCommand};
use crate::pane::{LoadState, Pane, PaneEvent};
use context_menu::ContextMenu;
use file_explorer_core::{TransferKind, TransferRequest};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Size};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, EntityId, EventEmitter, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Rems, Render, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, container_query, div, prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BAR_HEIGHT: f32 = 36.0;
const TOOL_BUTTON: Pixels = px(28.0);
/// `gap_1` between toolbar items.
const TOOL_GAP: Pixels = px(4.0);
const CRUMB_CHEVRON: Pixels = px(12.0);
const CRUMB_PAD: Pixels = px(6.0);
/// `px_1` around the breadcrumb's hover area.
const CRUMB_INSET: Pixels = px(4.0);
const CRUMB_MENU: Pixels = px(24.0);
const FILTER_WIDTH: Pixels = px(240.0);
/// `gap_3` between bottom bar items.
const BOTTOM_GAP: Pixels = px(12.0);
/// `Icon::xsmall` (`size_3`) and the `w_2` spacer in the counts.
const COUNT_ICON: Pixels = px(12.0);
const COUNT_SPACER: Pixels = px(8.0);
/// GPUI Kit's small `Input`: `text_sm`, a `size_3p5` prefix icon, and a 4px gap.
const INPUT_FONT: Rems = Rems(0.875);
const INPUT_ICON: Pixels = px(14.0);
const INPUT_GAP: Pixels = px(4.0);

mod context_menu;
pub(crate) mod drag_drop;

pub(crate) enum PanelEvent {
    /// The panel's last tab was closed.
    Closed,
    /// One of the panel's tabs arrived at a folder.
    Visited(PathBuf),
    FileOperation(FileCommand),
    DropTransfer(TransferRequest),
}

struct Tab {
    pane: Entity<Pane>,
    _subscription: Subscription,
}

pub struct Panel {
    tabs: Vec<Tab>,
    active: usize,
    address: Entity<InputState>,
    /// The toolbar shows a clickable breadcrumb until the user asks to type a path.
    editing_address: bool,
    filter: Entity<InputState>,
    /// Last failed action, shown in the bottom bar until the next navigation.
    error: Option<String>,
    context_menu: Option<ContextMenu>,
    clipboard: Entity<FileClipboard>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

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
        let address = cx.new(|cx| InputState::new(window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::on_address_event),
            cx.subscribe_in(&filter, window, Self::on_filter_event),
            cx.observe(&clipboard, |_, _, cx| cx.notify()),
        ];
        let mut panel = Self {
            tabs: Vec::new(),
            active: 0,
            address,
            editing_address: false,
            filter,
            error: None,
            context_menu: None,
            clipboard,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        panel.open_tab(start, window, cx);
        panel
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn active_pane(&self) -> &Entity<Pane> {
        &self.tabs[self.active].pane
    }

    pub(crate) fn panes(&self) -> impl Iterator<Item = &Entity<Pane>> {
        self.tabs.iter().map(|tab| &tab.pane)
    }

    fn file_operation(&self, cx: &mut Context<Self>, command: impl FnOnce(&Pane) -> FileCommand) {
        let command = command(self.active_pane().read(cx));
        self.emit_file_command(command, cx);
    }

    fn emit_file_command(&self, command: FileCommand, cx: &mut Context<Self>) {
        cx.emit(PanelEvent::FileOperation(command));
    }

    pub fn open_tab(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let pane = cx.new(|cx| Pane::new(dir, cx));
        let subscription = cx.subscribe_in(&pane, window, Self::on_pane_event);
        self.tabs.push(Tab {
            pane,
            _subscription: subscription,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.active = index;
        self.editing_address = false;
        self.sync_filter(window, cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    pub fn navigate(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.active_pane()
            .update(cx, |pane, cx| pane.navigate(dir, cx));
        self.focus_list(window, cx);
    }

    pub fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.active_pane().read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    fn sync_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.active_pane().read(cx).filter().to_string();
        self.filter
            .update(cx, |input, cx| input.set_value(filter, window, cx));
    }

    pub fn set_filter(&self, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.with_pane(cx, |pane, cx| pane.set_filter(filter, cx));
        self.sync_filter(window, cx);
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
                self.error = None;
                cx.emit(PanelEvent::Visited(pane.read(cx).dir().to_path_buf()));
                if pane == self.active_pane() {
                    self.editing_address = false;
                    self.sync_filter(window, cx);
                }
            }
            PaneEvent::Failed(message) => self.error = Some(message.clone()),
        }
        cx.notify();
    }

    fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.active_pane().read(cx).dir().display().to_string();
        self.editing_address = true;
        self.address.update(cx, |input, cx| {
            input.set_value(dir, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn stop_editing_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_address = false;
        self.focus_list(window, cx);
        cx.notify();
    }

    fn on_address_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => {
                let typed = input.read(cx).value().to_string();
                let target = expand_home(typed.trim());
                if target.is_dir() {
                    self.editing_address = false;
                    self.navigate(target, window, cx);
                } else {
                    self.error = Some(format!("Not a folder: {}", target.display()));
                }
                cx.notify();
            }
            InputEvent::Blur => {
                self.editing_address = false;
                cx.notify();
            }
            _ => {}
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
                self.with_pane(cx, |pane, cx| pane.set_filter(&filter, cx));
            }
            InputEvent::PressEnter { .. } => {
                self.with_pane(cx, |pane, cx| pane.move_cursor_to(0, false, cx));
                self.focus_list(window, cx);
            }
            _ => {}
        }
    }

    /// Typing a printable character in the list starts filtering, as in File Pilot:
    /// the character goes to the filter and focus follows it.
    fn type_to_filter(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the list itself; an editor inside it (inline rename) keeps its keys.
        if !self.active_pane().read(cx).focus.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let Some(typed) = keystroke.key_char.as_deref() else {
            return;
        };
        if typed.trim().is_empty() || typed.chars().any(char::is_control) {
            return;
        }
        let filter = format!("{}{typed}", self.filter.read(cx).value());
        self.set_filter(&filter, window, cx);
        self.filter.update(cx, |input, cx| input.focus(window, cx));
        cx.stop_propagation();
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_filter("", window, cx);
        self.focus_list(window, cx);
    }

    fn new_folder(&mut self, _: &NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        let task = self
            .active_pane()
            .update(cx, |pane, cx| pane.new_folder(window, cx));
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

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_by_id(self.active_pane().entity_id(), window, cx);
    }

    fn tab_index(&self, id: EntityId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.pane.entity_id() == id)
    }

    fn close_tab_by_id(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(id) else {
            return;
        };
        if self.tabs.len() == 1 {
            cx.emit(PanelEvent::Closed);
            return;
        }
        self.tabs.remove(index);
        if index == self.active {
            self.activate(index.min(self.tabs.len() - 1), window, cx);
        } else {
            self.active -= usize::from(index < self.active);
            cx.notify();
        }
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len() as isize;
        let index = (self.active as isize + step).rem_euclid(count) as usize;
        self.activate(index, window, cx);
    }

    fn page(&self, cx: &mut Context<Self>) -> isize {
        self.active_pane().read(cx).page_rows(ROW_HEIGHT) as isize
    }

    // Rendering

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("tabs")
            .flex()
            .flex_none()
            .items_end()
            .h(px(BAR_HEIGHT))
            .px_2()
            .gap_1()
            .overflow_x_scroll()
            .bg(theme.tab_bar)
            .children(self.tabs.iter().enumerate().map(|(index, tab)| {
                let id = tab.pane.entity_id();
                let active = index == self.active;
                let title = tab.pane.read(cx).title();
                let close = Button::new(("close-tab", id))
                    .debug_selector(|| format!("tab-close-{index}"))
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .icon(IconName::Close)
                    .accessibility_label(format!("Close {title} tab"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_tab_by_id(id, window, cx);
                    }));
                div()
                    .id(("tab", id))
                    .flex()
                    .flex_none()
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
                    .child(close)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(index) = this.tab_index(id) {
                            this.activate(index, window, cx);
                        }
                    }))
            }))
            .child(
                div()
                    .id("new-tab")
                    .flex()
                    .flex_none()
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
        let dir = pane.dir().to_path_buf();
        let can_up = dir.parent().is_some();
        let segments = breadcrumb_segments(&dir);
        let address =
            self.editing_address.then(|| {
                div()
                    .flex_1()
                    .min_w_0()
                    .on_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.stop_editing_address(window, cx)
                    }))
                    .child(Input::new(&self.address).small())
                    .into_any_element()
            });
        let edit = cx.listener(|this, _, window, cx| this.edit_address(window, cx));
        let panel = cx.entity().downgrade();
        let toggles = div()
            .flex()
            .flex_none()
            .gap_1()
            .child(
                tool_button(
                    "toggle-search",
                    IconName::Search,
                    true,
                    cx,
                    |this, window, cx| {
                        this.focus_list(window, cx);
                        window.dispatch_action(Box::new(OpenSearch), cx);
                    },
                )
                .tooltip(|window, cx| {
                    Tooltip::new("Search in folder")
                        .action(&OpenSearch, Some(WORKSPACE))
                        .build(window, cx)
                }),
            )
            .child(
                tool_button(
                    "toggle-inspector",
                    AssetIcon::PanelRight,
                    true,
                    cx,
                    |this, window, cx| {
                        this.focus_list(window, cx);
                        window.dispatch_action(Box::new(ToggleInspector), cx);
                    },
                )
                .tooltip(|window, cx| {
                    Tooltip::new("Toggle inspector")
                        .action(&ToggleInspector, Some(WORKSPACE))
                        .build(window, cx)
                }),
            )
            .into_any_element();

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT + 2.0))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(tool_button(
                "back",
                IconName::ArrowLeft,
                can_back,
                cx,
                |this, _, cx| this.with_pane(cx, |pane, cx| pane.go_back(cx)),
            ))
            .child(tool_button(
                "forward",
                IconName::ArrowRight,
                can_forward,
                cx,
                |this, _, cx| this.with_pane(cx, |pane, cx| pane.go_forward(cx)),
            ))
            .child(tool_button(
                "up",
                IconName::ArrowUp,
                can_up,
                cx,
                |this, _, cx| this.with_pane(cx, |pane, cx| pane.go_up(cx)),
            ))
            .child(tool_button(
                "refresh",
                IconName::RefreshCw,
                true,
                cx,
                |this, _, cx| this.with_pane(cx, |pane, cx| pane.refresh(cx)),
            ))
            .child(div().w(px(1.0)).h(px(18.0)).mx_1().bg(cx.theme().border))
            .child(div().flex_1().min_w_0().h_full().child(container_query(
                move |size, window, cx| {
                    let widths = crumb_widths(&segments, window);
                    let full = size.width - CRUMB_INSET * 2.0;
                    let toggles_width = (TOOL_BUTTON + TOOL_GAP) * 2.0;
                    // The toggles show only when the breadcrumb keeps every segment, at
                    // full width, that it would show without them.
                    let narrowed = full - toggles_width;
                    let show_toggles = breadcrumb_start(&widths, narrowed)
                        == breadcrumb_start(&widths, full)
                        && breadcrumb_fits(&widths, narrowed);
                    let location = match address {
                        Some(address) => address,
                        None => {
                            let width = full - if show_toggles { toggles_width } else { px(0.0) };
                            render_breadcrumb(segments, &widths, width, panel, edit, cx)
                                .into_any_element()
                        }
                    };
                    div()
                        .flex()
                        .items_center()
                        .size_full()
                        .gap_1()
                        .child(location)
                        .when(show_toggles, |row| row.child(toggles))
                },
            )))
    }

    fn render_bottom_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pane = self.active_pane().read(cx);
        let counts = pane.counts();
        let mut status = Vec::new();
        if counts.selected > 0 {
            status.push(format!("{} selected", counts.selected));
        }
        if pane.show_hidden() {
            status.push("hidden shown".into());
        }
        match pane.load_state() {
            LoadState::Loading { .. } => status.push("loading".into()),
            LoadState::Ready { took } => status.push(format!("{} ms", took.as_millis())),
            LoadState::Failed(_) => {}
        }

        let status: SharedString = status.join("  ·  ").into();
        let folders: SharedString = format!("{}/{}", counts.visible_folders, counts.folders).into();
        let files: SharedString = format!("{}/{}", counts.visible_files, counts.files).into();
        let filter = div()
            .debug_selector(|| "filter-input".into())
            .flex_basis(FILTER_WIDTH)
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.clear_filter(window, cx)))
            .child(
                Input::new(&self.filter)
                    .small()
                    .prefix(Icon::new(IconName::Search).small()),
            );
        let error = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(theme.danger)
            .when_some(self.error.clone(), |el, error| el.child(error));

        div()
            .flex_none()
            .h(px(BAR_HEIGHT))
            .px_2()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(container_query(move |size, window, _| {
                // The filter keeps room for its placeholder. The counts, then the
                // status, give way first.
                let font_size = window.text_style().font_size.to_pixels(window.rem_size());
                let input_font = INPUT_FONT.to_pixels(window.rem_size());
                let filter_floor = shaped_width(window, "Filter".into(), input_font)
                    + INPUT_ICON
                    + INPUT_GAP
                    + (Size::Small.input_px() + px(1.0)) * 2.0;
                let counts_width = shaped_width(window, folders.clone(), font_size)
                    + shaped_width(window, files.clone(), font_size)
                    + COUNT_ICON * 2.0
                    + COUNT_SPACER
                    + TOOL_GAP * 4.0;
                let status_width = shaped_width(window, status.clone(), font_size);
                // The error slot sits between the filter and the counts, so it adds a gap.
                let show_counts = size.width >= filter_floor + BOTTOM_GAP * 2.0 + counts_width;
                let show_status = show_counts
                    && !status.is_empty()
                    && size.width >= filter_floor + BOTTOM_GAP * 3.0 + counts_width + status_width;
                div()
                    .flex()
                    .items_center()
                    .size_full()
                    .gap(BOTTOM_GAP)
                    .child(filter.min_w(filter_floor))
                    .child(error)
                    .when(show_counts, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "bottom-counts".into())
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(TOOL_GAP)
                                .child(Icon::new(IconName::Folder).xsmall())
                                .child(folders)
                                .child(div().w(COUNT_SPACER))
                                .child(Icon::new(IconName::File).xsmall())
                                .child(files),
                        )
                    })
                    .when(show_status, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "bottom-status".into())
                                .flex_none()
                                .child(status),
                        )
                    })
            }))
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane().clone();
        let state = pane.read(cx);
        let focus = state.focus.clone();
        let scroll = state.scroll.clone();
        let dimmed = state.is_showing_previous_folder();
        let pane_id = pane.entity_id();
        let panel = cx.weak_entity();
        let clipboard = self.clipboard.clone();
        div()
            .id("file-list")
            .key_context(FILE_LIST)
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::type_to_filter))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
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
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                this.with_pane(cx, |p, cx| p.start_rename(window, cx))
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                context_menu::copy_paths(&this.active_pane().read(cx).selected_paths(), cx);
            }))
            .on_action(cx.listener(|this, _: &TrashSelected, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Transfer(TransferKind::Trash, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Capture(ClipboardMode::Copy, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(|this, _: &CutSelection, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Capture(ClipboardMode::Cut, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(|this, _: &PasteSelection, _, cx| {
                this.file_operation(cx, |pane| FileCommand::Paste(pane.dir().to_path_buf()));
            }))
            .on_action(cx.listener(|this, _: &DuplicateSelection, _, cx| {
                this.file_operation(cx, |pane| {
                    FileCommand::Transfer(TransferKind::Duplicate, pane.selected_paths())
                });
            }))
            .on_action(cx.listener(Self::open_keyboard_context_menu))
            .child(container_query(move |size, _window, cx| {
                let columns = Columns::fit(size.width);
                let row_panel = panel.clone();
                let folder_panel = panel.clone();
                let open_row_menu =
                    move |position,
                          event: &gpui_kit::MouseDownEvent,
                          window: &mut Window,
                          cx: &mut gpui_kit::App| {
                        row_panel
                            .update(cx, |this, cx| {
                                this.open_context_menu(
                                    pane_id,
                                    Some(position),
                                    event.position,
                                    window,
                                    cx,
                                )
                            })
                            .ok();
                    };
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(file_list::header(&pane, columns, cx))
                    .child(
                        div()
                            .id("file-list-body")
                            .debug_selector(|| "file-list-body".into())
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                cx.stop_propagation();
                                folder_panel
                                    .update(cx, |this, cx| {
                                        this.open_context_menu(
                                            pane_id,
                                            None,
                                            event.position,
                                            window,
                                            cx,
                                        )
                                    })
                                    .ok();
                            })
                            .child(file_list::body(
                                &pane,
                                columns,
                                file_list::Interactions {
                                    open_context_menu: open_row_menu,
                                    panel: panel.clone(),
                                    clipboard: clipboard.clone(),
                                },
                                cx,
                            ))
                            .vertical_scrollbar(&scroll),
                    )
            }))
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("panel")
            .key_context(PANEL)
            .track_focus(&self.focus)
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
                cx.listener(|this, _: &Refresh, _, cx| this.with_pane(cx, |p, cx| p.refresh(cx))),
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
            .on_action(cx.listener(Self::close_tab))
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
            .child(self.render_tabs(cx))
            .child(self.render_toolbar(cx))
            .child(self.render_list(cx))
            .child(self.render_bottom_bar(cx))
            .children(self.context_menu.as_ref().map(|menu| menu.render(window)))
    }
}

fn tool_button(
    id: &'static str,
    icon: impl Into<Icon>,
    enabled: bool,
    cx: &mut Context<Panel>,
    on_click: impl Fn(&mut Panel, &mut Window, &mut Context<Panel>) + 'static,
) -> Stateful<Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(TOOL_BUTTON)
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
            el.on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
}

/// Width of `text` in the current font at `font_size`.
fn shaped_width(window: &Window, text: SharedString, font_size: Pixels) -> Pixels {
    let run = window.text_style().to_run(text.len());
    window
        .text_system()
        .shape_line(text, font_size, &[run], None)
        .width()
}

/// Shaped width of each breadcrumb label, including its padding.
fn crumb_widths(segments: &[(SharedString, PathBuf)], window: &Window) -> Vec<Pixels> {
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    segments
        .iter()
        .map(|(label, _)| shaped_width(window, label.clone(), font_size) + CRUMB_PAD * 2.0)
        .collect()
}

/// Clickable path segments laid out in `width`. Clicking empty space switches to the
/// text address.
fn render_breadcrumb(
    segments: Vec<(SharedString, PathBuf)>,
    widths: &[Pixels],
    width: Pixels,
    panel: WeakEntity<Panel>,
    edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let (start, menu) = breadcrumb_start(widths, width);
    let last = segments.len() - 1;
    let (hidden, visible) = segments.split_at(start);
    div()
        .id("breadcrumb")
        .debug_selector(|| "breadcrumb".into())
        .flex()
        .flex_1()
        .min_w_0()
        .h(px(28.0))
        .items_center()
        .px(CRUMB_INSET)
        .rounded(px(6.0))
        .hover(|style| style.bg(theme.secondary))
        .when(menu, |el| {
            let hidden = hidden.to_vec();
            let panel = panel.clone();
            el.child(
                Button::new("breadcrumb-overflow")
                    .debug_selector(|| "breadcrumb-overflow".into())
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .w(CRUMB_MENU)
                    .px_0()
                    .label("…")
                    .accessibility_label("Show parent folders")
                    .tooltip("Show parent folders")
                    .dropdown_menu(move |menu, _, _| {
                        hidden.iter().fold(menu, |menu, (label, path)| {
                            let panel = panel.clone();
                            let path = path.clone();
                            menu.item(PopupMenuItem::new(label.clone()).on_click(
                                move |_, window, cx| {
                                    panel
                                        .update(cx, |this, cx| {
                                            this.navigate(path.clone(), window, cx)
                                        })
                                        .ok();
                                },
                            ))
                        })
                    }),
            )
        })
        .children(visible.iter().enumerate().map(|(offset, (label, path))| {
            let index = start + offset;
            let current = index == last;
            let panel = panel.clone();
            let path = path.clone();
            div()
                .flex()
                .min_w_0()
                .items_center()
                .when(!current, |el| el.flex_none())
                .when(index > start || menu, |el| {
                    el.child(
                        div().flex_none().w(CRUMB_CHEVRON).child(
                            Icon::new(IconName::ChevronRight)
                                .xsmall()
                                .text_color(theme.muted_foreground),
                        ),
                    )
                })
                .child(
                    div()
                        .id(Arc::<Path>::from(path.as_path()))
                        .when(current, |el| {
                            el.debug_selector(|| "breadcrumb-current".into())
                        })
                        .min_w_0()
                        .px(CRUMB_PAD)
                        .py_0p5()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .truncate()
                        .text_color(if current {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .hover(|style| style.bg(theme.secondary_hover).text_color(theme.foreground))
                        .child(label.clone())
                        .on_click(move |_, window, cx| {
                            panel
                                .update(cx, |this, cx| this.navigate(path.clone(), window, cx))
                                .ok();
                        }),
                )
        }))
        .child(
            div()
                .id("edit-location")
                .flex_1()
                .h_full()
                .cursor_text()
                .on_click(edit),
        )
}

/// `(label, path)` for each ancestor of `dir`, root first. The home folder collapses
/// to one "~" segment.
fn breadcrumb_segments(dir: &Path) -> Vec<(SharedString, PathBuf)> {
    let home = file_explorer_fs::home_dir();
    let (mut segments, rest) = match dir.strip_prefix(&home) {
        Ok(rest) => (vec![("~".into(), home.clone())], rest.to_path_buf()),
        Err(_) => (
            vec![("/".into(), PathBuf::from("/"))],
            dir.strip_prefix("/").unwrap_or(dir).to_path_buf(),
        ),
    };
    let mut path = segments[0].1.clone();
    for component in rest.components() {
        path.push(component);
        segments.push((
            component
                .as_os_str()
                .to_string_lossy()
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .into(),
            path.clone(),
        ));
    }
    segments
}

/// Whether the segments `breadcrumb_start` picks for `width` show without truncation.
fn breadcrumb_fits(widths: &[Pixels], width: Pixels) -> bool {
    let (start, menu) = breadcrumb_start(widths, width);
    let shown = &widths[start..];
    let chevrons = shown.len() - 1 + usize::from(menu);
    let total = shown.iter().copied().sum::<Pixels>()
        + CRUMB_CHEVRON * chevrons as f32
        + if menu { CRUMB_MENU } else { px(0.0) };
    total <= width
}

/// The first visible segment, and whether a menu lists the hidden ones. The current
/// folder always shows. The menu is left out when it would truncate the current
/// folder's label; Up and the typed address still reach the ancestors.
fn breadcrumb_start(widths: &[Pixels], width: Pixels) -> (usize, bool) {
    let last = widths.len() - 1;
    if widths.iter().copied().sum::<Pixels>() + CRUMB_CHEVRON * last as f32 <= width {
        return (0, false);
    }
    if CRUMB_MENU + CRUMB_CHEVRON + widths[last] > width {
        return (last, false);
    }

    let mut total = CRUMB_MENU;
    let mut start = last;
    for (index, &label_width) in widths.iter().enumerate().rev() {
        total += CRUMB_CHEVRON + label_width;
        if total > width {
            break;
        }
        start = index;
    }
    (start, true)
}

fn expand_home(typed: &str) -> PathBuf {
    match typed.strip_prefix('~') {
        Some(rest) => file_explorer_fs::home_dir().join(rest.trim_start_matches('/')),
        None => Path::new(typed).to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breadcrumb_collapses_home_and_keeps_root() {
        let home = file_explorer_fs::home_dir();
        let labels = |dir: &Path| {
            breadcrumb_segments(dir)
                .into_iter()
                .map(|(label, _)| label.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&home.join("dev/app")), ["~", "dev", "app"]);
        assert_eq!(labels(Path::new("/usr/share")), ["/", "usr", "share"]);
        assert_eq!(labels(Path::new("/")), ["/"]);
        let last = breadcrumb_segments(&home.join("dev")).pop().unwrap();
        assert_eq!(last.1, home.join("dev"));
    }

    #[test]
    fn breadcrumb_elides_only_ancestors_that_do_not_fit() {
        let widths = [px(20.0), px(100.0), px(32.0), px(50.0)];
        assert_eq!(breadcrumb_start(&widths, px(238.0)), (0, false));
        assert_eq!(breadcrumb_start(&widths, px(130.0)), (2, true));
        assert_eq!(breadcrumb_start(&widths, px(129.0)), (3, true));
        assert_eq!(breadcrumb_start(&widths, px(86.0)), (3, true));
        // Too narrow for the menu and the whole current label: the label wins.
        assert_eq!(breadcrumb_start(&widths, px(85.0)), (3, false));
        assert_eq!(breadcrumb_start(&widths, px(50.0)), (3, false));
        assert!(breadcrumb_fits(&widths, px(238.0)));
        assert!(breadcrumb_fits(&widths, px(86.0)));
        assert!(breadcrumb_fits(&widths, px(50.0)));
        assert!(!breadcrumb_fits(&widths, px(49.0)));
    }

    #[gpui_kit::test]
    fn breadcrumb_overflow_opens_a_hidden_ancestor(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{Modifiers, size};

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let ancestor = root.path().join("long-parent-folder-to-elide");
        let current = ancestor.join("another-long-parent-folder").join("current");
        std::fs::create_dir_all(&current).expect("create folder chain");
        let (panel, cx) = cx.add_window_view(|window, cx| Panel::new(current, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(330.0), px(480.0)));
        cx.run_until_parked();

        let ellipsis = cx
            .debug_bounds("breadcrumb-overflow")
            .expect("overflow button");
        cx.simulate_click(ellipsis.center(), Modifiers::none());
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();

        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.active_pane().read(cx).dir(), Path::new("/"));
        });
    }

    #[gpui_kit::test]
    fn typed_address_navigates(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::size;

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let target = root.path().join("target folder");
        std::fs::create_dir(&target).expect("create folder");
        let (workspace, cx) = cx.add_window_view(|window, cx| {
            crate::Workspace::new(root.path().to_path_buf(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(960.0), px(640.0)));
        cx.run_until_parked();

        cx.simulate_keystrokes("ctrl-l ctrl-a");
        cx.simulate_input(&target.display().to_string());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            assert_eq!(workspace.active_pane(cx).read(cx).dir(), target);
        });
        assert!(cx.debug_bounds("breadcrumb").is_some());
    }

    /// A 225px panel is what a 960px window leaves each panel with the sidebar, a
    /// split, and the inspector open.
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
        assert_eq!(label.left(), breadcrumb.left() + CRUMB_INSET);
        assert_eq!(label.right(), breadcrumb.right() - CRUMB_INSET);

        let body = bounds(cx, "file-list-body");
        let mut previous: Option<Bounds<Pixels>> = None;
        for selector in ["filter-input", "bottom-counts", "bottom-status"] {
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
