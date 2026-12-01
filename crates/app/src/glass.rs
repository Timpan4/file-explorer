//! Surface tokens for the window chrome.
//!
//! One sheet lies behind the sidebar, the tab strips and the docks. Content is
//! opaque on top of it, and raised or floating surfaces are opaque with a lit edge.
//! The sheet is translucent only after `set_backdrop` declares the window
//! translucent, which `main.rs` does. Tests and offscreen screenshots get solid
//! colours unless they set the backdrop themselves.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, BoxShadow, Global, Hsla, Styled, black, px};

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
    /// The window sheet. The only token that may be translucent.
    pub sheet: Hsla,
    /// Toolbar, list, grid, bottom bar, file-ops bar.
    pub content: Hsla,
    /// Active tab pill, active toggle, thumbnail card.
    pub raised: Hsla,
    /// Overlays, issue lists, banners.
    pub floating: Hsla,
    /// 1px separators.
    pub hairline: Hsla,
    /// 1px outer ring of raised and floating surfaces.
    pub edge: Hsla,
    /// 1px lit inner edge.
    pub specular: Hsla,
    /// Dim layer behind an overlay.
    pub scrim: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub selected_edge: Hsla,
    /// Cursor ring and active-panel indicator.
    pub accent: Hsla,
}

impl Glass {
    pub fn of(cx: &App) -> Self {
        let theme = cx.theme();
        let dark = theme.is_dark();
        let sheet = match backdrop(cx) {
            Backdrop::Opaque => theme.tab_bar,
            // Set for a compositor without blur, where the desktop shows through
            // sharp. Over a white desktop the dark sheet keeps muted labels above
            // WCAG AA (4.5:1). Light muted labels are below that on the solid sheet
            // already, so the light sheet gives up less.
            Backdrop::Translucent => theme.tab_bar.alpha(if dark { 0.86 } else { 0.94 }),
        };
        Self {
            sheet,
            content: theme.background,
            raised: if dark {
                theme.tab_bar.blend(theme.foreground.opacity(0.08))
            } else {
                theme.background
            },
            floating: theme.popover.blend(theme.muted_foreground.opacity(0.10)),
            hairline: theme.border,
            edge: theme.foreground.alpha(if dark { 0.14 } else { 0.10 }),
            specular: if dark {
                theme.foreground.alpha(0.08)
            } else {
                theme.background.alpha(0.80)
            },
            scrim: theme.overlay.alpha(if dark { 0.32 } else { 0.16 }),
            hover: theme.list_hover,
            selected: theme.blue.opacity(if dark { 0.35 } else { 0.18 }),
            selected_edge: theme.blue.opacity(0.55),
            accent: theme.blue,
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
