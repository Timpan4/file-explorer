//! The panel's tab strip and the tab lifecycle: open, duplicate, lock, activate,
//! close, cycle.

use super::{BAR_HEIGHT, CHROME_TEXT, Panel, PanelEvent, Tab};
use crate::actions::{CloseOtherTabs, CloseTab, DuplicateTab, ToggleTabLock};
use crate::glass::Glass;
use crate::motion::{self, Speed};
use crate::pane::Pane;
use crate::workspace::titlebar::{DragRegion, WindowControls};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AppContext as _, ClickEvent, Context, Div, EntityId, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use std::path::PathBuf;

/// A tab is this tall and stands on the strip's bottom edge, which leaves 4px of
/// the sheet above it.
const TAB_HEIGHT: Pixels = px(28.0);
/// Short folder names still give a tab a target this wide.
const TAB_MIN_WIDTH: Pixels = px(112.0);
const TAB_MAX_WIDTH: Pixels = px(200.0);
const TAB_RADIUS: Pixels = px(6.0);
const TAB_GAP: Pixels = px(2.0);
/// Sheet before the first tab and after the `+` button.
const TAB_INSET: Pixels = px(6.0);
const NEW_TAB_BUTTON: Pixels = px(22.0);

/// What the tab context menu does to the tab it was opened on.
#[derive(Clone, Copy)]
enum TabCommand {
    ToggleLock,
    Duplicate,
    Detach,
    Send,
    Close,
    CloseOthers,
}

