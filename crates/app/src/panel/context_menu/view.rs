mod rows;

use super::items::{Item, MenuAction};
use crate::actions::{CONTEXT_MENU, ToggleMenuPin};
use crate::glass::Glass;
use crate::motion::{self, Enter, Speed};
use crate::overlay;
use file_explorer_core::menu::{self, Group, PinnedActions, Row, Rows};
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::input::{
    Enter as InputEnter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveLeft,
    MoveRight, MoveUp, OutdentInline,
};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    Anchor, App, AppContext as _, Bounds, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point, Render,
    Role, ScrollHandle, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    anchored, div, px,
};

const WIDTH: f32 = 252.0;
const MARGIN: f32 = 8.0;
const SEARCH_HEIGHT: f32 = 33.0;
const ROW_HEIGHT: f32 = 25.0;

pub(super) enum MenuEvent {
    Close { refocus: bool },
    Run(MenuAction),
}

pub(super) struct SearchMenu {
    position: Point<Pixels>,
    label: &'static str,
    input: Entity<InputState>,
    focus: FocusHandle,
    list_focus: FocusHandle,
    pins: Entity<PinnedActions>,
    query: gpui_kit::SharedString,
    items: Vec<Item>,
    rows: Rows,
    active: Option<usize>,
    /// The flyout can be open with nothing in it highlighted, for example while
    /// the pointer rests on its trigger.
    submenu_open: bool,
    /// A keyboard move has requested a scroll that GPUI applies during prepaint.
    pending_scroll: bool,
    submenu_requested: Option<usize>,
    submenu_active: Option<usize>,
    /// The window size of the last render, to recheck the flyout after a resize.
    rendered_size: Option<Size<Pixels>>,
    scroll: ScrollHandle,
    submenu_scroll: ScrollHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<MenuEvent> for SearchMenu {}

impl Focusable for SearchMenu {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl SearchMenu {
    pub fn new(
        position: Point<Pixels>,
        label: &'static str,
        list_focus: FocusHandle,
        pins: Entity<PinnedActions>,
        items: Vec<Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search actions…"));
        let focus = cx.focus_handle();
        let focus_check = focus.clone();
        let subscriptions = [
            cx.subscribe_in(&input, window, |menu, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    menu.query = input.read(cx).value();
                    menu.reproject(false, cx);
                }
            }),
            cx.observe(&pins, |menu, _, cx| menu.reproject(true, cx)),
            cx.on_focus_out(&focus, window, move |_, _, window, cx| {
                if !focus_check.contains_focused(window, cx) {
                    cx.emit(MenuEvent::Close { refocus: false });
                }
            }),
        ];
        let mut menu = Self {
            position,
            label,
            input,
            focus,
            list_focus,
            pins,
            query: "".into(),
            items,
            rows: Rows::default(),
            active: None,
            submenu_open: false,
            pending_scroll: false,
            submenu_requested: None,
            submenu_active: None,
            rendered_size: None,
            scroll: ScrollHandle::new(),
            submenu_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        menu.reproject(false, cx);
        menu
    }

    pub fn replace_items(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        self.active = self.active.and_then(|index| {
            let id = self.items[index].id();
            items.iter().position(|item| item.id() == id)
        });
        self.items = items;
        self.reproject(true, cx);
    }

    fn reproject(&mut self, keep_highlight: bool, cx: &mut Context<Self>) {
        let specs: Vec<_> = self.items.iter().map(Item::spec).collect();
        self.rows = menu::project(&specs, &self.query, self.pins.read(cx));
        if !keep_highlight
            || !self
                .active
                .is_some_and(|index| self.rows.main.contains(&Row::Item(index)))
        {
            self.active = self.rows.main.iter().find_map(|row| row.selectable(&specs));
        }
        if !keep_highlight {
            self.close_submenu();
        }
        if let Some(position) = self.active_position(&self.rows.main, self.active) {
            self.scroll.scroll_to_item(position);
        }
        cx.notify();
    }

    fn active_position(&self, rows: &[Row], active: Option<usize>) -> Option<usize> {
        let active = active?;
        rows.iter().position(|row| *row == Row::Item(active))
    }

    /// The open submenu's highlight, closing the submenu first if its trigger has
    /// left the visible list, for example after the window shrank without a scroll.
    fn live_submenu(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        if self.submenu_open && !self.pending_scroll && self.visible_active_bounds().is_none() {
            self.close_submenu();
            cx.notify();
        }
        self.submenu_active
    }

