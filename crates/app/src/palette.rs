//! The command palette: every command from [`COMMANDS`] by name with its keys,
//! fuzzy-filtered as you type.

use crate::actions::{COMMANDS, CommandSpec, OpenCommandPalette};
use crate::overlay::{self, OverlayEvent};
use file_explorer_core::fuzzy_rank;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Escape, IndentInline, OutdentInline};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rems,
};
use std::rc::Rc;

/// Height of a row's content: a keycap with room around it.
const ROW_CONTENT_REMS: f32 = 1.25;
/// The kit's row padding: `py_1p5` and `px_2`.
const ROW_PAD_Y_REMS: f32 = 0.375;
const ROW_PAD_X_REMS: f32 = 0.5;

pub struct Palette {
    command: Entity<CommandState>,
    focus: FocusHandle,
    /// Indices into [`COMMANDS`] in display order for the current query.
    matches: Rc<Vec<usize>>,
    _focus_out: Subscription,
}

impl EventEmitter<OverlayEvent> for Palette {}

/// Commands the palette offers: all of them except the one that opens it.
fn listed() -> impl Iterator<Item = (usize, &'static CommandSpec)> {
    COMMANDS
        .iter()
        .enumerate()
        .filter(|(_, spec)| !(spec.action)().as_any().is::<OpenCommandPalette>())
}

/// Indices into [`COMMANDS`] of the listed commands matching `query`, best first.
fn rank(query: &str) -> Vec<usize> {
    let listed: Vec<(usize, &CommandSpec)> = listed().collect();
    fuzzy_rank(query, listed.iter().map(|(_, spec)| spec.name))
        .into_iter()
        .map(|rank| listed[rank].0)
        .collect()
}

impl Palette {
    pub fn new(query: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let command = cx.new(|cx| {
            let mut state = CommandState::new(window, cx);
            state.set_query(query.to_string(), window, cx);
            state.focus(window, cx);
            state
        });
        let focus = cx.focus_handle();
        let focus_out = overlay::dismiss_on_focus_out(&focus, window, cx);
        Self {
            command,
            focus,
            matches: Rc::new(rank(query)),
            _focus_out: focus_out,
        }
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.matches = Rc::new(rank(query));
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(OverlayEvent::Dismiss { refocus: true });
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.entity().downgrade();
        let matches = self.matches.clone();
        // The rows are built with the highlight in them. A moved highlight notifies
        // the kit's list, which renders this view again. The kit highlights its
        // first row before it reports any selection.
        let active = self
            .command
            .read(cx)
            .selected_index()
            .map_or(0, |index| index.row);
        let items = matches.iter().enumerate().map(|(row, &index)| {
            let spec = &COMMANDS[index];
            CommandItem::new()
                .label(spec.name)
                .child(move |_, cx| command_row(spec, row == active, cx))
        });

        // The kit adds `py_1p5` to each row and `p_1` to the virtual list.
        // Its first row starts after the top inset, so include that inset at the clip edge.
        let rem = window.rem_size().as_f32();
        let row_height = (ROW_CONTENT_REMS + ROW_PAD_Y_REMS * 2.0) * rem;
        let top_inset = 0.25 * rem;
        // Reserve the query, footer, and their borders before applying Command's default cap.
        let chrome = (2.25 + overlay::FOOTER_REMS) * rem + 4.0;
        let list_budget =
            (window.viewport_size().height.as_f32() - overlay::PANEL_TOP - chrome).min(18.75 * rem);
        let rows = ((list_budget - top_inset) / row_height).floor().max(1.0);
        let command = Command::new(&self.command)
            .bordered(false)
            .bg(overlay::surface(cx))
            // The kit derives its row radius from this one, less the list's `p_1`.
            .rounded(overlay::ROW_RADIUS + px(top_inset))
            .max_h(px(top_inset + rows * row_height))
            .filterable(false)
            .placeholder("Type a command")
            .items(items)
            .footer(|_, _, cx| {
                overlay::footer(cx)
                    .child(overlay::hint("↑↓", "Navigate", cx))
                    .child(overlay::hint("Enter", "Run", cx))
                    .child(overlay::hint("Esc", "Close", cx))
            })
            .on_query({
                let palette = palette.clone();
                move |query, _, cx| {
                    palette
                        .update(cx, |palette, cx| palette.set_query(query, cx))
                        .ok();
                }
            })
            .on_confirm(move |index, _, cx| {
                // The index refers to the items built in this render; `matches` is
                // the same snapshot, so a query typed since cannot shift it.
                let Some(&command) = matches.get(index.row) else {
                    return;
                };
                palette
                    .update(cx, |_, cx| {
                        cx.emit(OverlayEvent::Run((COMMANDS[command].action)()))
                    })
                    .ok();
            });

        overlay::frame(
            "command-palette",
            overlay::panel(cx)
                .id("command-palette-panel")
                .key_context("CommandPalette")
                .track_focus(&self.focus)
                .capture_action(cx.listener(|this, _: &Escape, _, cx| this.dismiss(cx)))
                .capture_action(cx.listener(|this, _: &Cancel, _, cx| this.dismiss(cx)))
                // The window's Tab focus cycling would carry focus out of the palette.
                .capture_action(|_: &IndentInline, _, cx| cx.stop_propagation())
                .capture_action(|_: &OutdentInline, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
                .child(command),
            cx,
        )
    }
}

fn command_row(
    spec: &'static CommandSpec,
    active: bool,
    cx: &gpui_kit::App,
) -> gpui_kit::AnyElement {
    let highlight = overlay::active_row(cx);
    let keys = if let Some(custom) = crate::actions::shortcut(spec, cx) {
        vec![custom]
    } else {
        spec.keys.iter().map(|(_, key)| *key).collect()
    };
    let keys = keys
        .into_iter()
        .filter_map(|key| Keystroke::parse_with_os(key, cx.platform_info().os).ok())
        .map(|keystroke| overlay::keycap_for(keystroke, cx));
    h_flex()
        .relative()
        .h(rems(ROW_CONTENT_REMS))
        .flex_1()
        .min_w_0()
        .gap_3()
        .text_size(overlay::ROW_TEXT)
        .when(active, |row| {
            // The kit fills the highlighted row with its own neutral accent and has
            // no option for another color, so this covers that fill edge to edge.
            row.text_color(highlight.text).child(
                div()
                    .debug_selector(|| "palette-active-row".into())
                    .absolute()
                    .top(rems(-ROW_PAD_Y_REMS))
                    .bottom(rems(-ROW_PAD_Y_REMS))
                    .left(rems(-ROW_PAD_X_REMS))
                    .right(rems(-ROW_PAD_X_REMS))
                    .rounded(overlay::ROW_RADIUS)
                    .bg(highlight.fill),
            )
        })
        .child(div().flex_1().truncate().child(spec.name))
        .child(h_flex().flex_none().gap_1().children(keys))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::Palette;
    use gpui_kit::{TestAppContext, VisualTestContext};

    /// The rows paint the accent fill, not the kit, so it has to move with the
    /// kit's highlight and return to the first row when the query changes.
    #[gpui_kit::test]
    fn accent_fill_follows_the_highlight(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (_palette, cx) = cx.add_window_view(|window, cx| Palette::new("", window, cx));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let fill = |cx: &mut VisualTestContext| {
            cx.debug_bounds("palette-active-row")
                .expect("one row carries the accent fill")
        };

        let first = fill(cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(fill(cx).top(), first.bottom());

        cx.simulate_input("re");
        cx.run_until_parked();
        assert_eq!(fill(cx), first);
    }
}
