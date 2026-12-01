//! The command palette: every command from [`COMMANDS`] by name with its keys,
//! fuzzy-filtered as you type.

use crate::actions::{COMMANDS, CommandSpec, OpenCommandPalette};
use crate::overlay::{self, OverlayEvent};
use file_explorer_core::fuzzy_rank;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::input::{Escape, IndentInline, OutdentInline};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, Keystroke, ParentElement as _, Render, Styled as _, Subscription, Window, div,
};
use std::rc::Rc;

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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.entity().downgrade();
        let matches = self.matches.clone();
        let items = matches.iter().map(|&index| {
            let spec = &COMMANDS[index];
            CommandItem::new()
                .label(spec.name)
                .child(move |_, cx| command_row(spec, cx))
        });

        let command = Command::new(&self.command)
            .bordered(false)
            .filterable(false)
            .placeholder("Type a command")
            .items(items)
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

fn command_row(spec: &'static CommandSpec, cx: &gpui_kit::App) -> gpui_kit::AnyElement {
    let keys = spec
        .keys
        .iter()
        .filter_map(|(_, key)| Keystroke::parse(key).ok())
        .map(|keystroke| Kbd::new(keystroke).outline());
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_3()
        .child(div().flex_1().truncate().child(spec.name))
        .child(
            h_flex()
                .flex_none()
                .gap_1()
                .text_color(cx.theme().muted_foreground)
                .children(keys),
        )
        .into_any_element()
}
