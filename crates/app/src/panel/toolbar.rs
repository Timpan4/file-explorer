//! The toolbar: navigation buttons, the tab lock and bookmark buttons, the breadcrumb
//! or typed address, and the search and inspector toggles.

use super::breadcrumb::{
    CRUMB_INSET, breadcrumb_fits, breadcrumb_segments, breadcrumb_start, crumb_widths,
    render_breadcrumb,
};
use super::{BAR_HEIGHT, CHROME_TEXT, Panel, PanelEvent};
use crate::actions::*;
use crate::glass::Glass;
use file_explorer_core::{History, display_path};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AnyElement, Context, Div, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Stateful, StatefulInteractiveElement as _, Styled as _, Window, container_query, div,
    prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};

const TOOL_BUTTON: Pixels = px(24.0);
/// `gap_1` between toolbar items.
pub(super) const TOOL_GAP: Pixels = px(4.0);
/// `gap_0p5` inside a button cluster, which leaves the breadcrumb more room.
const NAV_GAP: Pixels = px(2.0);
/// A 1px rule with `mx_1` on each side.
const DIVIDER_SLOT: Pixels = px(9.0);

/// The lock and bookmark buttons and the rule after them.
fn pins_width() -> Pixels {
    TOOL_BUTTON * 2.0 + NAV_GAP * 2.0 + DIVIDER_SLOT
}

fn divider(glass: &Glass) -> Div {
    div()
        .flex_none()
        .w(px(1.0))
        .h(px(16.0))
        .mx_1()
        .bg(glass.hairline)
}

impl Panel {
    pub(super) fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn on_address_event(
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

    pub(super) fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.active_pane().read(cx);
        let (can_back, can_forward) = (pane.can_go_back(), pane.can_go_forward());
        let locked = pane.is_locked();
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
        let glass = Glass::of(cx);
        let muted = cx.theme().muted_foreground;
        let (lock_icon, lock_label, lock_color) = if locked {
            (AssetIcon::Lock, "Unlock tab", glass.accent)
        } else {
            (AssetIcon::LockOpen, "Lock tab", muted)
        };
        let pins = div()
            .flex()
            .flex_none()
            .items_center()
            .w(pins_width())
            .gap(NAV_GAP)
            .child(
                tool_button("toolbar-lock", lock_icon, true, cx, |this, window, cx| {
                    this.toggle_tab_lock(&ToggleTabLock, window, cx);
                    this.focus_list(window, cx);
                })
                .text_color(lock_color)
                .tooltip(move |window, cx| {
                    Tooltip::new(lock_label)
                        .action(&ToggleTabLock, Some(PANEL))
                        .build(window, cx)
                }),
            )
            .child(
                tool_button(
                    "toolbar-bookmark",
                    AssetIcon::Bookmark,
                    true,
                    cx,
                    |this, window, cx| {
                        let dir = this.active_pane().read(cx).dir().to_path_buf();
                        cx.emit(PanelEvent::ToggleBookmarkPath(dir));
                        this.focus_list(window, cx);
                    },
                )
                .text_color(muted)
                .tooltip(|window, cx| {
                    Tooltip::new("Bookmark this folder")
                        .action(&ToggleBookmark, Some(WORKSPACE))
                        .build(window, cx)
                }),
            )
            .child(divider(&glass))
            .into_any_element();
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
            .debug_selector(|| "toolbar".into())
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT))
            .px_1p5()
            .gap_1()
            .border_b_1()
            .border_color(glass.hairline)
            // The breadcrumb measures its segments at this size.
            .text_size(CHROME_TEXT)
            .child(
                div()
                    .debug_selector(|| "nav-buttons".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(NAV_GAP)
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
                    .child(self.history_menu(cx))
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
                    )),
            )
            .child(divider(&glass))
            .child(div().flex_1().min_w_0().h_full().child(container_query(
                move |size, window, cx| {
                    let widths = crumb_widths(&segments, window);
                    let full = size.width - CRUMB_INSET * 2.0;
                    // Buttons beside the breadcrumb show only when it keeps every
                    // segment, at full width, that it would show without them. The
                    // search and inspector toggles come first, then the pins.
                    let keeps = |taken: Pixels| {
                        let narrowed = full - taken;
                        breadcrumb_start(&widths, narrowed) == breadcrumb_start(&widths, full)
                            && breadcrumb_fits(&widths, narrowed)
                    };
                    let toggles_width = (TOOL_BUTTON + TOOL_GAP) * 2.0;
                    let pins_width = pins_width() + TOOL_GAP;
                    let show_toggles = keeps(toggles_width);
                    let show_pins = show_toggles && keeps(toggles_width + pins_width);
                    let taken = if show_toggles { toggles_width } else { px(0.0) }
                        + if show_pins { pins_width } else { px(0.0) };
                    let location = match address {
                        Some(address) => address,
                        None => render_breadcrumb(segments, &widths, full - taken, panel, edit, cx)
                            .into_any_element(),
                    };
                    div()
                        .flex()
                        .items_center()
                        .size_full()
                        .gap_1()
                        .when(show_pins, |row| row.child(pins))
                        .child(location)
                        .when(show_toggles, |row| row.child(toggles))
                },
            )))
    }
}

