use super::{MARGIN, ROW_HEIGHT, SEARCH_HEIGHT, SearchMenu};
use crate::actions::PIN_MENU_ACTION_KEY;
use crate::glass::Glass;
use crate::overlay;
use file_explorer_core::menu::{Group, Row};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, kbd::Kbd, tooltip::Tooltip,
};
use gpui_kit::{
    AccessibleAction, AnyElement, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};

use super::MenuAction;

impl SearchMenu {
    pub(super) fn render_rows(
        &self,
        in_submenu: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (rows, active, scroll) = if in_submenu {
            (
                &self.rows.submenu,
                self.submenu_active.or(self.submenu_requested),
                &self.submenu_scroll,
            )
        } else {
            (&self.rows.main, self.active, &self.scroll)
        };
        let query_height = if in_submenu { 0.0 } else { SEARCH_HEIGHT };
        let height = (window.viewport_size().height - px(MARGIN * 2.0 + query_height + 2.0))
            .max(px(ROW_HEIGHT));
        let children: Vec<_> = rows
            .iter()
            .map(|row| match *row {
                Row::Pinned => div()
                    .debug_selector(|| "context-menu-pinned".into())
                    .flex_none()
                    .px_2()
                    .h_5()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Pinned")
                    .into_any_element(),
                Row::Separator => div()
                    .debug_selector(|| "context-menu-separator".into())
                    .flex_none()
                    .h(px(7.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .child(div().w_full().h(px(1.0)).bg(Glass::of(cx).hairline))
                    .into_any_element(),
                Row::Empty => div()
                    .debug_selector(|| "context-menu-empty".into())
                    .flex_none()
                    .px_2()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .text_size(overlay::ROW_TEXT)
                    .text_color(cx.theme().muted_foreground)
                    .child("No matching actions")
                    .into_any_element(),
                Row::Item(index) => {
                    self.render_row(index, active == Some(index), in_submenu, window, cx)
                }
            })
            .collect();

        div()
            .id(if in_submenu {
                "context-menu-apps"
            } else {
                "context-menu-rows"
            })
            .flex()
            .flex_col()
            .p_1()
            .max_h(height)
            .overflow_y_scroll()
            .track_scroll(scroll)
            .when(!in_submenu, |list| {
                list.on_scroll(cx.listener(|menu, _, _, cx| {
                    // The flyout anchors to the trigger, so any scroll moves it.
                    if menu.submenu_open {
                        if menu.visible_active_bounds().is_none() {
                            menu.close_submenu();
                        }
                        cx.notify();
                    }
                }))
            })
            .children(children)
    }

    fn render_row(
        &self,
        index: usize,
        active: bool,
        in_submenu: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let item = &self.items[index];
        let id = item.id();
        let pinned = self.pins.read(cx).contains(id);
        let label = if in_submenu {
            item.submenu_label()
        } else {
            item.label.clone()
        };
        let shortcut = item
            .hint
            .as_ref()
            .and_then(|action| {
                Kbd::binding_for_action_in(action.as_ref(), &self.list_focus, window)
                    .or_else(|| Kbd::global_binding_for_action(action.as_ref(), window))
            })
            .map(|kbd| {
                kbd.outline()
                    .rounded(px(4.0))
                    .bg(Glass::of(cx).raised)
                    .border_color(Glass::of(cx).edge)
                    .text_color(cx.theme().muted_foreground)
            });
        overlay::row(id.clone(), active, cx)
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .h(px(ROW_HEIGHT))
            .flex_none()
            .gap_1()
            .debug_selector({
                let id = id.clone();
                move || format!("context-menu-item-{id}")
            })
            .when(active, |row| {
                row.child(
                    div()
                        .debug_selector(|| "context-menu-highlight".into())
                        .absolute()
                        .inset_0(),
                )
            })
            .when(
                item.action
                    .as_ref()
                    .is_some_and(|action| matches!(action, MenuAction::Trash))
                    && !active,
                |row| row.text_color(cx.theme().danger),
            )
            .on_mouse_move(cx.listener(move |menu, _, _, cx| menu.hover(index, in_submenu, cx)))
            .on_click(cx.listener(move |menu, _, _, cx| menu.run(index, cx)))
            .on_a11y_action(AccessibleAction::Click, {
                let perform = cx.listener(move |menu, _: &(), _, cx| menu.run(index, cx));
                move |_, window, cx| perform(&(), window, cx)
            })
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .children(shortcut)
                    .when(matches!(item.group, Group::SubmenuTrigger(_)), |row| {
                        row.child(Icon::new(IconName::ChevronRight).xsmall())
                    })
                    .child(
                        div()
                            .w(px(20.0))
                            .children((active || pinned).then(|| self.star(index, pinned, cx))),
                    ),
            )
            .into_any_element()
    }

    fn star(&self, index: usize, pinned: bool, cx: &Context<Self>) -> impl IntoElement {
        let label = if pinned { "Unpin action" } else { "Pin action" };
        let key = PIN_MENU_ACTION_KEY;
        div()
            .id("pin")
            .role(Role::Button)
            .aria_label(label)
            .aria_keyshortcuts("Alt+P")
            .debug_selector(|| "context-menu-star".into())
            .flex()
            .items_center()
            .justify_center()
            .size(px(20.0))
            .rounded(px(4.0))
            .hover(|style| style.bg(Glass::of(cx).hover))
            .child(
                Icon::new(if pinned {
                    IconName::StarFill
                } else {
                    IconName::Star
                })
                .xsmall(),
            )
            .on_click(cx.listener(move |menu, _, _, cx| {
                cx.stop_propagation();
                menu.toggle_pin(index, cx);
            }))
            .on_a11y_action(AccessibleAction::Click, {
                let perform = cx.listener(move |menu, _: &(), _, cx| menu.toggle_pin(index, cx));
                move |_, window, cx| perform(&(), window, cx)
            })
            .tooltip(move |window, cx| Tooltip::new(format!("{label} ({key})")).build(window, cx))
    }
}
