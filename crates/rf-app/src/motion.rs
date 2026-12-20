//! The motion language: durations, curves and the one gate every new animation goes through.
//!
//! Numbers here are the tokens of the animation plan (§3). Existing hand-tuned animations (sidebar rail peek,
//! the new-tab growth, switches, menu highlight capsule) keep their own values.
#![allow(dead_code)]

use std::time::Duration;

use gpui_kit::*;

/// Check marks, arrow rotation, icon swaps.
pub const MICRO: Duration = Duration::from_millis(120);
/// Menus, popups, Quick Look overlay, thumbnail cross-fade.
pub const SHORT: Duration = Duration::from_millis(140);
/// Dialogs, settings pages, panel content.
pub const MEDIUM: Duration = Duration::from_millis(160);
/// Cards, toasts, larger structural changes.
pub const LONG: Duration = Duration::from_millis(220);
/// Content fade when the folder or the view changes.
pub const SWAP: Duration = Duration::from_millis(110);
/// Exit: about 65% of the matching entrance.
pub const EXIT_SHORT: Duration = Duration::from_millis(90);
pub const EXIT_MEDIUM: Duration = Duration::from_millis(120);
/// Movement limits: an entrance never moves more than SHIFT.
pub const NUDGE: f32 = 4.0;
pub const SHIFT: f32 = 6.0;

/// Whether new animations play: Settings → Animations, and under "System" also the OS "Reduce Motion" setting.
/// When this is false callers must not wrap elements in `with_animation` at all (they render the end state).
pub fn on() -> bool {
    crate::settings::animations()
}

/// Pushes the animation state into GPUI, whose built-in `with_animation` elements obey `reduce_motion` and would otherwise
/// keep the value they were given when the first tab opened. Call after any change of the setting or of the OS state.
pub fn sync(cx: &mut App) {
    cx.set_reduce_motion(!on());
}

/// Re-reads the OS "Reduce Motion" setting (main thread only) and syncs GPUI if it changed. Call on startup and whenever a
/// window becomes active; never per frame. Returns whether animations are on now.
pub fn refresh_system(cx: &mut App) -> bool {
    crate::settings::set_system_reduce_motion(crate::settings::read_system_reduce_motion());
    sync(cx);
    on()
}

/// Exit curve: ease-in cubic.
pub fn ease_in(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Entrance animation: ease-out quint over `d`.
pub fn enter(d: Duration) -> Animation {
    Animation::new(d).with_easing(ease_out_quint())
}

/// Exit animation: ease-in cubic over `d`.
pub fn exit(d: Duration) -> Animation {
    Animation::new(d).with_easing(ease_in)
}

/// R4: true while an event that happened `age` ago is still worth animating.
pub fn fresh(age: Duration, window: Duration) -> bool {
    age < window
}

/// An overlay that stays mounted while it plays its exit. Pure state; the caller schedules the timer.
///
/// `set` is called with the business state every time the owning view renders or changes. While `leaving()` the view
/// still draws the overlay (content snapshot, no listeners). When the exit timer fires it calls `finish(serial)`;
/// if the overlay was shown again meanwhile (or hidden again with a newer serial) that call is ignored.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Presence {
    shown: bool,
    leaving: bool,
    serial: u64,
}

impl Presence {
    /// Tell it whether the overlay should be visible. Returns `Some(serial)` when the caller must schedule `finish(serial)`
    /// after the exit duration. With `animate` false the overlay unmounts at once and nothing has to be scheduled.
    pub fn set(&mut self, shown: bool, animate: bool) -> Option<u64> {
        if shown {
            if self.shown && !self.leaving {
                return None; // already shown: nothing changes (the running entrance is not restarted)
            }
            self.shown = true;
            self.leaving = false;
            if !animate {
                // shown at once without an entrance; any pending exit timer is invalidated by the serial bump below
                // only when one was running
            }
            self.serial = self.serial.wrapping_add(1);
            return None;
        }
        if !self.shown {
            // hidden already (either unmounted or in the middle of its exit: the exit is not restarted)
            return None;
        }
        self.shown = false;
        self.serial = self.serial.wrapping_add(1);
        if animate {
            self.leaving = true;
            Some(self.serial)
        } else {
            self.leaving = false;
            None
        }
    }

    /// The exit timer fired. Unmounts unless the overlay was shown again meanwhile. Returns whether the caller should notify
    /// its view (the overlay has to be dropped from the tree).
    pub fn finish(&mut self, serial: u64) -> bool {
        if self.leaving && self.serial == serial {
            self.leaving = false;
            self.serial = self.serial.wrapping_add(1);
            true
        } else {
            false
        }
    }

    /// Whether the overlay has to be drawn (shown or playing its exit).
    pub fn mounted(&self) -> bool {
        self.shown || self.leaving
    }

    pub fn leaving(&self) -> bool {
        self.leaving
    }

    /// Use in animation ids (R3): changes on every show and every hide, so one event plays once.
    pub fn serial(&self) -> u64 {
        self.serial
    }
}

