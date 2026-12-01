//! The panel's tab strip and the tab lifecycle: open, duplicate, lock, activate,
//! close, cycle.

use super::{BAR_HEIGHT, Panel, PanelEvent, Tab};
use crate::actions::{CloseOtherTabs, CloseTab, DuplicateTab, ToggleTabLock};
use crate::pane::Pane;
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AppContext as _, ClickEvent, Context, EntityId, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window, div, prelude::FluentBuilder as _, px,
};
use std::path::PathBuf;

/// What the tab context menu does to the tab it was opened on.
#[derive(Clone, Copy)]
enum TabCommand {
    ToggleLock,
    Duplicate,
    Close,
    CloseOthers,
}

impl Panel {
    pub fn open_tab(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.insert_tab(self.tabs.len(), dir, window, cx);
    }

    fn insert_tab(
        &mut self,
        index: usize,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = cx.new(|cx| Pane::new(dir, cx));
        self.insert_pane(index, pane, window, cx);
        self.activate(index, window, cx);
    }

    fn insert_pane(
        &mut self,
        index: usize,
        pane: gpui_kit::Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(&pane, window, Self::on_pane_event);
        self.tabs.insert(
            index,
            Tab {
                pane,
                _subscription: subscription,
            },
        );
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab_index(&self) -> usize {
        self.active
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

    pub(super) fn toggle_tab_lock(
        &mut self,
        _: &ToggleTabLock,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_lock_by_id(self.active_pane().entity_id(), cx);
    }

    pub(super) fn duplicate_tab(
        &mut self,
        _: &DuplicateTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.duplicate_tab_by_id(self.active_pane().entity_id(), window, cx);
    }

    pub(super) fn close_other_tabs_action(
        &mut self,
        _: &CloseOtherTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_other_tabs(self.active_pane().entity_id(), window, cx);
    }

    fn tab_index(&self, id: EntityId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.pane.entity_id() == id)
    }

    fn is_locked(&self, index: usize, cx: &Context<Self>) -> bool {
        self.tabs[index].pane.read(cx).is_locked()
    }

    fn toggle_lock_by_id(&mut self, id: EntityId, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_index(id) {
            self.tabs[index]
                .pane
                .update(cx, |pane, cx| pane.toggle_lock(cx));
            cx.notify();
        }
    }

    /// Opens a tab on the same folder right after tab `id` and switches to it.
    fn duplicate_tab_by_id(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_index(id) {
            let dir = self.tabs[index].pane.read(cx).dir().to_path_buf();
            self.insert_tab(index + 1, dir, window, cx);
        }
    }

    /// Closes tab `id` unless it is locked. Closing the last tab closes the panel.
    fn close_tab_by_id(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(id) else {
            return;
        };
        if self.is_locked(index, cx) {
            return;
        }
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

    /// Closes every unlocked tab except `keep`. The active tab stays active when it
    /// survives; otherwise `keep` becomes active.
    fn close_other_tabs(&mut self, keep: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_pane().entity_id();
        self.tabs
            .retain(|tab| tab.pane.entity_id() == keep || tab.pane.read(cx).is_locked());
        match self.tab_index(active) {
            Some(index) => {
                self.active = index;
                cx.notify();
            }
            None => {
                let index = self.tab_index(keep).unwrap_or(0);
                self.activate(index, window, cx);
            }
        }
    }

    fn run_tab_command(
        &mut self,
        id: EntityId,
        command: TabCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            TabCommand::ToggleLock => self.toggle_lock_by_id(id, cx),
            TabCommand::Duplicate => self.duplicate_tab_by_id(id, window, cx),
            TabCommand::Close => self.close_tab_by_id(id, window, cx),
            TabCommand::CloseOthers => self.close_other_tabs(id, window, cx),
        }
        // The menu hands focus back to where it was opened from unless focus moved;
        // the list is where the keys belong after any tab command.
        self.focus_list(window, cx);
    }

    pub(super) fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len() as isize;
        let index = (self.active as isize + step).rem_euclid(count) as usize;
        self.activate(index, window, cx);
    }

    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let panel = cx.weak_entity();
        let sole = self.tabs.len() == 1;
        let others_closable = |id: EntityId| {
            self.tabs
                .iter()
                .any(|tab| tab.pane.entity_id() != id && !tab.pane.read(cx).is_locked())
        };
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let id = tab.pane.entity_id();
                let pane = tab.pane.read(cx);
                (
                    index,
                    id,
                    pane.title(),
                    pane.is_locked(),
                    others_closable(id),
                )
            })
            .collect();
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
            .children(
                tabs.into_iter()
                    .map(|(index, id, title, locked, others_closable)| {
                        let active = index == self.active;
                        let trailing = if locked {
                            Button::new(("unlock-tab", id))
                                .debug_selector(|| format!("tab-lock-{index}"))
                                .ghost()
                                .xsmall()
                                .flex_none()
                                .icon(AssetIcon::Lock)
                                .accessibility_label(format!("Unlock {title} tab"))
                                .tooltip("Locked: unlock to close")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_lock_by_id(id, cx);
                                }))
                        } else {
                            Button::new(("close-tab", id))
                                .debug_selector(|| format!("tab-close-{index}"))
                                .ghost()
                                .xsmall()
                                .flex_none()
                                .icon(IconName::Close)
                                .accessibility_label(format!("Close {title} tab"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_tab_by_id(id, window, cx);
                                }))
                        };
                        let menu = TabMenu {
                            panel: panel.clone(),
                            id,
                            locked,
                            closable: !locked && !sole,
                            others_closable,
                        };
                        div()
                            .id(("tab", id))
                            .debug_selector(move || format!("tab-{index}"))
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
                            .child(trailing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(index) = this.tab_index(id) {
                                    this.activate(index, window, cx);
                                }
                            }))
                            // The panel focuses itself on any unhandled press; a
                            // middle press must leave focus where it is.
                            .on_mouse_down(MouseButton::Middle, |_, window, _| {
                                window.prevent_default()
                            })
                            .on_aux_click(cx.listener(
                                move |this, event: &ClickEvent, window, cx| {
                                    if event.is_middle_click() {
                                        cx.stop_propagation();
                                        this.close_tab_by_id(id, window, cx);
                                    }
                                },
                            ))
                            .context_menu(move |popup, _, _| menu.build(popup))
                    }),
            )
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
            self.insert_pane(self.tabs.len(), pane, window, cx);
        }
        self.active = active;
        self.sync_filter(window, cx);
    }
}

