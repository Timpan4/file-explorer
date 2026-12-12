//! The toolbar: navigation buttons, the tab lock and bookmark buttons, the breadcrumb
//! or typed address, the filter box beside it, and the search and inspector toggles.
//! Also owns type-to-filter from the list.

use super::breadcrumb::{
    CRUMB_INSET, breadcrumb_fits, breadcrumb_segments, breadcrumb_start, breadcrumb_width,
    crumb_widths, render_breadcrumb,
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
    AnyElement, App, AppContext as _, Context, Div, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, container_query, div,
    prelude::FluentBuilder as _, px,
};
use std::path::{Path, PathBuf};

const TOOL_BUTTON: Pixels = px(24.0);
/// The filter box while the breadcrumb keeps every segment beside it.
const FILTER_WIDE: Pixels = px(200.0);
/// The filter box while the breadcrumb keeps only its current folder whole beside it.
const FILTER_NARROW: Pixels = px(120.0);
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
    pub(super) fn sync_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = self.active_pane().read(cx).filter().to_string();
        self.filter
            .update(cx, |input, cx| input.set_value(filter, window, cx));
    }

    /// The text the toolbar's filter field shows.
    pub fn filter_text(&self, cx: &App) -> String {
        self.filter.read(cx).value().to_string()
    }

    pub fn set_filter(&self, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.with_pane(cx, |pane, cx| pane.set_filter(filter, cx));
        self.sync_filter(window, cx);
    }

    pub(super) fn on_filter_event(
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
            // A narrow toolbar shows the filter only while it is in use.
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    /// Typing a printable character in the list starts filtering, as in File Pilot:
    /// the character goes to the filter and focus follows it.
    pub(super) fn type_to_filter(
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

    /// The filter's slot, which clears the filter on Escape. Its width and the field
    /// itself are set where the toolbar lays it out and knows the field's focus.
    fn filter_slot(&self, cx: &mut Context<Self>) -> Div {
        div()
            .debug_selector(|| "filter-input".into())
            .flex()
            .items_center()
            .min_w_0()
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.clear_filter(window, cx)))
    }

    pub(super) fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.active_pane().read(cx).dir().to_path_buf();
        let text = dir.display().to_string();
        self.editing_address = true;
        self.address_check = None;
        self.address.update(cx, |input, cx| {
            input.set_value(text.clone(), window, cx);
            input.focus(window, cx);
        });
        self.address_origin = Some((text, dir));
        cx.notify();
    }

    /// The folder typed in the address bar. The prefilled text stands for the exact
    /// folder it was made from, which display text loses for names not in UTF-8.
    fn address_target(&self, typed: &str) -> PathBuf {
        match &self.address_origin {
            Some((text, dir)) if text == typed => dir.clone(),
            _ => expand_home(typed.trim()),
        }
    }

    /// Opens `target` once a background check finds a folder there. Closing or
    /// reopening the address bar drops the check, and its result is ignored if the
    /// tab, the editing state, or the typed text changed meanwhile.
    fn open_address(
        &mut self,
        typed: String,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane().entity_id();
        let check = cx.background_spawn({
            let target = target.clone();
            async move {
                match std::fs::metadata(&target) {
                    Ok(metadata) if metadata.is_dir() => Ok(true),
                    // A path backed by a real archive file opens; the pane reports a
                    // missing folder inside it.
                    _ if file_explorer_fs::archive::containing_archive(&target).is_some() => {
                        Ok(true)
                    }
                    result => result.map(|metadata| metadata.is_dir()),
                }
            }
        });
        self.address_check = Some(cx.spawn_in(window, async move |this, cx| {
            let result = check.await;
            this.update_in(cx, |this, window, cx| {
                let current = this.active_pane().entity_id() == pane
                    && this.editing_address
                    && this.address.read(cx).value() == typed.as_str();
                if !current {
                    return;
                }
                match result {
                    Ok(true) => {
                        this.editing_address = false;
                        this.navigate(target, window, cx);
                    }
                    Ok(false) => this.error = Some(format!("Not a folder: {}", target.display())),
                    Err(error) => {
                        this.error = Some(format!("Cannot open {}: {error}", target.display()))
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn stop_editing_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_address = false;
        self.address_check = None;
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
                let typed = input.read(cx).value().trim().to_owned();
                if typed.starts_with("sftp://") || typed.starts_with("smb://") {
                    if let Err(message) = crate::devices::validate_remote(&typed) {
                        self.show_action_error(message, cx);
                        return;
                    }
                    self.stop_editing_address(window, cx);
                    self.address
                        .update(cx, |field, cx| field.set_value("", window, cx));
                    cx.emit(PanelEvent::Connect(typed));
                    return;
                }
                let target = self.address_target(&typed);
                self.open_address(typed, target, window, cx);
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
        let filter = self.filter_slot(cx);
        let filter_state = self.filter.clone();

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
                        |this, _, cx| this.with_pane(cx, |pane, cx| pane.retry(cx)),
                    )),
            )
            .child(divider(&glass))
            .child(div().flex_1().min_w_0().h_full().child(container_query(
                move |size, window, cx| {
                    let widths = crumb_widths(&segments, window);
                    let full = size.width - CRUMB_INSET * 2.0;
                    let (_, full_menu) = breadcrumb_start(&widths, full);
                    // Whether the breadcrumb keeps its current folder whole, and the
                    // parent-folder menu if it has one, with `taken` given away.
                    let whole = |taken: Pixels| {
                        let narrowed = full - taken;
                        breadcrumb_fits(&widths, narrowed)
                            && (!full_menu || breadcrumb_start(&widths, narrowed).1)
                    };
                    // Whether it also keeps every segment it shows at full width.
                    let keeps = |taken: Pixels| {
                        whole(taken)
                            && breadcrumb_start(&widths, full - taken)
                                == breadcrumb_start(&widths, full)
                    };
                    // The narrow filter comes first, while the breadcrumb keeps its
                    // current folder. Then the search and inspector toggles, then the
                    // pins, each only while the breadcrumb keeps every segment. The
                    // filter then grows into what the breadcrumb leaves, up to wide.
                    let narrow = FILTER_NARROW + TOOL_GAP;
                    let show_filter = whole(narrow);
                    let toggles_width = (TOOL_BUTTON + TOOL_GAP) * 2.0;
                    let pins_width = pins_width() + TOOL_GAP;
                    let show_toggles = show_filter && keeps(narrow + toggles_width);
                    let show_pins = show_toggles && keeps(narrow + toggles_width + pins_width);
                    let buttons = if show_toggles { toggles_width } else { px(0.0) }
                        + if show_pins { pins_width } else { px(0.0) };
                    let filter_width = show_filter.then(|| {
                        let slack = full
                            - buttons
                            - TOOL_GAP
                            - breadcrumb_width(&widths, full - buttons - narrow);
                        slack.clamp(FILTER_NARROW, FILTER_WIDE).floor()
                    });
                    let taken = buttons + filter_width.map_or(px(0.0), |width| width + TOOL_GAP);
                    // With no room beside the breadcrumb, a filter in use takes its
                    // place, as the typed address does; keys must reach a focused
                    // filter, and a filtered list must say so.
                    let (focused, filtering) = {
                        let state = filter_state.read(cx);
                        let focused = state.focus_handle(cx).is_focused(window);
                        (focused, focused || !state.value().is_empty())
                    };
                    // A recessed field with a search glyph and an accent edge while
                    // it has focus. The kit's own focus ring is a neutral grey.
                    let filter = filter.child(
                        Input::new(&filter_state)
                            .small()
                            .cleanable(true)
                            .focus_bordered(false)
                            .rounded(px(6.0))
                            .bg(glass.hover)
                            .border_color(if focused {
                                glass.accent
                            } else {
                                glass.hairline
                            })
                            .text_size(CHROME_TEXT)
                            .prefix(Icon::new(IconName::Search).xsmall().text_color(muted)),
                    );
                    let (location, beside) = match (address, filter_width) {
                        (Some(address), width) => {
                            (address, width.map(|width| filter.flex_none().w(width)))
                        }
                        (None, None) if filtering => (filter.flex_1().into_any_element(), None),
                        (None, width) => (
                            render_breadcrumb(segments, &widths, full - taken, panel, edit, cx)
                                .into_any_element(),
                            width.map(|width| filter.flex_none().w(width)),
                        ),
                    };
                    div()
                        .flex()
                        .items_center()
                        .size_full()
                        .gap_1()
                        .when(show_pins, |row| row.child(pins))
                        .child(location)
                        .children(beside)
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
    use super::{FILTER_NARROW, FILTER_WIDE};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};

    fn open_workspace(
        cx: &mut TestAppContext,
        dir: std::path::PathBuf,
        panel_width: f32,
    ) -> (Entity<crate::Workspace>, &mut VisualTestContext) {
        use crate::workspace::SIDEBAR_WIDTH;

        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let (workspace, cx) =
            cx.add_window_view(|window, cx| crate::Workspace::new(dir, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(SIDEBAR_WIDTH + panel_width), px(640.0)));
        cx.run_until_parked();
        (workspace, cx)
    }

    /// The filter sits right of the breadcrumb, wide on a wide panel, narrowing with
    /// the panel to its narrow width, then leaving, with the current folder whole
    /// beside it at every width.
    #[gpui_kit::test]
    fn filter_sits_beside_the_breadcrumb_and_narrows_with_the_panel(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().expect("temp dir");
        let current = root.path().join("quarterly-reports");
        std::fs::create_dir(&current).expect("create folder");
        let (_, cx) = open_workspace(cx, current, 1200.0);
        let bounds = |cx: &mut VisualTestContext, selector| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is not rendered"))
        };

        let whole = bounds(cx, "breadcrumb-current").size.width;
        let mut widths = Vec::new();
        for panel in (300..=1200).rev().step_by(10) {
            cx.simulate_resize(size(
                px(crate::workspace::SIDEBAR_WIDTH + panel as f32),
                px(640.0),
            ));
            cx.run_until_parked();
            let Some(filter) = cx.debug_bounds("filter-input") else {
                widths.push(px(0.0));
                continue;
            };
            let breadcrumb = bounds(cx, "breadcrumb");
            let label = bounds(cx, "breadcrumb-current");
            assert_eq!(label.size.width, whole, "folder truncated at {panel}px");
            let toolbar = bounds(cx, "toolbar");
            assert!(breadcrumb.right() <= filter.left(), "overlap at {panel}px");
            assert!(filter.right() <= toolbar.right(), "overflow at {panel}px");
            assert_eq!(filter.size.height, px(24.0));
            if let Some(search) = cx.debug_bounds("toggle-search") {
                assert!(
                    filter.right() <= search.left(),
                    "toggle overlap at {panel}px"
                );
            }
            widths.push(filter.size.width);
        }
        // The filter grows back a little where a toggle or a pin gives way, so the
        // widths are not monotonic; it only ever leaves at its narrow width.
        assert_eq!(widths.first(), Some(&FILTER_WIDE));
        assert_eq!(widths.last(), Some(&px(0.0)));
        let gone = widths.iter().position(|&width| width == px(0.0));
        let gone = gone.expect("the filter leaves a narrow panel");
        assert!(widths[gone..].iter().all(|&width| width == px(0.0)));
        // Within one 10px step of its narrow width before it leaves.
        assert!(widths[gone - 1] < FILTER_NARROW + px(10.0), "{widths:?}");
        assert!(
            widths[..gone]
                .iter()
                .all(|&width| (FILTER_NARROW..=FILTER_WIDE).contains(&width)),
            "{widths:?}"
        );
    }

    /// On a panel too narrow for the filter beside the breadcrumb, Ctrl+F and
    /// type-to-filter still bring it up in the breadcrumb's place, and Escape
    /// clears it, hands focus back to the list, and brings the breadcrumb back.
    #[gpui_kit::test]
    fn narrow_panel_shows_the_filter_while_it_is_in_use(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().expect("temp dir");
        let current = root.path().join("quarterly-reports-archive-2026");
        std::fs::create_dir(&current).expect("create folder");
        for name in ["notes.txt", "budget.ods"] {
            std::fs::write(current.join(name), "data").expect("write file");
        }
        let (workspace, cx) = open_workspace(cx, current, 240.0);
        let filter = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                workspace
                    .read(cx)
                    .active_pane(cx)
                    .read(cx)
                    .filter()
                    .to_string()
            })
        };
        let list_focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace
                    .read(cx)
                    .active_pane(cx)
                    .read(cx)
                    .focus
                    .is_focused(window)
            })
        };
        assert!(cx.debug_bounds("filter-input").is_none());
        assert!(cx.debug_bounds("breadcrumb").is_some());

        cx.simulate_keystrokes("ctrl-f");
        cx.run_until_parked();
        assert!(cx.debug_bounds("filter-input").is_some());
        assert!(cx.debug_bounds("breadcrumb").is_none());
        cx.simulate_input("note");
        cx.run_until_parked();
        assert_eq!(filter(cx), "note");

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(filter(cx), "");
        assert!(list_focused(cx));
        assert!(cx.debug_bounds("filter-input").is_none());
        assert!(cx.debug_bounds("breadcrumb").is_some());

        // Typing in the list starts the filter; Enter returns to the list and the
        // filter stays up while it hides rows.
        cx.simulate_keystrokes("b u enter");
        cx.run_until_parked();
        assert_eq!(filter(cx), "bu");
        assert!(list_focused(cx));
        assert!(cx.debug_bounds("filter-input").is_some());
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
}
