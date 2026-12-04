//! What the command palette, the GoTo bar and the search share: the events they send
//! the workspace, the frame they float in, and the rows, keycaps and footer inside it.

use crate::glass::{Glass, GlassStyled as _};
use crate::motion::{self, Enter, Speed};
use crate::panel::BAR_HEIGHT;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Icon, ThemeStyled as _, h_flex};
use gpui_kit::{
    Action, App, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, Hsla,
    InteractiveElement as _, IntoElement, Keystroke, ParentElement as _, Pixels, Rems,
    SharedString, Stateful, Styled, Subscription, Window, div, prelude::FluentBuilder as _, px,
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
/// Clears the tab strip and the toolbar, with a 10px gap, so the address stays
/// readable.
pub const PANEL_TOP: f32 = BAR_HEIGHT * 2.0 + 10.0;
const PANEL_RADIUS: Pixels = px(10.0);
/// Rows of the GoTo bar and the search.
pub const ROW_HEIGHT: f32 = 28.0;
/// Rows visible before a list scrolls.
pub const VISIBLE_ROWS: usize = 10;
/// Row label size: 13px at a 16px rem.
pub const ROW_TEXT: Rems = Rems(0.8125);
/// Row corner radius, concentric with the panel's across the list's `m_1`.
pub const ROW_RADIUS: Pixels = px(6.0);
/// `h_7`, the footer's height.
pub const FOOTER_REMS: f32 = 1.75;

pub fn surface(cx: &App) -> Hsla {
    Glass::of(cx).floating
}

/// Fill and label color of the row the keyboard is on.
#[derive(Clone, Copy)]
pub struct ActiveRow {
    pub fill: Hsla,
    pub text: Hsla,
}

/// The accent, opaque over the floating surface. The dark theme's accent is a
/// light blue, so it is laid on at 0.6 strength: with the default theme the label
/// then measures 5.1:1 against it, above WCAG AA (4.5:1). The light glass accent
/// carries a white label at only 3.9:1, so the fill is a shade darker.
pub fn active_row(cx: &App) -> ActiveRow {
    let theme = cx.theme();
    let glass = Glass::of(cx);
    if theme.is_dark() {
        ActiveRow {
            fill: glass.floating.blend(glass.accent.opacity(0.6)),
            text: theme.foreground,
        }
    } else {
        ActiveRow {
            fill: Hsla {
                l: glass.accent.l * LIGHT_ROW_SHADE,
                ..glass.accent
            },
            text: theme.background,
        }
    }
}

/// Lightness kept from the light accent for the active row's fill.
const LIGHT_ROW_SHADE: f32 = 0.85;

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
        .rounded(PANEL_RADIUS)
}

/// The query field at the top of an overlay, above a hairline.
pub fn query(input: &Entity<InputState>, icon: impl Into<Icon>, cx: &App) -> Div {
    div()
        .flex_none()
        .px_3()
        .border_b_1()
        .border_color(Glass::of(cx).hairline)
        .child(
            Input::new(input)
                .prefix(Icon::new(icon).text_color(cx.theme().muted_foreground))
                .appearance(false)
                .p_0(),
        )
}

/// One row of an overlay list: accent-filled when the keyboard is on it, hover-lit
/// otherwise.
pub fn row(id: impl Into<ElementId>, active: bool, cx: &App) -> Stateful<Div> {
    let hover = Glass::of(cx).hover;
    let highlight = active_row(cx);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .rounded(ROW_RADIUS)
        .text_size(ROW_TEXT)
        .cursor_pointer()
        .when(active, |el| {
            el.bg(highlight.fill).text_color(highlight.text)
        })
        .when(!active, |el| el.hover(|style| style.bg(hover)))
}

fn keycap_style(kbd: Kbd, cx: &App) -> Kbd {
    let glass = Glass::of(cx);
    kbd.outline()
        .rounded(px(4.0))
        .bg(glass.raised)
        .border_color(glass.edge)
        .text_color(cx.theme().muted_foreground)
}

/// A keycap badge showing `label` as written.
pub fn keycap(label: impl Into<SharedString>, cx: &App) -> Kbd {
    keycap_style(Kbd::label(label), cx)
}

/// A keycap badge for a bound keystroke.
pub fn keycap_for(keystroke: Keystroke, cx: &App) -> Kbd {
    keycap_style(Kbd::new(keystroke), cx)
}

/// The strip under an overlay's list that names its keys.
pub fn footer(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .h_7()
        .gap_3()
        .px_3()
        .border_t_1()
        .border_color(Glass::of(cx).hairline)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
}

/// A keycap and what the key does, for the footer.
pub fn hint(key: &'static str, label: &'static str, cx: &App) -> Div {
    h_flex().gap_1p5().child(keycap(key, cx)).child(label)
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

#[cfg(test)]
mod tests {
    use super::active_row;
    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::{Hsla, TestAppContext};

    /// WCAG relative luminance of an opaque color.
    fn luminance(color: Hsla) -> f32 {
        let rgb = color.to_rgb();
        let linear = |channel: f32| {
            if channel <= 0.040_45 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
    }

    fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[gpui_kit::test]
    fn the_active_row_label_meets_aa_in_both_themes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                Theme::change(mode, None, cx);
                let row = active_row(cx);
                assert_eq!(row.fill.a, 1.0, "{mode:?}");
                assert_eq!(row.text.a, 1.0, "{mode:?}");
                let ratio = contrast(row.fill, row.text);
                assert!(ratio >= 4.5, "{mode:?}: {ratio:.2}:1");
            }
        });
    }
}
