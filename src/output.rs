//! What actions are allowed to *do*.
//!
//! `Output` only collects intent (move the mouse, scroll, press/release a key).
//! It owns no devices, so actions can be unit-tested without hardware. Once per
//! tick the main loop drains it and sends the result to the virtual devices.
//!
//! To give actions a new capability, add a method here and teach `Sink`
//! (in main.rs) how to send it.

use evdev::KeyCode;
use std::collections::BTreeSet;

/// High-resolution wheel units per notch (kernel convention).
const WHEEL_UNITS_PER_NOTCH: f32 = 120.0;

#[derive(Default)]
pub struct Output {
    mouse_x: f32,
    mouse_y: f32,
    wheel_hi: f32,
    wheel_units_pending: i32,
    keys: Vec<(KeyCode, bool)>,
    held: BTreeSet<u16>,
}

/// Whole-number result of one tick, ready to be sent to the kernel.
#[derive(Debug, Default, PartialEq)]
pub struct Drained {
    pub dx: i32,
    pub dy: i32,
    /// REL_WHEEL_HI_RES units.
    pub wheel_hi: i32,
    /// REL_WHEEL notches (derived from the hi-res units).
    pub wheel: i32,
    /// (key, pressed) transitions, in order.
    pub keys: Vec<(KeyCode, bool)>,
}

impl Output {
    /// Move the pointer by a (possibly fractional) number of pixels.
    /// Fractions are carried over to the next tick, so slow movement stays smooth.
    pub fn mouse_move(&mut self, dx: f32, dy: f32) {
        self.mouse_x += dx;
        self.mouse_y += dy;
    }

    /// Scroll by a (possibly fractional) number of notches. Positive = up.
    pub fn scroll(&mut self, notches: f32) {
        self.wheel_hi += notches * WHEEL_UNITS_PER_NOTCH;
    }

    /// Press or release a key or mouse button. Repeated calls with the same
    /// state are ignored, so actions can call this every tick.
    pub fn key(&mut self, key: KeyCode, down: bool) {
        let changed = if down { self.held.insert(key.code()) } else { self.held.remove(&key.code()) };
        if changed {
            self.keys.push((key, down));
        }
    }

    /// Release everything currently held. Used on toggle-off and shutdown.
    pub fn release_all(&mut self) {
        let held: Vec<u16> = self.held.iter().copied().collect();
        for code in held {
            self.key(KeyCode::new(code), false);
        }
    }

    /// Take everything queued this tick, keeping fractional remainders.
    pub fn drain(&mut self) -> Drained {
        let dx = self.mouse_x.trunc() as i32;
        let dy = self.mouse_y.trunc() as i32;
        self.mouse_x -= dx as f32;
        self.mouse_y -= dy as f32;

        let wheel_hi = self.wheel_hi.trunc() as i32;
        self.wheel_hi -= wheel_hi as f32;
        self.wheel_units_pending += wheel_hi;
        let wheel = self.wheel_units_pending / WHEEL_UNITS_PER_NOTCH as i32;
        self.wheel_units_pending -= wheel * WHEEL_UNITS_PER_NOTCH as i32;

        Drained { dx, dy, wheel_hi, wheel, keys: std::mem::take(&mut self.keys) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_movement_accumulates() {
        let mut o = Output::default();
        let mut total = 0;
        for _ in 0..10 {
            o.mouse_move(0.3, 0.0);
            total += o.drain().dx;
        }
        assert_eq!(total, 3);
    }

    #[test]
    fn negative_movement_truncates_toward_zero() {
        let mut o = Output::default();
        o.mouse_move(-1.6, 0.0);
        assert_eq!(o.drain().dx, -1);
        o.mouse_move(-0.5, 0.0); // remainder -0.6 + -0.5 = -1.1
        assert_eq!(o.drain().dx, -1);
    }

    #[test]
    fn key_transitions_are_deduplicated() {
        let mut o = Output::default();
        o.key(KeyCode::KEY_A, true);
        o.key(KeyCode::KEY_A, true);
        o.key(KeyCode::KEY_A, false);
        o.key(KeyCode::KEY_A, false);
        assert_eq!(o.drain().keys, vec![(KeyCode::KEY_A, true), (KeyCode::KEY_A, false)]);
    }

    #[test]
    fn release_all_releases_held_keys() {
        let mut o = Output::default();
        o.key(KeyCode::KEY_A, true);
        o.key(KeyCode::BTN_LEFT, true);
        o.drain();
        o.release_all();
        let d = o.drain();
        assert_eq!(d.keys.len(), 2);
        assert!(d.keys.iter().all(|(_, down)| !down));
        o.release_all();
        assert!(o.drain().keys.is_empty());
    }

    #[test]
    fn scroll_reports_hi_res_and_whole_notches() {
        let mut o = Output::default();
        o.scroll(0.5);
        let d = o.drain();
        assert_eq!((d.wheel_hi, d.wheel), (60, 0));
        o.scroll(0.5);
        let d = o.drain();
        assert_eq!((d.wheel_hi, d.wheel), (60, 1));
    }
}
