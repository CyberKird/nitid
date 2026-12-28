//! Pace mode (K, PaceAuto.cs): Auto decides live whether frame generation must sit on the monitor's refreshes. With
//! independent flip (FreeSync works) any rate is shown evenly as it is, so the grid stays free (60/90/120 exactly). When
//! the desktop compositor takes the frames (an overlay on top, the stats window, notifications) the monitor stays at its
//! fixed refresh and 60 or 120 fps judder, so the grid moves onto whole refreshes (2 per frame at 144 Hz = 72 fps; every
//! refresh was measured too heavy). The signal is FgPresenter::latency: ~1 ms direct, ~9 ms composed.

use crate::settings::{PACE_AUTO, data_dir};
use crate::{pacer, util};

pub const ON: i32 = 1;
pub const NAMES: [&str; 3] = ["auto", "on", "off"];

pub struct PaceAuto {
    composed: bool,
    seen: f64,
    pending_since: f64,
    last_switch: f64,
}

impl PaceAuto {
    pub fn new() -> Self {
        Self { composed: false, seen: f64::NAN, pending_since: f64::NAN, last_switch: f64::NEG_INFINITY }
    }

    pub fn composed(&self) -> bool {
        self.composed
    }

    /// Lock or not for this mode and the latest latency (hysteresis; no data keeps the last decision)
    pub fn lock(&mut self, mode: i32, latency: f64) -> bool {
        if !latency.is_nan() {
            // Live the median moved between ~1.8 (direct) and ~5.8 ms within a second, and each switch restarts the frame
            // grid (felt as lag). So: wide band (direct under 3.5, composed over 6.5), the new state must hold 3 s, at
            // most one switch every 10 s.
            let first = self.seen.is_nan();
            self.seen = latency;
            let now = pacer::now();
            let want = if latency > 6.5 { true } else if latency < 3.5 { false } else { self.composed };
            if first {
                self.switch(want, now, latency, mode);
            } else if want == self.composed {
                self.pending_since = f64::NAN;
            } else {
                if self.pending_since.is_nan() {
                    self.pending_since = now;
                }
                if now - self.pending_since >= 3000.0 && now - self.last_switch >= 10000.0 {
                    self.switch(want, now, latency, mode);
                }
            }
        }
        mode == ON || (mode == PACE_AUTO && self.composed)
    }

    /// Logs changes only, so it can be checked without the stats window (which itself makes Windows compose the picture)
    fn switch(&mut self, want: bool, now: f64, latency: f64, mode: i32) {
        self.composed = want;
        self.last_switch = now;
        self.pending_since = f64::NAN;
        let state = if want { "composed" } else { "direct" };
        let mode = NAMES[mode.clamp(0, 2) as usize];
        util::append(&data_dir().join("pacing.log"), &format!("{}  {state}, {latency:.1} ms to screen, mode {mode}\r\n", util::date_time()));
    }

    pub fn note(&self, mode: i32) -> String {
        if mode == PACE_AUTO {
            let what = if self.seen.is_nan() {
                "measuring"
            } else if self.composed {
                "composed by Windows, on refreshes"
            } else {
                "direct (FreeSync), free rate"
            };
            let ms = if self.seen.is_nan() { String::new() } else { format!(", {:.1} ms to screen", self.seen) };
            return format!("pacing auto: {what}{ms}");
        }
        let seen = if self.seen.is_nan() {
            String::new()
        } else {
            format!(" ({}, {:.1} ms to screen)", if self.composed { "composed" } else { "direct" }, self.seen)
        };
        format!("pacing {}{seen}", NAMES[mode.clamp(0, 2) as usize])
    }
}
