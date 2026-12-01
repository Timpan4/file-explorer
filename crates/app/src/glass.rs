//! Surface tokens for the window chrome.
//!
//! The fills are a cool charcoal-slate ramp in dark and a cool white ramp in
//! light. They are owned here, not by the theme's neutral greys, and every other
//! colour still comes from `cx.theme()`.
//!
//! The sheet lies behind the sidebar, the tab strips and the docks. The content
//! well holds the toolbar, the list and the bottom bar. Both let the desktop
//! through once `set_backdrop` declares the window translucent, which `main.rs`
//! does: the sheet clearly, the content well faintly. Raised and floating
//! surfaces stay opaque with a lit edge. Tests and offscreen screenshots get solid
//! colours unless they set the backdrop themselves.
//!
//! A translucent fill shows whatever is painted under it, so the workspace paints
//! the sheet only where no content well covers it.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, BoxShadow, Global, Hsla, Styled, black, px, rgb};

/// What shows behind the window's own pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    Opaque,
    /// The window was opened with a non-opaque `WindowBackgroundAppearance`.
    Translucent,
}

impl Global for Backdrop {}

pub fn set_backdrop(backdrop: Backdrop, cx: &mut App) {
    cx.set_global(backdrop);
}

pub fn backdrop(cx: &App) -> Backdrop {
    cx.try_global::<Backdrop>().copied().unwrap_or_default()
}

/// Fills and lines for the current theme and backdrop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    /// The window sheet. Translucent over a translucent backdrop.
    pub sheet: Hsla,
    /// Toolbar, list, grid, bottom bar, file-ops bar. Faintly translucent over a
    /// translucent backdrop, so text on it keeps its contrast.
    pub content: Hsla,
    /// Active tab pill, active toggle, thumbnail card. Always opaque.
    pub raised: Hsla,
    /// Overlays, issue lists, banners. Always opaque.
    pub floating: Hsla,
    /// 1px separators.
    pub hairline: Hsla,
    /// 1px outer ring of raised and floating surfaces.
    pub edge: Hsla,
    /// 1px lit inner edge.
    pub specular: Hsla,
    /// Dim layer behind an overlay.
    pub scrim: Hsla,
    /// A tint, so it reads on the sheet, the content well and raised pills alike.
    pub hover: Hsla,
    pub selected: Hsla,
    /// Ring of a selected row. Close to the fill, so stacked selected rows read
    /// as one block instead of a ladder of outlines.
    pub selected_edge: Hsla,
    /// Cursor ring, active-panel indicator, usage bars.
    pub accent: Hsla,
}

/// The fixed colours of one appearance, as `0xRRGGBB`.
struct Ramp {
    sheet: u32,
    content: u32,
    raised: u32,
    floating: u32,
    hairline: u32,
    /// Ink of the hover tint.
    tint: u32,
    accent: u32,
}

const DARK: Ramp = Ramp {
    sheet: 0x15171a,
    content: 0x1a1d21,
    raised: 0x22262c,
    floating: 0x252a31,
    hairline: 0x2b3038,
    tint: 0xc9d4e3,
    accent: 0x0ea5e9,
};

const LIGHT: Ramp = Ramp {
    sheet: 0xe9edf2,
    content: 0xfbfcfd,
    raised: 0xffffff,
    floating: 0xf2f5f8,
    hairline: 0xd5dbe3,
    tint: 0x1c2733,
    accent: 0x0088cc,
};

fn solid(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Glass {
    pub fn of(cx: &App) -> Self {
        let theme = cx.theme();
        let dark = theme.is_dark();
        let ramp = if dark { DARK } else { LIGHT };
        // How much of each fill survives over a translucent backdrop. The sheet
        // alphas trade contrast for glass: over a white desktop with no blur,
        // muted labels on the dark sheet fall below WCAG AA (4.5:1).
        let (sheet_alpha, content_alpha) = match (backdrop(cx), dark) {
            (Backdrop::Opaque, _) => (1.0, 1.0),
            (Backdrop::Translucent, true) => (0.72, 0.86),
            (Backdrop::Translucent, false) => (0.78, 0.90),
        };
        let accent = solid(ramp.accent);
        Self {
            sheet: solid(ramp.sheet).alpha(sheet_alpha),
            content: solid(ramp.content).alpha(content_alpha),
            raised: solid(ramp.raised),
            floating: solid(ramp.floating),
            hairline: solid(ramp.hairline),
            edge: theme.foreground.alpha(if dark { 0.14 } else { 0.10 }),
            specular: if dark {
                theme.foreground.alpha(0.08)
            } else {
                solid(ramp.raised).alpha(0.80)
            },
            scrim: theme.overlay.alpha(if dark { 0.32 } else { 0.16 }),
            hover: solid(ramp.tint).alpha(if dark { 0.08 } else { 0.06 }),
            selected: accent.alpha(if dark { 0.28 } else { 0.16 }),
            selected_edge: accent.alpha(if dark { 0.20 } else { 0.24 }),
            accent,
        }
    }
}

fn ink(cx: &App, dark: f32, light: f32) -> Hsla {
    black().alpha(if cx.theme().is_dark() { dark } else { light })
}

/// Lit top edge, hairline ring and a short drop.
pub fn raised_shadow(cx: &App) -> Vec<BoxShadow> {
    let glass = Glass::of(cx);
    vec![
        BoxShadow::new(px(0.), px(1.), glass.specular).inset(),
        BoxShadow::new(px(0.), px(0.), glass.edge).spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(1.), ink(cx, 0.45, 0.10)).blur_radius(px(1.)),
    ]
}

/// Hairline ring and a two-layer drop for surfaces floating over content.
pub fn floating_shadow(cx: &App) -> Vec<BoxShadow> {
    let glass = Glass::of(cx);
    vec![
        BoxShadow::new(px(0.), px(0.), glass.edge).spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(4.), ink(cx, 0.40, 0.10))
            .blur_radius(px(3.))
            .spread_radius(px(-1.)),
        BoxShadow::new(px(0.), px(12.), ink(cx, 0.45, 0.14))
            .blur_radius(px(12.))
            .spread_radius(px(-4.)),
    ]
}

/// The lift a grid tile gets under the pointer.
pub fn lift_shadow(cx: &App) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(2.), ink(cx, 0.40, 0.12))
            .blur_radius(px(3.))
            .spread_radius(px(-1.)),
    ]
}

pub trait GlassStyled: Styled + Sized {
    /// Solid raised fill with a lit top edge. Callers keep their own radius.
    fn glass_raised(self, cx: &App) -> Self {
        self.bg(Glass::of(cx).raised).shadow(raised_shadow(cx))
    }

    /// Solid floating fill with a ring and a deep shadow. Callers keep their own radius.
    fn glass_floating(self, cx: &App) -> Self {
        self.bg(Glass::of(cx).floating).shadow(floating_shadow(cx))
    }
}

impl<T: Styled + Sized> GlassStyled for T {}
