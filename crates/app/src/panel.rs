//! One panel: its tab strip, toolbar (navigation and breadcrumb/address), the active
//! tab's file list, and a bottom bar with the filter and counts. The window shows one
//! panel or two side by side.

use crate::actions::*;
use crate::file_list::{self, Columns, ROW_HEIGHT};
use crate::file_ops::{ClipboardMode, FileClipboard, FileCommand};
use crate::pane::{LoadState, Pane, PaneEvent};
use context_menu::ContextMenu;
use file_explorer_core::{TransferKind, TransferRequest};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, container_query, div,
    prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BAR_HEIGHT: f32 = 36.0;
const CRUMB_CHEVRON: Pixels = px(12.0);
const CRUMB_PAD: Pixels = px(6.0);
const CRUMB_MENU: Pixels = px(24.0);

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
        let location =
            if self.editing_address {
                div()
                    .flex_1()
                    .on_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.stop_editing_address(window, cx)
                    }))
                    .child(Input::new(&self.address).small())
                    .into_any_element()
            } else {
                self.render_breadcrumb(&dir, cx).into_any_element()
            };

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT + 2.0))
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
            .child(div().w(px(1.0)).h(px(18.0)).mx_1().bg(cx.theme().border))
            .child(location)
    }

    /// Clickable path segments. Clicking empty space switches to the text address.
    fn render_breadcrumb(&self, dir: &Path, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let segments = breadcrumb_segments(dir);
        let panel = cx.entity().downgrade();
        let edit = cx.listener(|this, _, window, cx| this.edit_address(window, cx));
        div()
            .id("breadcrumb")
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(28.0))
            .items_center()
            .px_1()
            .rounded(px(6.0))
            .hover(|style| style.bg(theme.secondary))
            .text_sm()
            .child(container_query(move |size, window, cx| {
                let theme = cx.theme();
                let style = window.text_style();
                let font_size = style.font_size.to_pixels(window.rem_size());
                let widths: Vec<_> = segments
                    .iter()
                    .map(|(label, _)| {
                        window
                            .text_system()
                            .shape_line(
                                label.clone(),
                                font_size,
                                &[style.to_run(label.len())],
                                None,
                            )
                            .width()
                            + CRUMB_PAD * 2.0
                    })
                    .collect();
                let start = breadcrumb_start(&widths, size.width);
                let last = segments.len() - 1;
                let (hidden, visible) = segments.split_at(start);
                div()
                    .flex()
                    .items_center()
                    .size_full()
                    .min_w_0()
                    .when(start > 0, |el| {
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
                            .when(index > 0, |el| {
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
                                    .hover(|style| {
                                        style.bg(theme.secondary_hover).text_color(theme.foreground)
                                    })
                                    .child(label.clone())
                                    .on_click(move |_, window, cx| {
                                        panel
                                            .update(cx, |this, cx| {
                                                this.navigate(path.clone(), window, cx)
                                            })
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
            }))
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

        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT))
            .px_2()
            .gap_3()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex_basis(px(240.0))
                    .min_w_0()
                    .on_action(
                        cx.listener(|this, _: &Escape, window, cx| this.clear_filter(window, cx)),
                    )
                    .child(
                        Input::new(&self.filter)
                            .small()
                            .prefix(Icon::new(IconName::Search).small()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.danger)
                    .when_some(self.error.clone(), |el, error| el.child(error)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(IconName::Folder).xsmall())
                    .child(format!("{}/{}", counts.visible_folders, counts.folders))
                    .child(div().w_2())
                    .child(Icon::new(IconName::File).xsmall())
                    .child(format!("{}/{}", counts.visible_files, counts.files)),
            )
            .when(!status.is_empty(), |el| {
                el.child(div().flex_none().child(status.join("  ·  ")))
            })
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
    icon: IconName,
    enabled: bool,
    cx: &mut Context<Panel>,
    on_click: impl Fn(&mut Panel, &mut Context<Panel>) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id(id)
        .flex()
        .flex_none()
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

fn breadcrumb_start(widths: &[Pixels], width: Pixels) -> usize {
    let last = widths.len() - 1;
    if widths.iter().copied().sum::<Pixels>() + CRUMB_CHEVRON * last as f32 <= width {
        return 0;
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
    start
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
        assert_eq!(breadcrumb_start(&widths, px(238.0)), 0);
        assert_eq!(breadcrumb_start(&widths, px(130.0)), 2);
        assert_eq!(breadcrumb_start(&widths, px(129.0)), 3);
        assert_eq!(breadcrumb_start(&widths, px(50.0)), 3);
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
}