#[cfg(test)]
mod tests {
    // Named imports, not `use super::*`: the glob would bring gpui_kit's own `test` macro into scope and shadow `#[test]`.
    use super::{
        EXIT_MEDIUM, EXIT_SHORT, LONG, MEDIUM, MICRO, NUDGE, Presence, SHIFT, SHORT, SWAP, Duration, ease_in, ease_out_quint,
        enter, exit, fresh, lerp,
    };

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn ease_in_is_a_cubic_from_0_to_1() {
        assert_eq!(ease_in(0.0), 0.0);
        assert_eq!(ease_in(1.0), 1.0);
        assert!(near(ease_in(0.5), 0.125));
        assert_eq!(ease_in(-1.0), 0.0);
        assert_eq!(ease_in(2.0), 1.0);
        let mut last = 0.0;
        for i in 0..=20 {
            let v = ease_in(i as f32 / 20.0);
            assert!(v >= last);
            last = v;
        }
    }

    #[test]
    fn lerp_interpolates_and_clamps_nothing() {
        assert_eq!(lerp(10.0, 20.0, 0.0), 10.0);
        assert_eq!(lerp(10.0, 20.0, 1.0), 20.0);
        assert_eq!(lerp(10.0, 20.0, 0.5), 15.0);
    }

    #[test]
    fn curves_and_durations_are_the_tokens_of_the_plan() {
        assert_eq!(MICRO, Duration::from_millis(120));
        assert_eq!(SHORT, Duration::from_millis(140));
        assert_eq!(MEDIUM, Duration::from_millis(160));
        assert_eq!(LONG, Duration::from_millis(220));
        assert_eq!(SWAP, Duration::from_millis(110));
        assert_eq!(EXIT_SHORT, Duration::from_millis(90));
        assert_eq!(EXIT_MEDIUM, Duration::from_millis(120));
        assert_eq!(NUDGE, 4.0);
        assert_eq!(SHIFT, 6.0);
        assert!(EXIT_SHORT < MICRO && EXIT_MEDIUM < SHORT, "exits are faster than entrances");
        assert!(enter(SHORT).oneshot && exit(EXIT_SHORT).oneshot);
        // exit is the reverse of enter: ease-in starts slower than linear, ease-out faster
        assert!(ease_in(0.25) < 0.25);
        assert!(ease_out_quint()(0.25) > 0.25);
    }

    #[test]
    fn freshness_is_strictly_inside_the_window() {
        assert!(fresh(Duration::from_millis(0), Duration::from_millis(250)));
        assert!(fresh(Duration::from_millis(249), Duration::from_millis(250)));
        assert!(!fresh(Duration::from_millis(250), Duration::from_millis(250)));
        assert!(!fresh(Duration::from_millis(251), Duration::from_millis(250)));
    }

    #[test]
    fn presence_shows_at_once_and_stays_hidden_until_hidden() {
        let mut p = Presence::default();
        assert!(!p.mounted() && !p.leaving());
        // hidden -> shown: mounts at once, no timer, no exit pending
        assert_eq!(p.set(true, true), None);
        assert!(p.mounted() && !p.leaving());
        // repeated set(true) changes nothing (the entrance is not restarted)
        let s = p.serial();
        assert_eq!(p.set(true, true), None);
        assert_eq!(p.serial(), s);
        // set(false) while hidden: nothing
        let mut q = Presence::default();
        assert_eq!(q.set(false, true), None);
        assert!(!q.mounted());
    }

    #[test]
    fn presence_hide_with_animation_schedules_one_exit_and_finish_unmounts() {
        let mut p = Presence::default();
        p.set(true, true);
        let serial = p.set(false, true).expect("an exit timer is needed");
        assert!(p.mounted() && p.leaving(), "it stays mounted while leaving");
        // hiding again while leaving does not restart the exit
        assert_eq!(p.set(false, true), None);
        assert_eq!(p.serial(), serial);
        // the timer fires
        assert!(p.finish(serial));
        assert!(!p.mounted() && !p.leaving());
        // a stale timer does nothing
        assert!(!p.finish(serial));
        assert!(!p.mounted());
    }

    #[test]
    fn presence_hidden_without_animation_unmounts_at_once() {
        let mut p = Presence::default();
        p.set(true, true);
        assert_eq!(p.set(false, false), None);
        assert!(!p.mounted() && !p.leaving());
        // with animations off it also shows without anything to wait for
        assert_eq!(p.set(true, false), None);
        assert!(p.mounted() && !p.leaving());
    }

    #[test]
    fn presence_shown_again_during_the_exit_is_not_unmounted_by_the_old_timer() {
        let mut p = Presence::default();
        p.set(true, true);
        let old = p.set(false, true).unwrap();
        // shown again before the timer fires
        assert_eq!(p.set(true, true), None);
        assert!(p.mounted() && !p.leaving());
        assert_ne!(p.serial(), old, "a new serial so the re-entrance plays");
        assert!(!p.finish(old), "the old timer is void");
        assert!(p.mounted() && !p.leaving());
        // and a new hide schedules a new exit
        let next = p.set(false, true).unwrap();
        assert_ne!(next, old);
        assert!(p.finish(next));
        assert!(!p.mounted());
    }

    #[test]
    fn presence_serial_changes_on_every_show_and_hide() {
        let mut p = Presence::default();
        let mut seen = vec![p.serial()];
        p.set(true, true);
        seen.push(p.serial());
        let s = p.set(false, true).unwrap();
        seen.push(s);
        p.finish(s);
        seen.push(p.serial());
        p.set(true, true);
        seen.push(p.serial());
        for w in seen.windows(2) {
            assert_ne!(w[0], w[1]);
        }
    }
}
