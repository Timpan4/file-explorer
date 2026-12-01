//! Motion for the live window.
//!
//! Off until `enable` runs, which only `main.rs` does. Test and offscreen windows
//! deliver no frames on their own, so an animation there would stay on its first
//! frame. With motion off every helper returns the settled element or value.

use gpui_kit::base::{Interpolate, Transition, TransitionId, transition};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, Global, IntoElement, Styled, Window,
    rems,
};
use std::time::Duration;

struct MotionEnabled;

impl Global for MotionEnabled {}

pub fn enable(cx: &mut App) {
    cx.set_global(MotionEnabled);
}

pub fn enabled(cx: &App) -> bool {
    cx.has_global::<MotionEnabled>() && !cx.reduce_motion()
}

/// Durations come from the theme's motion tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// `duration_fast`: overlays, tabs, indicators, bars.
    Fast,
    /// `duration_normal`: docks.
    Normal,
}

fn duration(speed: Speed, cx: &App) -> Duration {
    let motion = &cx.theme().motion;
    match speed {
        Speed::Fast => motion.duration_fast,
        Speed::Normal => motion.duration_normal,
    }
}

/// How an element arrives. Every kind fades in; all but `Fade` also slide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enter {
    Fade,
    /// Down from above by `distance_medium`: overlays.
    Drop,
    /// Up from below by `distance_short`: bottom bars.
    Rise,
    FromLeft,
    FromRight,
}

/// Plays once when `element` first renders under `id`. The slide is a relative
/// inset, so siblings do not move. Returns `element` unchanged while motion is off.
pub fn enter<E>(
    element: E,
    id: impl Into<ElementId>,
    enter: Enter,
    speed: Speed,
    cx: &App,
) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    let duration = duration(speed, cx);
    // GPUI divides elapsed time by the duration, so a zero duration has no frames to play.
    if !enabled(cx) || duration.is_zero() {
        return element.into_any_element();
    }
    let motion = &cx.theme().motion;
    let easing = motion.easing_enter.clone();
    let (dx, dy) = match enter {
        Enter::Fade => (0.0, 0.0),
        Enter::Drop => (0.0, -motion.distance_medium.0),
        Enter::Rise => (0.0, motion.distance_short.0),
        Enter::FromLeft => (-motion.distance_medium.0, 0.0),
        Enter::FromRight => (motion.distance_medium.0, 0.0),
    };
    // A sampled curve can end a rounding error short of 1, which would leave the
    // element a fraction of a pixel off and slightly transparent for good.
    let animation = Animation::new(duration)
        .with_easing(move |t| if t >= 1.0 { 1.0 } else { easing.sample(t) });
    element
        .with_animation(id, animation, move |element, t| {
            if t >= 1.0 {
                // Settled: the same element motion-off callers get.
                return element;
            }
            let element = element.opacity(t.clamp(0.0, 1.0));
            if enter == Enter::Fade {
                element
            } else {
                let rest = 1.0 - t;
                element.left(rems(dx * rest)).top(rems(dy * rest))
            }
        })
        .into_any_element()
}

/// A CSS-like transition toward `target`. The first sample adopts the target, so
/// nothing animates on mount. Returns `target` while motion is off.
pub fn value<T>(
    id: impl Into<TransitionId>,
    target: T,
    speed: Speed,
    window: &mut Window,
    cx: &mut App,
) -> T
where
    T: Interpolate + PartialEq + 'static,
{
    if !enabled(cx) {
        return target;
    }
    let policy =
        Transition::new(duration(speed, cx)).easing(cx.theme().motion.easing_enter.clone());
    transition(id, target, policy, window, cx)
}
