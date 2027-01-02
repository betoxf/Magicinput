//! Deterministic desktop for paired-core tests. Never post test events to the real OS.

use std::cell::{Cell, RefCell};
use super::{Button, LocalEvent, Rect};
pub use crate::platform::{clipboard, core};

thread_local! {
    static EVENTS: RefCell<Vec<LocalEvent>> = const { RefCell::new(Vec::new()) };
    static ASLEEP: Cell<bool> = const { Cell::new(false) };
    static LAST_GRAB_END: Cell<Option<(f64, f64, bool)>> = const { Cell::new(None) };
}

pub fn last_grab_end() -> Option<(f64, f64, bool)> {
    LAST_GRAB_END.get()
}

/// While asleep the OS reports no displays at all.
pub fn sleep_displays(asleep: bool) {
    ASLEEP.set(asleep);
}
pub fn displays_asleep() -> bool { ASLEEP.get() }

pub fn events() -> Vec<LocalEvent> {
    EVENTS.take()
}

pub fn note_press() {}
pub fn dragging_files() -> bool { false }
pub fn cursor_position() -> (f64, f64) { (125.0, 250.0) }
pub fn pointer_scale() -> f64 { 1.0 }
pub fn displays() -> Vec<Rect> {
    if displays_asleep() { vec![] } else { vec![Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 }] }
}
pub use displays as logical_displays;
pub fn grab_begin() {}
pub fn grab_end(x: f64, y: f64, wake: bool) {
    LAST_GRAB_END.set(Some((x, y, wake)));
}
pub fn warp(_: f64, _: f64) {}

pub fn inject_move(x: f64, y: f64, dx: f64, dy: f64) -> bool {
    EVENTS.with_borrow_mut(|v| v.push(LocalEvent::Move { x, y, dx, dy }));
    true
}
pub fn inject_button(button: Button, down: bool, _: f64, _: f64) {
    EVENTS.with_borrow_mut(|v| v.push(LocalEvent::Button { button, down }));
}
pub fn inject_key(hid: u16, down: bool) {
    EVENTS.with_borrow_mut(|v| v.push(LocalEvent::Key { hid, down }));
}
pub fn inject_wheel(dx: f64, dy: f64) {
    EVENTS.with_borrow_mut(|v| v.push(LocalEvent::Wheel { dx, dy }));
}