    pub(super) fn close_submenu(&mut self) {
        self.submenu_open = false;
        self.submenu_requested = None;
        self.submenu_active = None;
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.submenu_requested.is_some() {
            return;
        }
        self.live_submenu(cx);
        let specs: Vec<_> = self.items.iter().map(Item::spec).collect();
        let in_submenu = self.submenu_active.is_some();
        let (rows, active, scroll) = if in_submenu {
            (
                &self.rows.submenu,
                &mut self.submenu_active,
                &self.submenu_scroll,
            )
        } else {
            (&self.rows.main, &mut self.active, &self.scroll)
        };
        let selectable: Vec<_> = rows
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(position, row)| Some((position, row.selectable(&specs)?)))
            .collect();
        let Some(current) = selectable
            .iter()
            .position(|(_, index)| Some(*index) == *active)
        else {
            return;
        };
        let next = if down {
            (current + 1) % selectable.len()
        } else {
            current.checked_sub(1).unwrap_or(selectable.len() - 1)
        };
        let (position, index) = selectable[next];
        *active = Some(index);
        scroll.scroll_to_item(position);
        // The flyout belongs to the trigger the highlight just left.
        if !in_submenu {
            self.pending_scroll = self.visible_active_bounds().is_none();
            self.close_submenu();
        }
        cx.notify();
    }

    /// Opens the flyout of the highlighted trigger and highlights its first item.
    fn open_submenu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.submenu_active.is_some()
            || self.submenu_requested.is_some()
            || !self.can_open_submenu()
        {
            return false;
        }
        let Some(first) = self.rows.submenu.iter().find_map(|row| match *row {
            Row::Item(index) if self.items[index].spec().enabled => Some(index),
            _ => None,
        }) else {
            return false;
        };
        self.submenu_open = true;
        self.submenu_requested = Some(first);
        self.submenu_scroll.scroll_to_item(0);
        cx.notify();
        true
    }

    fn can_open_submenu(&self) -> bool {
        self.active.is_some_and(|index| {
            matches!(self.items[index].group, Group::SubmenuTrigger(_))
                && (self.pending_scroll || self.visible_active_bounds().is_some())
        })
    }

    fn hover(&mut self, index: usize, in_submenu: bool, cx: &mut Context<Self>) {
        self.submenu_requested = None;
        if in_submenu {
            if self.submenu_active != Some(index) {
                self.submenu_active = Some(index);
                cx.notify();
            }
            return;
        }
        self.pending_scroll = false;
        if self.active != Some(index) {
            self.active = Some(index);
            self.close_submenu();
            cx.notify();
        }
        // Hovering shows the flyout but keeps the highlight, and so the pin
        // shortcut, on the trigger under the pointer. Returning from the flyout
        // moves the highlight back to the trigger and leaves the flyout open.
        if self.submenu_active.take().is_some() {
            cx.notify();
        }
        if !self.submenu_open && self.can_open_submenu() {
            self.submenu_open = true;
            self.submenu_scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    fn run(&mut self, index: usize, cx: &mut Context<Self>) {
        let item = &self.items[index];
        if !item.spec().enabled {
            return;
        }
        if let Some(action) = &item.action {
            cx.emit(MenuEvent::Run(action.clone()));
        } else {
            self.active = Some(index);
            self.open_submenu(cx);
        }
    }

    fn toggle_pin(&mut self, index: usize, cx: &mut Context<Self>) {
        // Moving the trigger to the pinned group also moves the flyout's anchor.
        if matches!(self.items[index].group, Group::SubmenuTrigger(_)) {
            self.close_submenu();
        }
        let item = &self.items[index];
        self.pins.update(cx, |pins, cx| {
            pins.toggle(item.id());
            cx.notify();
        });
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            cx.emit(MenuEvent::Close { refocus: true });
        } else {
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.query = "".into();
            self.reproject(false, cx);
        }
    }

    fn panel(&self, window: &Window, cx: &App) -> Div {
        overlay::panel(cx)
            .w(px(WIDTH).min((window.viewport_size().width - px(MARGIN * 2.0)).max(px(0.0))))
            .rounded(px(7.0))
            .occlude()
    }

    fn visible_active_bounds(&self) -> Option<Bounds<Pixels>> {
        let i = self.active_position(&self.rows.main, self.active)?;
        let mut bounds = self.scroll.bounds_for_item(i)?;
        // GPUI clamps the new offset in prepaint, after the scroll event.
        bounds.origin.y += self
            .scroll
            .offset()
            .y
            .clamp(-self.scroll.max_offset().y, px(0.0));
        let viewport = self.scroll.bounds();
        (bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()).then_some(bounds)
    }
}