/// The right-click menu of one tab, captured at render time.
struct TabMenu {
    panel: WeakEntity<Panel>,
    id: EntityId,
    locked: bool,
    /// Close applies: the tab is unlocked and not the panel's only tab.
    closable: bool,
    /// Some other tab is unlocked, so Close other tabs has something to do.
    others_closable: bool,
}

impl TabMenu {
    fn build(&self, popup: PopupMenu) -> PopupMenu {
        let item = |label: &'static str, command: TabCommand| {
            let panel = self.panel.clone();
            let id = self.id;
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                panel
                    .update(cx, |panel, cx| {
                        panel.run_tab_command(id, command, window, cx)
                    })
                    .ok();
            })
        };
        let lock_label = if self.locked {
            "Unlock tab"
        } else {
            "Lock tab"
        };
        popup
            .accessibility_label("Tab actions")
            .item(item(lock_label, TabCommand::ToggleLock).action(Box::new(ToggleTabLock)))
            .item(item("Duplicate tab", TabCommand::Duplicate).action(Box::new(DuplicateTab)))
            .separator()
            .item(
                item("Close tab", TabCommand::Close)
                    .action(Box::new(CloseTab))
                    .disabled(!self.closable),
            )
            .item(item("Close other tabs", TabCommand::CloseOthers).disabled(!self.others_closable))
    }
}
