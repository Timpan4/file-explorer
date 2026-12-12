//! The benchmark runs on a single GPUI display. Confirm the first renderer
//! submission for the requested surface, before any callback-only retries.
use std::cell::Cell;

thread_local! {
    static DRAW: Cell<Option<(u32, Option<bool>)>> = const { Cell::new(None) };
}

pub fn arm(surface: u32) {
    assert!(
        DRAW.replace(Some((surface, None))).is_none(),
        "unconsumed draw"
    );
}

pub(super) fn record(surface: u32, submitted: bool) {
    if DRAW.get() == Some((surface, None)) {
        DRAW.set(Some((surface, Some(submitted))));
    }
}

pub fn take_success() -> bool {
    matches!(DRAW.take(), Some((_, Some(true))))
}

#[test]
fn retries_and_other_windows_cannot_mask_a_failed_draw() {
    arm(3);
    record(4, true);
    assert!(!take_success());
    arm(3);
    record(3, false);
    record(3, true);
    assert!(!take_success());
    arm(3);
    record(3, true);
    assert!(take_success());
    assert!(!take_success());
}
