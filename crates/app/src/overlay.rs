//! What the command palette and GoTo bar share: the events they send the workspace
//! and the frame they float in.

use crate::glass::{Glass, GlassStyled as _};
use crate::motion::{self, Enter, Speed};
use gpui_kit::component::{ActiveTheme as _, ThemeStyled as _};
use gpui_kit::{
    Action, App, Context, Div, ElementId, EventEmitter, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Stateful, Styled, Subscription, Window, div, px,
};
use std::path::PathBuf;

pub enum OverlayEvent {
    /// Close the overlay. `refocus` returns focus to the file list; it is false when
    /// focus already moved elsewhere, such as a click into the address bar.
    Dismiss { refocus: bool },
    /// Close the overlay, focus the file list, then run the action there so file
    /// list commands reach the list.
    Run(Box<dyn Action>),
    /// Close the overlay and open `path` in the active pane.
    Navigate(PathBuf),
}

/// Closes the overlay when focus moves from `anchor` to another element.
///
/// A window losing activation also reports focus out, with focus left where it
/// was; that keeps the overlay so it still has focus when the window returns.
pub fn dismiss_on_focus_out<V: EventEmitter<OverlayEvent>>(
    anchor: &FocusHandle,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Subscription {
    let anchor_for_check = anchor.clone();
    cx.on_focus_out(anchor, window, move |_, _, window, cx| {
        if !anchor_for_check.contains_focused(window, cx) {
            cx.emit(OverlayEvent::Dismiss { refocus: false });
        }
    })
}

const PANEL_WIDTH: f32 = 560.0;
/// Clears the tab bar and toolbar so the address stays readable.
pub const PANEL_TOP: f32 = 84.0;

pub fn surface(cx: &App) -> Hsla {
    Glass::of(cx).floating
}

/// The floating surface. Callers add their key context, focus tracking and content.
///
/// The shadow draws the dark outer ring and the border the lit inner line.
pub fn panel(cx: &App) -> Div {
    div()
        .debug_selector(|| "overlay-panel".into())
        .flex()
        .flex_col()
        .flex_none()
        .w(px(PANEL_WIDTH))
        .max_w_full()
        .overflow_hidden()
        .popover_style(cx)
        .glass_floating(cx)
        .border_1()
        .border_color(Glass::of(cx).specular)
        .rounded(cx.theme().radius_lg)
}

/// A dimmed layer over the window, like the kit's dialogs, that blocks pointer input to the list
/// underneath and holds `panel` centered near the top.
///
/// The dim layer fades in and `panel` drops in. Both keep their element state while
/// the overlay stays open, so typing a query does not replay the entrance.
pub fn frame<P>(id: impl Into<ElementId>, panel: P, cx: &App) -> Stateful<Div>
where
    P: IntoElement + Styled + 'static,
{
    let scrim = div().absolute().inset_0().bg(Glass::of(cx).scrim);
    div()
        .id(id)
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .flex_col()
        .items_center()
        .px_4()
        .pt(px(PANEL_TOP))
        .child(motion::enter(
            scrim,
            "overlay-scrim",
            Enter::Fade,
            Speed::Fast,
            cx,
        ))
        .child(motion::enter(
            panel,
            "overlay-panel",
            Enter::Drop,
            Speed::Fast,
            cx,
        ))
}
