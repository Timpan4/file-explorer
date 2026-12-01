//! The window: a places sidebar and one or two panels side by side. Window-level
//! actions (split, switch panel) live here; everything about a folder view lives in
//! `Panel` and `Pane`.

use crate::actions::*;
use crate::file_list::ROW_HEIGHT;
use crate::pane::Pane;
use crate::panel::{BAR_HEIGHT, Panel, PanelEvent};
use file_explorer_fs::{Place, PlaceKind, places};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use std::path::PathBuf;

const SIDEBAR_WIDTH: f32 = 210.0;

struct PanelSlot {
    panel: Entity<Panel>,
    _subscriptions: [Subscription; 2],
}

pub struct Workspace {
    panels: Vec<PanelSlot>,
    /// The panel that last held focus; sidebar clicks and window actions target it.
    active: usize,
    places: Vec<Place>,
}

impl Workspace {
    pub fn new(start: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut workspace = Self {
            panels: Vec::new(),
            active: 0,
            places: places(),
        };
        workspace.add_panel(start, window, cx);
        workspace
    }

    pub fn active_panel(&self) -> &Entity<Panel> {
        &self.panels[self.active].panel
    }

    pub fn active_pane(&self, cx: &gpui_kit::App) -> Entity<Pane> {
        self.active_panel().read(cx).active_pane().clone()
    }

    fn add_panel(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.new(|cx| Panel::new(dir, window, cx));
        let focus = panel.read(cx).focus_handle().clone();
        let closed = cx.subscribe_in(
            &panel,
            window,
            |this, panel, event, window, cx| match event {
                PanelEvent::Closed => this.close_panel(panel, window, cx),
            },
        );
        let focused = cx.on_focus_in(&focus, window, {
            let panel = panel.downgrade();
            move |this, _window, cx| {
                if let Some(index) = this.panels.iter().position(|slot| slot.panel == panel)
                    && this.active != index
                {
                    this.active = index;
                    cx.notify();
                }
            }
        });
        self.panels.push(PanelSlot {
            panel: panel.clone(),
            _subscriptions: [closed, focused],
        });
        self.active = self.panels.len() - 1;
        panel.update(cx, |panel, cx| panel.focus_list(window, cx));
        cx.notify();
    }

    fn close_panel(&mut self, panel: &Entity<Panel>, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() == 1 {
            window.remove_window();
            return;
        }
        self.panels.retain(|slot| &slot.panel != panel);
        self.active = 0;
        self.focus_active(window, cx);
    }

    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_panel()
            .update(cx, |panel, cx| panel.focus_list(window, cx));
        cx.notify();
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

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = self.active_pane(cx).read(cx).dir().to_path_buf();
        let section = |label: &'static str| {
            div()
                .flex()
                .items_center()
                .h(px(ROW_HEIGHT))
                .px_4()
                .mt_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
        };
        let item = |index: usize, place: &Place, cx: &mut Context<Self>| {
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
                .text_color(cx.theme().sidebar_foreground)
                .when(active, |el| el.bg(cx.theme().sidebar_accent))
                .when(!active, |el| {
                    el.hover(|style| style.bg(cx.theme().sidebar_accent))
                })
                .child(
                    Icon::new(place_icon(place.kind))
                        .small()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().truncate().child(place.label.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let path = path.clone();
                    this.active_panel()
                        .update(cx, |panel, cx| panel.navigate(path, window, cx));
                }))
        };
        let is_device = |place: &Place| matches!(place.kind, PlaceKind::Root | PlaceKind::Mount);

        let mut sidebar = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .pb_2()
            .overflow_y_scroll()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .text_sm()
            .child(div().h(px(BAR_HEIGHT - 8.0)))
            .child(section("Places"));
        for (index, place) in self.places.iter().enumerate() {
            if !is_device(place) {
                sidebar = sidebar.child(item(index, place, cx));
            }
        }
        sidebar = sidebar.child(section("Devices"));
        for (index, place) in self.places.iter().enumerate() {
            if is_device(place) {
                sidebar = sidebar.child(item(index, place, cx));
            }
        }
        sidebar
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let split = self.panels.len() > 1;
        let active = self.active;
        div()
            .id("workspace")
            .key_context(WORKSPACE)
            .flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(Self::toggle_split))
            .on_action(cx.listener(Self::focus_other_panel))
            .child(self.render_sidebar(cx))
            .children(self.panels.iter().enumerate().map(|(index, slot)| {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(index > 0, |el| el.border_l_1().border_color(theme.border))
                    // In split view, a thin accent marks which panel the keyboard drives.
                    .border_t_2()
                    .border_color(if split && index == active {
                        theme.blue
                    } else {
                        theme.tab_bar
                    })
                    .child(slot.panel.clone())
            }))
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
