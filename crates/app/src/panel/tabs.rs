//! The panel's tab strip and the tab lifecycle: open, activate, close, cycle.

use super::{BAR_HEIGHT, Panel, PanelEvent, Tab};
use crate::actions::CloseTab;
use crate::pane::Pane;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AppContext as _, Context, EntityId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use std::path::PathBuf;

impl Panel {
    pub fn open_tab(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let pane = cx.new(|cx| Pane::new(dir, cx));
        self.push_tab(pane, window, cx);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn push_tab(
        &mut self,
        pane: gpui_kit::Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(&pane, window, Self::on_pane_event);
        self.tabs.push(Tab {
            pane,
            _subscription: subscription,
        });
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.active = index;
        self.editing_address = false;
        self.sync_filter(window, cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    pub(super) fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len() as isize;
        let index = (self.active as isize + step).rem_euclid(count) as usize;
        self.activate(index, window, cx);
    }

    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

    pub(crate) fn restore_tabs(
        &mut self,
        dirs: impl IntoIterator<Item = PathBuf>,
        active: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for dir in dirs {
            let pane = cx.new(|cx| Pane::new_deferred(dir, cx));
            self.push_tab(pane, window, cx);
        }
        self.active = active;
        self.sync_filter(window, cx);
    }
}
