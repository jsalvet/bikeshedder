//! Timing shared by everything in the UI that moves.
//!
//! A [`Tween`] works out its place from the clock rather than by counting frames, so a motion
//! takes equally long at any refresh rate. Whoever draws it asks for the next frame.
//! The clock is the app's ([`now`]), which tests step by hand.

use gpui::{App, Window};
use std::ops::{Add, Mul, Sub};
use std::time::{Duration, Instant};

/// The time motions go by: the real one, or the test's own in tests.
pub fn now(cx: &App) -> Instant {
    let now = cx.background_executor().now();
    // `BIKESHEDDER_SLOWMO=<n>` (feature `dev`): motions run n times slower, to film them.
    #[cfg(feature = "dev")]
    if let Some(n) = std::env::var("BIKESHEDDER_SLOWMO")
        .ok()
        .and_then(|n| n.parse::<f64>().ok())
    {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let start = *START.get_or_init(|| now);
        return start + (now - start).div_f64(n);
    }
    now
}

#[derive(Clone, Copy)]
pub enum Ease {
    /// Slow at both ends. Symmetric, so a reversed motion picks up where it was.
    InOut,
    /// Fast start, gentle stop.
    Out,
}

/// One motion from start to end.
#[derive(Clone, Copy)]
pub struct Tween {
    start: Instant,
    duration: Duration,
    ease: Ease,
}

impl Tween {
    pub fn new(start: Instant, duration: Duration, ease: Ease) -> Self {
        Self {
            start,
            duration,
            ease,
        }
    }

    /// How much of its time has passed, 0 to 1.
    fn progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32())
            .min(1.)
    }

    /// How far along it is, eased, 0 to 1.
    pub fn at(&self, now: Instant) -> f32 {
        let t = self.progress(now);
        match self.ease {
            Ease::InOut => t * t * (3. - 2. * t),
            Ease::Out => 1. - (1. - t).powi(3),
        }
    }

    pub fn done(&self, now: Instant) -> bool {
        self.progress(now) >= 1.
    }

    /// The same motion turned back at `now`: it has as long to go as it has already run.
    pub fn reversed(&self, now: Instant) -> Self {
        Self {
            start: now - self.duration.mul_f32(1. - self.progress(now)),
            ..*self
        }
    }
}

/// The value `e` (0 to 1) of the way between two.
pub fn mix<T: Copy + Add<Output = T> + Sub<Output = T> + Mul<f32, Output = T>>(
    from: T,
    to: T,
    e: f32,
) -> T {
    from + (to - from) * e
}

/// When each frame of a motion was drawn, printed at its end under `BIKESHEDDER_SLIDE_LOG=1`.
/// Does nothing without the `dev` feature.
#[derive(Default)]
pub struct Frames {
    #[cfg(feature = "dev")]
    at: Vec<Instant>,
}

#[cfg(feature = "dev")]
impl Frames {
    pub fn tick(&mut self, now: Instant) {
        self.at.push(now);
    }

    pub fn report(&self, what: &str, tween: &Tween, now: Instant, window: &Window, cx: &App) {
        if std::env::var_os("BIKESHEDDER_SLIDE_LOG").is_none() {
            return;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        let mut gaps: Vec<f64> = self.at.windows(2).map(|w| ms(w[1] - w[0])).collect();
        gaps.sort_by(f64::total_cmp);
        eprintln!(
            "[slide] {what}: {} frames in {:.0} ms, median gap {:.2} ms (display refreshes every {:.2} ms), longest {:.2} ms",
            self.at.len(),
            ms(now - tween.start),
            gaps.get(gaps.len() / 2).copied().unwrap_or(0.),
            window.refresh_interval(cx).map_or(0., ms),
            gaps.last().copied().unwrap_or(0.),
        );
    }
}

#[cfg(not(feature = "dev"))]
impl Frames {
    pub fn tick(&mut self, _: Instant) {}
    pub fn report(&self, _: &str, _: &Tween, _: Instant, _: &Window, _: &App) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_millis(200);

    #[test]
    fn a_tween_runs_from_0_to_1_and_stays_there() {
        let start = Instant::now();
        for ease in [Ease::InOut, Ease::Out] {
            let t = Tween::new(start, LONG, ease);
            assert_eq!(t.at(start), 0.);
            assert!(t.at(start + LONG / 4) < t.at(start + LONG / 2));
            assert!(!t.done(start + LONG / 2));
            assert_eq!(t.at(start + LONG), 1.);
            assert!(t.done(start + LONG * 2) && t.at(start + LONG * 2) == 1.);
        }
    }

    #[test]
    fn a_reversed_tween_carries_on_from_where_it_was() {
        let start = Instant::now();
        let t = Tween::new(start, LONG, Ease::InOut);
        let now = start + LONG / 4;
        let back = t.reversed(now);
        assert!((back.at(now) - (1. - t.at(now))).abs() < 1e-4);
        assert!(!back.done(now + LONG / 5) && back.done(now + LONG / 4 + Duration::from_millis(1)));
    }

    #[test]
    fn mix_goes_between_two_values() {
        assert_eq!(mix(10., 20., 0.), 10.);
        assert_eq!(mix(10., 20., 0.5), 15.);
        assert_eq!(mix(20., 10., 1.), 10.);
    }
}