/// Where a history menu row leads, relative to the current folder.
#[derive(Clone, Copy)]
enum Hop {
    Back(usize),
    Forward(usize),
}

/// History menu rows, top to bottom: forward folders (furthest first), the current
/// folder (`None`), then back folders (nearest first).
fn history_rows(history: &History) -> Vec<(String, Option<Hop>)> {
    let home = file_explorer_fs::home_dir();
    let label = |path: &Path| display_path(path, &home);
    let forward = history.forward_entries();
    let back = history.back_entries();
    forward
        .iter()
        .enumerate()
        .map(|(index, path)| (label(path), Some(Hop::Forward(forward.len() - index))))
        .chain([(label(history.current()), None)])
        .chain(
            back.iter()
                .rev()
                .enumerate()
                .map(|(index, path)| (label(path), Some(Hop::Back(index + 1)))),
        )
        .collect()
}

impl Panel {
    /// A history button beside Back/Forward that lists the tab's history; picking a folder
    /// jumps there in a single navigation. Disabled, with no menu, while the tab
    /// has nowhere to go back or forward to.
    fn history_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let pane = self.active_pane();
        let enabled = {
            let pane = pane.read(cx);
            pane.can_go_back() || pane.can_go_forward()
        };
        let button = Button::new("history-menu")
            .debug_selector(|| "history-menu".into())
            .ghost()
            .xsmall()
            .flex_none()
            .icon(AssetIcon::Clock)
            .accessibility_label("History")
            .tooltip("History")
            .disabled(!enabled);
        if !enabled {
            return button.into_any_element();
        }
        let (panel, pane) = (cx.weak_entity(), pane.downgrade());
        button
            .dropdown_menu(move |menu, _, cx| {
                let Some(entity) = pane.upgrade() else {
                    return menu;
                };
                let rows = history_rows(entity.read(cx).history());
                rows.into_iter()
                    .fold(menu.scrollable(true), |menu, (label, hop)| {
                        let item = PopupMenuItem::new(label);
                        let Some(hop) = hop else {
                            return menu.item(item.checked(true));
                        };
                        let (panel, pane) = (panel.clone(), pane.clone());
                        menu.item(item.on_click(move |_, window, cx| {
                            pane.update(cx, |pane, cx| match hop {
                                Hop::Back(steps) => pane.jump_history_back(steps, cx),
                                Hop::Forward(steps) => pane.jump_history_forward(steps, cx),
                            })
                            .ok();
                            panel
                                .update(cx, |panel, cx| panel.focus_list(window, cx))
                                .ok();
                        }))
                    })
                    .accessibility_label("Recent folders")
            })
            .into_any_element()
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
    let hover = Glass::of(cx).hover;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(TOOL_BUTTON)
        .rounded(px(5.0))
        .text_color(if enabled {
            theme.foreground
        } else {
            theme.muted_foreground.opacity(0.5)
        })
        .when(enabled, |el| {
            el.cursor_pointer().hover(|style| style.bg(hover))
        })
        .child(Icon::new(icon).small())
        .when(enabled, |el| {
            el.on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        })
}

fn expand_home(typed: &str) -> PathBuf {
    match typed.strip_prefix('~') {
        Some(rest) => file_explorer_fs::home_dir().join(rest.trim_start_matches('/')),
        None => Path::new(typed).to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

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
}