impl Render for SearchMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        // A resize lays the list out during this frame, after the anchor below
        // is read. One more frame checks the trigger against that layout.
        if self.submenu_open && self.rendered_size.is_some_and(|rendered| rendered != size) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        self.rendered_size = Some(size);
        let anchor = self
            .submenu_open
            .then(|| self.visible_active_bounds())
            .flatten();
        // A flyout whose trigger left the list stays closed, even when a later
        // resize brings the trigger back.
        let scrolling = std::mem::take(&mut self.pending_scroll);
        if self.submenu_open && anchor.is_none() {
            if scrolling {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            } else {
                self.close_submenu();
            }
        }
        let submenu = anchor.map(|target| {
            // Enter cannot activate a keyboard request until the flyout has
            // an actual visible trigger and is included in this frame.
            if let Some(first) = self.submenu_requested {
                cx.defer_in(window, move |menu, _, cx| {
                    if menu.submenu_requested == Some(first)
                        && menu.visible_active_bounds().is_some()
                    {
                        menu.submenu_requested = None;
                        menu.submenu_active = Some(first);
                        cx.notify();
                    }
                });
            }
            anchored()
                .attach(target, Anchor::TopRight)
                .snap_to_window_with_margin(px(MARGIN))
                .child(
                    self.panel(window, cx)
                        .debug_selector(|| "context-menu-submenu".into())
                        .child(self.render_rows(true, window, cx)),
                )
        });
        let panel = self
            .panel(window, cx)
            .debug_selector(|| "context-menu".into())
            .id("context-menu-panel")
            .role(Role::Group)
            .aria_label(self.label)
            .key_context(CONTEXT_MENU)
            .track_focus(&self.focus)
            .capture_action(cx.listener(|menu, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                menu.step(false, cx);
            }))
            .capture_action(cx.listener(|menu, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                menu.step(true, cx);
            }))
            .capture_action(cx.listener(|menu, _: &MoveRight, _, cx| {
                if menu.open_submenu(cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|menu, _: &MoveLeft, _, cx| {
                if menu.submenu_open {
                    menu.close_submenu();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .capture_action(cx.listener(|menu, _: &InputEnter, _, cx| {
                cx.stop_propagation();
                if menu.submenu_requested.is_some() {
                    return;
                }
                if let Some(index) = menu.live_submenu(cx).or(menu.active) {
                    menu.run(index, cx);
                }
            }))
            .capture_action(cx.listener(|menu, _: &ToggleMenuPin, _, cx| {
                cx.stop_propagation();
                if let Some(index) = menu.live_submenu(cx).or(menu.active) {
                    menu.toggle_pin(index, cx);
                }
            }))
            .capture_action(cx.listener(|menu, _: &Escape, window, cx| {
                cx.stop_propagation();
                menu.escape(window, cx);
            }))
            .capture_action(cx.listener(|menu, _: &Cancel, window, cx| {
                cx.stop_propagation();
                menu.escape(window, cx);
            }))
            .capture_action(|_: &IndentInline, _, cx| cx.stop_propagation())
            .capture_action(|_: &OutdentInline, _, cx| cx.stop_propagation())
            .child(
                div()
                    .debug_selector(|| "context-menu-search".into())
                    .h(px(SEARCH_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_2()
                    .border_b_1()
                    .border_color(Glass::of(cx).hairline)
                    .child(
                        Input::new(&self.input)
                            .prefix(
                                Icon::new(IconName::Search)
                                    .small()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .appearance(false)
                            .cleanable(true)
                            .p_0(),
                    ),
            )
            .child(self.render_rows(false, window, cx));

        div()
            .w(size.width)
            .h(size.height)
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(MenuEvent::Close { refocus: true });
                    })),
            )
            .child(
                anchored()
                    .position(self.position)
                    .snap_to_window_with_margin(px(MARGIN))
                    .child(motion::enter(
                        panel,
                        "context-menu-enter",
                        Enter::Drop,
                        Speed::Fast,
                        cx,
                    )),
            )
            .children(submenu)
    }
}