impl Panel {
    pub(crate) fn show_folder(
        &mut self,
        dir: PathBuf,
        names: Vec<std::ffi::OsString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.pane.read(cx).matches_live_folder(&dir))
        {
            self.activate(index, window, cx);
        } else {
            self.open_tab(dir, window, cx);
        }
        if !names.is_empty() {
            self.active_pane()
                .update(cx, |pane, cx| pane.reveal_names(names, cx));
            self.sync_filter(window, cx);
        } else {
            self.active_pane().update(cx, Pane::ensure_loaded);
        }
    }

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

    pub(crate) fn append_background(
        &mut self,
        pane: gpui_kit::Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_pane(self.tabs.len(), pane, window, cx);
        cx.notify();
    }

    pub(super) fn insert_pane(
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

    pub(super) fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.marquee = None;
        self.error = None;
        self.active = index;
        cx.emit(PanelEvent::Activated(self.active_pane().entity_id()));
        self.active_pane().update(cx, Pane::sync_git);
        self.use_folder_view(cx);
        self.reveal_tab(index);
        self.editing_address = false;
        self.sync_filter(window, cx);
        self.focus_list(window, cx);
        cx.notify();
    }

    /// Scrolls the tab strip on its next layout so tab `index` is in view. Only on
    /// activation, so scrolling the strip by hand is not undone.
    fn reveal_tab(&self, index: usize) {
        // The strip's children: the leading inset, then each tab's cell, with a gap
        // before every tab after the first (see `render_tabs`).
        self.tab_scroll.scroll_to_item(1 + 2 * index);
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

    pub(super) fn tab_index(&self, id: EntityId) -> Option<usize> {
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
                self.reveal_tab(index);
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
            TabCommand::Send | TabCommand::Detach => {
                if let Some(index) = self.tab_index(id) {
                    self.activate(index, window, cx);
                    if matches!(command, TabCommand::Detach) {
                        window.dispatch_action(Box::new(crate::actions::DetachTab), cx);
                    } else {
                        window.dispatch_action(Box::new(crate::actions::SendTab), cx);
                    }
                }
            }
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

    pub(super) fn render_tabs(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // How much of the content well's fill each tab shows: 1 for the active tab,
        // 0 for the others, and in between while a switch settles.
        let lit: Vec<f32> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let target = if index == self.active { 1.0_f32 } else { 0.0 };
                let id = (("tab", tab.pane.entity_id()), "lit");
                motion::value(id, target, Speed::Fast, window, cx).clamp(0.0, 1.0)
            })
            .collect();
        let glass = Glass::of(cx);
        let theme = cx.theme();
        let panel = cx.weak_entity();
        let sole = self.tabs.len() == 1;
        let unlocked = self
            .tabs
            .iter()
            .filter(|tab| !tab.pane.read(cx).is_locked())
            .count();
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let id = tab.pane.entity_id();
                let pane = tab.pane.read(cx);
                let locked = pane.is_locked();
                // Some tab other than this one is unlocked.
                let others_closable = unlocked > usize::from(!locked);
                (index, id, pane.title(), locked, others_closable)
            })
            .collect();
        // The strip paints the window sheet itself, everywhere but under the
        // active tab: the tab's content fill alone matches the toolbar below it,
        // where a sheet underneath would darken it over a translucent backdrop.
        let sheet = |width: Pixels| div().flex_none().w(width).h_full().bg(glass.sheet);
        let new_tab = div()
            .id("new-tab")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(NEW_TAB_BUTTON)
            .mb((TAB_HEIGHT - NEW_TAB_BUTTON) / 2.0)
            .rounded(px(5.0))
            .cursor_pointer()
            .text_color(theme.muted_foreground)
            .hover(|style| style.bg(glass.hover).text_color(theme.foreground))
            .child(Icon::new(IconName::Plus).small())
            .on_click(cx.listener(|this, _, window, cx| {
                let dir = this.active_pane().read(cx).dir().to_path_buf();
                this.open_tab(dir, window, cx);
            }));
        let frame = self.frame;
        let close_window = cx.weak_entity();
        let tabs = div()
            .id("tabs")
            .flex()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            // `reveal_tab` counts on this order of children.
            .child(sheet(TAB_INSET))
            .children(
                tabs.into_iter()
                    .flat_map(|(index, id, title, locked, others_closable)| {
                        let active = index == self.active;
                        let lit = lit[index];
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
                        let tab = div()
                            .id(("tab", id))
                            .map(|tab| super::tab_drag::bind(tab, id, window, cx))
                            .debug_selector(move || format!("tab-{index}"))
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .gap_1p5()
                            .pl_2p5()
                            .pr_1()
                            .rounded_t(TAB_RADIUS)
                            // The edge is always laid out, so a switch moves no label.
                            .border_t_1()
                            .border_x_1()
                            .border_color(glass.edge.opacity(lit))
                            .cursor_pointer()
                            .bg(glass.content.opacity(lit))
                            .text_color(theme.muted_foreground.blend(theme.foreground.opacity(lit)))
                            .when(!active, |el| {
                                el.hover(|style| style.bg(glass.hover).text_color(theme.foreground))
                            })
                            .child(
                                Icon::new(IconName::Folder)
                                    .small()
                                    .flex_none()
                                    .text_color(theme.warning),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(title))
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
                            .context_menu(move |popup, _, _| menu.build(popup));
                        // Tabs stand on the strip's bottom edge, so the active one
                        // runs into the toolbar below it. The sheet fades out from
                        // under a tab as it lights, and into the corners its
                        // rounded top leaves bare.
                        let body = div()
                            .relative()
                            .flex()
                            .flex_none()
                            .h(TAB_HEIGHT)
                            .min_w(TAB_MIN_WIDTH)
                            .max_w(TAB_MAX_WIDTH)
                            .bg(glass.sheet.opacity(1.0 - lit))
                            .when(lit > 0.0, |el| {
                                el.children(corner_notches(glass.sheet.opacity(lit)))
                            })
                            .child(tab);
                        let cell = div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .h_full()
                            .child(div().h(px(BAR_HEIGHT) - TAB_HEIGHT).bg(glass.sheet))
                            .child(body);
                        (index > 0)
                            .then(|| sheet(TAB_GAP).into_any_element())
                            .into_iter()
                            .chain(std::iter::once(cell.into_any_element()))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_end()
                    .h_full()
                    .pl(TAB_GAP)
                    .pr(TAB_INSET)
                    .bg(glass.sheet)
                    .child(new_tab),
            );
        div()
            .map(|bar| super::tab_drag::target(bar, None, cx))
            .flex()
            .flex_none()
            .h(px(BAR_HEIGHT))
            .text_size(CHROME_TEXT)
            .child(tabs)
            .child(
                // The strip's spare width. Tabs that overflow scroll instead of
                // taking it, or the window controls' place.
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(!frame.window_controls, |el| {
                        el.rounded_tr(frame.corners.top_right)
                    })
                    .bg(glass.sheet)
                    .child(DragRegion::new("tab-strip-drag")),
            )
            .when(frame.window_controls, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_none()
                        .h_full()
                        .rounded_tr(frame.corners.top_right)
                        .bg(glass.sheet)
                        .child(WindowControls::new(move |_, cx| {
                            close_window
                                .update(cx, |_, cx| cx.emit(PanelEvent::CloseWindow))
                                .ok();
                        })),
                )
            })
    }
}

/// The two corners above a tab's rounded top, outside its fill: each a ring
/// around the corner's arc, clipped to the corner square. The ring reaches half
/// a pixel under the tab's antialiased edge, which it would otherwise meet
/// edge to edge, letting the backdrop through along the arc.
fn corner_notches(fill: Hsla) -> [Div; 2] {
    let notch = || div().absolute().top_0().size(TAB_RADIUS).overflow_hidden();
    let ring = || {
        div()
            .absolute()
            .top(-TAB_RADIUS)
            .size(TAB_RADIUS * 4.0)
            .rounded(TAB_RADIUS * 2.0)
            .border(TAB_RADIUS + px(0.5))
            .border_color(fill)
    };
    [
        notch().left_0().child(ring().left(-TAB_RADIUS)),
        notch().right_0().child(ring().left(TAB_RADIUS * -2.0)),
    ]
}

impl Panel {
    pub(crate) fn restore_tabs(
        &mut self,
        dirs: impl IntoIterator<Item = file_explorer_core::TabSnapshot>,
        active: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for tab in dirs {
            let pane = cx.new(|cx| {
                let mut pane = Pane::new_deferred(tab.dir, cx);
                pane.restore_tab(tab.first_visible, tab.mount);
                pane
            });
            if tab.locked {
                pane.update(cx, Pane::toggle_lock);
            }
            self.insert_pane(self.tabs.len(), pane, window, cx);
        }
        self.active = active;
        self.reveal_tab(active);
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
            .item(
                item("Move to next panel", TabCommand::Send)
                    .action(Box::new(crate::actions::SendTab)),
            )
            .item(
                item("Move to new window", TabCommand::Detach)
                    .action(Box::new(crate::actions::DetachTab)),
            )
            .separator()
            .item(
                item("Close tab", TabCommand::Close)
                    .action(Box::new(CloseTab))
                    .disabled(!self.closable),
            )
            .item(item("Close other tabs", TabCommand::CloseOthers).disabled(!self.others_closable))
    }
}

#[cfg(test)]
mod tests {
    use super::Panel;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{TestAppContext, VisualTestContext};

    /// Motion is off in every other test, so this is the one that samples the tab
    /// fill through keyed transition state from the panel's render.
    #[gpui_kit::test]
    fn tab_fill_animates_on_a_switch_and_not_on_mount(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            crate::motion::enable(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let dir = root.path().to_path_buf();
        let (panel, cx) = cx.add_window_view(|window, cx| Panel::new(dir.clone(), window, cx));
        cx.update(|window, _| window.activate_window());
        let next_frame =
            |cx: &mut VisualTestContext| cx.update(|window, cx| window.simulate_next_frame(cx));
        let settle = |cx: &mut VisualTestContext| {
            let fast = cx.update(|_, cx| cx.theme().motion.duration_fast);
            cx.executor().advance_clock(fast);
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        };

        cx.run_until_parked();
        assert_eq!(next_frame(cx), 0, "a pill animated on mount");

        panel.update_in(cx, |panel, window, cx| panel.open_tab(dir, window, cx));
        cx.run_until_parked();
        settle(cx);
        assert_eq!(next_frame(cx), 0, "the pill never settled");

        panel.update_in(cx, |panel, window, cx| panel.cycle_tab(1, window, cx));
        cx.run_until_parked();
        assert!(next_frame(cx) > 0, "the switch did not animate");
        cx.run_until_parked();
        settle(cx);
        assert_eq!(next_frame(cx), 0, "the pill never settled");
        assert_eq!(panel.read_with(cx, |panel, _| panel.active_tab_index()), 0);
    }
}
