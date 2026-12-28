//! Frame generation scheduler (capture thread, FgScheduler.cs). A 30 fps game on the 60 Hz signal arrives as A A B B; real
//! frames get the time they first arrived (capture clock). Output runs on a fixed grid of slots, 60, 90 or 120 per second,
//! and every slot shows the picture of the moment slot - D: a real frame when one falls on it, else an in-between frame at
//! t = (moment - A) / (B - A) made by the model from the real arrival times (so hitches like A A A B and a PS5 below 30 get
//! time-correct steps, not a fixed 1/2).
//!
//! Delay D = (33.3 - P) + L, P = slot period, L = time to make the first in-between frame (p90 + 1 ms, 4..15 ms). The hold
//! (33.3 - P) is what interpolation needs: B can only be shown after the in-betweens before it. Hold per output rate:
//!   60 fps: 16.7 ms + L    90 fps: 22.2 ms + L    120 fps: 25.0 ms + L    (pass-through and FG off: 0)
//! The grid is phase-locked to the real frames (at most 0.25 ms correction per slot, so present spacing stays even).
//! A short hitch costs only the frames it makes late. When the overload lasts (most of half a second, or some in every
//! second for three seconds), the rate drops one step (120 -> 90 -> 60) for 10 s; that never changes the saved setting.
//! Auto: the rate starts at 60 and climbs to 90 and 120 while the measured cost fits; each fallback doubles the wait before
//! the next climb (10, 20, 40 ... 160 s; back to 10 after a minute without one), so a borderline GPU does not flap.
//! Content that changes every tick for half a second is shown directly; anything slower or uneven (30 fps, 40-58 fps, hitches) goes
//! on the even grid with time-correct in-between frames, which is the smoothest a VRR screen can show it.

use super::presenter::{FgPresenter, Item};
use crate::render::RING;
use crate::util::date_time;
use crate::{display_clock, lat_log, pacer};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// What the scheduler drives: the renderer and the model, or the simulation of the self-test
pub trait FgHost {
    /// current sample -> newest real frame (ring slot cur_real) + its half copy for the model
    fn upload(&mut self);
    /// after upload: the newest pair is a scene cut (hold instead of blend)
    fn is_cut(&mut self) -> bool;
    /// model at t for (previous, newest) + warp into in-between slot `slot`
    fn generate(&mut self, t: f32, slot: usize);
    /// pass-through: draw and present the current sample now
    fn direct(&mut self);
    /// test mode: current sample is the reference for the next in-between frame
    fn truth(&mut self);
    /// test mode: queue PSNR of in-between slot and of real ring slot vs the reference
    fn score(&mut self, slot: usize, real: usize);
    /// (in-between, repeat) dB once the GPU is done
    fn read_score(&mut self) -> Option<(f64, f64)>;
    fn cur_real(&self) -> usize;
    /// test mode summary every 10 s
    fn log(&mut self, line: &str);
}

/// Interval of a 30 fps game
const SOURCE: f64 = 1000.0 / 30.0;
/// The most lag may grow to, ms
const LAG_MAX: f64 = 15.0;
/// Present this long before the refresh, so the compositor always picks it up for that one
const LEAD: f64 = 2.0;

/// Capture rate (samples a second, e.g. 59.94), 0 until measured; display_mode picks 119.88 or 120 Hz from it
static CAPTURE_HZ: AtomicU64 = AtomicU64::new(0);
pub fn capture_hz() -> f64 {
    f64::from_bits(CAPTURE_HZ.load(Ordering::Acquire))
}

#[derive(Clone, Copy)]
struct Real {
    id: i64,
    t: f64,
    ring: usize,
    cut: bool,
}

/// Counters since the last take_stats
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub generated: i32,
    pub late: i32,
    pub holds: i32,
    pub cuts: i32,
    pub skipped: i32,
    pub early_real: i32,
    /// real frame spacing: ~17, 33, 50 and 67+ ms
    pub gaps: [i32; 4],
}

/// Holds past the newest real frame, for the stats log: how far after it (ms) and whether the source looked steady
#[derive(Default)]
struct HoldNote {
    min: f64,
    max: f64,
    sum: f64,
    n: i32,
    steady: i32,
}

pub struct FgScheduler<H: FgHost> {
    pub host: H,
    pres: Arc<FgPresenter>,

    // settings (written by the owner)
    /// the user's choice: 60, 90 or 120
    pub rate: i32,
    /// 60 fps source treated as 30, dropped frames scored
    pub test_mode: bool,
    /// rate (up to `rate`) and pass-through decided from the content and the measured cost
    pub auto: bool,
    pub log_every_ms: f64,
    /// Display lock: slots sit on the compositor's refreshes, the period a whole number of refreshes nearest the chosen
    /// rate (144 Hz: 60 and 90 -> 72 fps, 120 -> 144), so every frame gets the same time on screen even without FreeSync
    pub display_lock: bool,
    /// automatic locking: at least 2 refreshes per frame on a fast monitor (over ~110 Hz). Every refresh (144 fps) was
    /// measured live at ~40 presents a second with gaps up to 120 ms on this GPU. (A refresh that already equals the rate,
    /// e.g. 120 Hz set by Match refresh, keeps one refresh per frame.)
    pub lock_min2: bool,
    /// Vblank align (monitor at a refresh matched to the capture, display_mode): the grid stays on the real frames (1 real,
    /// 3 made per 33 ms at 120 fps) and the delay is shifted by up to one refresh, once per run, so those slots also
    /// sit just before a refresh. Locked to the refreshes instead, the slots fell between real frames and all 120 frames a
    /// second were made by the model (gen 120 live): soft and odd-looking. The refresh matches the capture clock, so the
    /// phase holds.
    pub vblank_align: bool,
    extrapolate: bool,
    /// print late frames (FGDEBUG=1)
    debug: bool,

    frames: Vec<Real>,
    next_id: i64,
    next_slot: f64,
    phase_err: f64,
    /// the newest real frame already on screen
    shown_id: i64,
    mid_next: usize,

    // clocks
    last_sample: f64,
    tick: f64,
    /// smoothed sample clock (on_sample)
    pll: f64,
    /// mean distance of arrival intervals from the tick
    arr_jit: f64,
    real_gaps: VecDeque<f64>,
    cap_t0: f64,
    cap_sum: f64,
    cap_n: i32,

    // content
    recent: VecDeque<bool>,
    new_run: i32,
    /// last 2 s of samples: changed or not (content rate for Auto)
    window: VecDeque<bool>,
    pass_through: bool,

    // delay
    lag: f64,
    /// lag glides here at 0.1 ms per slot, so D never jumps (a jump would bend the motion and the timesteps)
    lag_target: f64,
    align_shift: f64,
    aligned: bool,
    aligned_at: f64,
    settle_until: f64,
    pub realigns: i32,

    // cost and rate
    /// a rate below the user's while falling back, 0 = the user's
    active: i32,
    need: Vec<f64>,
    gen_cost: Vec<f64>,
    up_cost: Vec<f64>,
    /// the lag the tightest in-between frame of this pair needed
    pair_need: f64,
    /// upload and model time of this pair, and whether one of its frames was given up as too late
    pair_work: f64,
    pair_missed: bool,
    /// the last 750 ms of pairs: (when, more work than the GPU could do in time)
    load: VecDeque<(f64, bool)>,
    /// lag wanted in each of the last three seconds
    wants: VecDeque<f64>,
    /// seconds in a row with late frames that more lag cannot cure
    strained: i32,
    gen_avg: f64,
    late_win: i32,
    cooldown_until: f64,
    retune_at: f64,
    backoff: f64,
    last_fallback: f64,
    last_climb: f64,
    quick_falls: i32,
    pub fallbacks: i32,
    pub fallback_note: String,
    pub auto_note: String,

    counts: Counts,
    holds: HoldNote,

    // test mode: every other frame is the one to guess; score of the last 10 s and of the whole run
    parity: bool,
    truth_t: f64,
    log_at: f64,
    window_score: Scores,
    all_score: Scores,
    score_late: i32,
}

#[derive(Default)]
struct Scores {
    made: f64,
    repeat: f64,
    min: f64,
    n: i32,
}

impl Scores {
    fn add(&mut self, made: f64, repeat: f64) {
        self.min = if self.n == 0 { made } else { self.min.min(made) };
        self.made += made;
        self.repeat += repeat;
        self.n += 1;
    }
    fn avg(&self) -> (f64, f64) {
        let n = self.n.max(1) as f64;
        (self.made / n, self.repeat / n)
    }
}

fn p90(l: &[f64]) -> f64 {
    let mut a = l.to_vec();
    a.sort_by(f64::total_cmp);
    if a.is_empty() { 0.0 } else { a[(a.len() as f64 * 0.9) as usize] }
}

/// Can rate r keep up: only what depends on the rate. The later in-between frames of a pair must not need more lag than the
/// first one (the first one needs u + c at any rate, so a slow first frame is no reason to drop), and one source interval of
/// work must fit in 33.3 ms. margin: extra headroom asked before stepping up (Auto), so a rate is only tried with room to
/// spare.
fn fits(r: i32, u: f64, c: f64, margin: f64) -> bool {
    let p = 1000.0 / r as f64;
    let mids = (r / 30 - 1) as f64;
    let extra = ((mids - 1.0) * (c - p)).max(0.0);
    let room = (14.0 - (u + c)).max(0.0);
    extra + margin <= room && u + mids * c <= SOURCE - 2.0 - margin * mids
}

impl<H: FgHost> FgScheduler<H> {
    pub fn new(host: H, pres: Arc<FgPresenter>) -> Self {
        Self {
            host,
            pres,
            rate: 60,
            test_mode: false,
            auto: false,
            log_every_ms: 10000.0,
            display_lock: false,
            lock_min2: false,
            vblank_align: false,
            extrapolate: false,
            debug: std::env::var("FGDEBUG").is_ok_and(|v| v == "1"),
            frames: Vec::new(),
            next_id: 0,
            next_slot: f64::NAN,
            phase_err: 0.0,
            shown_id: -1,
            mid_next: 0,
            last_sample: f64::NAN,
            tick: 1000.0 / 60.0,
            pll: f64::NAN,
            arr_jit: 0.3,
            real_gaps: VecDeque::new(),
            cap_t0: f64::NAN,
            cap_sum: 0.0,
            cap_n: 0,
            recent: VecDeque::new(),
            new_run: 0,
            window: VecDeque::new(),
            pass_through: false,
            lag: 12.0,
            lag_target: 12.0,
            align_shift: 0.0,
            aligned: false,
            aligned_at: 0.0,
            settle_until: 0.0,
            realigns: 0,
            active: 0,
            need: Vec::new(),
            gen_cost: Vec::new(),
            up_cost: Vec::new(),
            pair_need: f64::NAN,
            pair_work: 0.0,
            pair_missed: false,
            load: VecDeque::new(),
            wants: VecDeque::new(),
            strained: 0,
            gen_avg: 8.0,
            late_win: 0,
            cooldown_until: 0.0,
            retune_at: 0.0,
            backoff: 10000.0,
            last_fallback: f64::NEG_INFINITY,
            last_climb: f64::NEG_INFINITY,
            quick_falls: 0,
            fallbacks: 0,
            fallback_note: String::new(),
            auto_note: "starting".into(),
            counts: Counts::default(),
            holds: HoldNote::default(),
            parity: false,
            truth_t: f64::NAN,
            log_at: f64::NAN,
            window_score: Scores::default(),
            all_score: Scores::default(),
            score_late: 0,
        }
    }

    pub fn presenter(&self) -> &FgPresenter {
        &self.pres
    }

    pub fn presenter_arc(&self) -> Arc<FgPresenter> {
        self.pres.clone()
    }

    pub fn active_rate(&self) -> i32 {
        if self.active == 0 { self.rate } else { self.active }
    }

    fn locked(&self) -> bool {
        self.display_lock && display_clock::ok()
    }

    pub fn period(&self) -> f64 {
        let free = 1000.0 / self.active_rate() as f64;
        if !self.locked() {
            return free;
        }
        let refresh = display_clock::refresh();
        let least = if self.lock_min2 && refresh < 9.0 && refresh < free * 0.95 { 2.0 } else { 1.0 };
        refresh * pacer::round(free / refresh).max(least)
    }

    pub fn out_fps(&self) -> f64 {
        1000.0 / self.period()
    }

    pub fn lag(&self) -> f64 {
        self.lag
    }

    /// Locked to the display, the slots do not sit on the real frames, so a slot just after one needs the next one already:
    /// the hold is a whole source interval (live, the shorter one left ~12 of 72 slots a second repeated). Free grid: the
    /// slots sit on the real frames and one source interval minus a slot is enough.
    pub fn delay(&self) -> f64 {
        if self.extrapolate {
            self.lag
        } else if self.locked() {
            SOURCE + self.lag
        } else {
            SOURCE - self.period() + self.lag + self.align_shift()
        }
    }

    pub fn align_shift(&self) -> f64 {
        if self.vblank_align { self.align_shift } else { 0.0 }
    }

    /// Low lag (X): each real frame is shown as soon as it is uploaded and the slots after it are predicted forward from
    /// the last pair's motion (t > 1) instead of waiting for the next real frame. Saves the whole interpolation hold
    /// (~25 ms at 120 fps); the price is short artifacts where motion changes suddenly or something comes out from behind
    /// an object.
    pub fn set_extrapolate(&mut self, on: bool) {
        if self.extrapolate != on {
            self.extrapolate = on;
            self.reset();
        }
    }

    pub fn pass_through(&self) -> bool {
        self.pass_through
    }

    fn content_fps(&self) -> f64 {
        if self.window.len() < 30 {
            return 0.0;
        }
        let new = self.window.iter().filter(|c| **c).count();
        new as f64 * 1000.0 / (self.window.len() as f64 * self.tick)
    }

    fn hold(&mut self, after: f64, steady: bool) {
        self.counts.holds += 1;
        let h = &mut self.holds;
        h.min = if h.n == 0 { after } else { h.min.min(after) };
        h.max = h.max.max(after);
        h.sum += after;
        h.n += 1;
        h.steady += steady as i32;
    }

    pub fn take_hold_note(&mut self) -> String {
        let h = std::mem::take(&mut self.holds);
        if h.n == 0 {
            return String::new();
        }
        format!("  holds after real {:.1}..{:.1} ms (avg {:.1}, steady {}/{})", h.min, h.max, h.sum / h.n as f64, h.steady, h.n)
    }

    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_slot = f64::NAN;
        self.phase_err = 0.0;
        self.new_run = 0;
        self.recent.clear();
        self.pass_through = false;
        self.truth_t = f64::NAN;
        self.pll = f64::NAN;
        self.real_gaps.clear();
        self.settle_until = pacer::now() + 3000.0;
        self.load.clear();
        self.wants.clear();
        self.strained = 0;
        self.window.clear();
        self.active = if self.auto { 60 } else { 0 }; // Auto climbs from 60 once the cost is known
        if self.auto {
            self.cooldown_until = pacer::now() + 2000.0;
        }
        self.pres.flush();
    }

    /// The capture rate: samples over the first 30 s of raw arrivals, measured once (the smoothed tick wandered
    /// 59.90..60.00, and display_mode switched the monitor between 119 and 120 Hz on every wobble, live, ending in a driver
    /// crash). Only intervals of one tick count (a startup stall or a dropped sample measured 57.21 Hz live).
    fn measure_capture(&mut self, arrival: f64) {
        if capture_hz() != 0.0 {
            return;
        }
        let dt = arrival - self.cap_t0;
        if dt > 12.0 && dt < 21.0 {
            self.cap_sum += dt;
            self.cap_n += 1;
            if self.cap_n >= 1800 {
                CAPTURE_HZ.store((self.cap_n as f64 * 1000.0 / self.cap_sum).to_bits(), Ordering::Release);
            }
        }
        self.cap_t0 = arrival;
    }

    /// The card delivers a sample every tick; the measured arrival carries one-sided delay noise (USB, this thread busy
    /// making in-between frames: up to ~6 ms live). Follow the tick grid instead: drop quickly toward an earlier arrival,
    /// drift slowly toward a later one, restart after a missing sample. Offline, 0..6 ms of noise gave 14 holds a second and
    /// wobbling timesteps without this.
    fn smooth(&mut self, arrival: f64) -> f64 {
        let e = arrival - (self.pll + self.tick);
        self.pll = if e.is_nan() || e.abs() > self.tick * 0.5 { arrival } else { self.pll + self.tick + e * if e < 0.0 { 0.5 } else { 0.03 } };
        let dt = self.pll - self.last_sample;
        if dt > 10.0 && dt < 25.0 {
            self.tick = self.tick * 0.95 + dt * 0.05;
            self.arr_jit = self.arr_jit * 0.95 + (dt - self.tick).abs() * 0.05;
        }
        self.last_sample = self.pll;
        self.pll
    }

    /// One captured sample. raw_arrival = capture time in Pacer ms (driver timestamp mapped to QPC), changed = differs from
    /// the last one
    pub fn on_sample(&mut self, raw_arrival: f64, changed: bool) {
        self.measure_capture(raw_arrival);
        let arrival = self.smooth(raw_arrival);
        if self.active != 0 && self.active >= self.rate {
            self.active = 0; // the user lowered the rate to (or below) the fallback
        }
        self.window.push_back(changed);
        if self.window.len() > 120 {
            self.window.pop_front();
        }
        let mut is_new = changed;
        if self.test_mode {
            self.take_score();
            if changed {
                self.parity = !self.parity;
                if !self.parity {
                    self.host.truth(); // every other frame is the one to guess
                    self.truth_t = arrival;
                    is_new = false;
                }
            }
        } else if self.passes_through(changed) {
            return;
        }
        if is_new {
            self.take_real(arrival, raw_arrival);
        }
        self.plan();
        self.adapt();
    }

    /// Content that changes every tick (60 fps game, menus) has nothing to generate: show it straight away.
    /// Half a second of new frames in a row (a 50 fps game with a repeat every few ticks stays on the even grid), 3 repeats
    /// in the last 8 = back. Every switch moves the picture's timeline by the whole delay: 4 in a row and 2 repeats in 4,
    /// as it was without Auto, switched about once a second in a game that moves between 30 and 60 (felt as rubber
    /// banding).
    fn passes_through(&mut self, changed: bool) -> bool {
        self.recent.push_back(changed);
        while self.recent.len() > 8 {
            self.recent.pop_front();
        }
        self.new_run = if changed { self.new_run + 1 } else { 0 };
        if self.pass_through {
            if self.recent.iter().filter(|c| !**c).count() < 3 {
                if changed {
                    self.host.direct();
                }
                if self.auto {
                    self.auto_note = "direct, 60 fps content".into();
                }
                return true;
            }
            self.pass_through = false;
            self.frames.clear();
            self.next_slot = f64::NAN;
        } else if self.new_run >= 30 {
            self.pass_through = true;
            self.frames.clear();
            self.next_slot = f64::NAN;
            self.pres.flush();
            self.host.direct();
            return true;
        }
        false
    }

    fn take_real(&mut self, arrival: f64, raw_arrival: f64) {
        self.pres.wait_free((self.host.cur_real() + 1) % RING); // the slot the upload overwrites must not be waiting to be shown
        let start = pacer::now();
        self.host.upload();
        let cut = !self.frames.is_empty() && self.host.is_cut();
        self.counts.cuts += cut as i32;
        if let Some(last) = self.frames.last() {
            // real frame spacing, for the stats log: 33 ms = steady 30 fps, 50 = one dropped frame on the console, 67+ = more
            let gap = arrival - last.t;
            let over = self.pair_missed || self.pair_need > LAG_MAX || self.pair_work > gap.min(SOURCE) - 2.0;
            self.load.push_back((start, over));
            self.counts.gaps[if gap < 25.0 { 0 } else if gap < 42.0 { 1 } else if gap < 58.0 { 2 } else { 3 }] += 1;
            self.real_gaps.push_back(gap);
            if self.real_gaps.len() > 3 {
                self.real_gaps.pop_front();
            }
        }
        self.frames.push(Real { id: self.next_id, t: arrival, ring: self.host.cur_real(), cut });
        if lat_log::on() {
            lat_log::real(self.next_id, raw_arrival, start);
        }
        self.next_id += 1;
        if self.frames.len() > RING {
            self.frames.remove(0);
        }
        let done = pacer::now();
        self.up_cost.push(done - arrival);
        (self.pair_work, self.pair_missed) = (done - start, false);
        if !self.pair_need.is_nan() {
            self.need.push(self.pair_need); // one sample per pair: its tightest frame decides the lag
        }
        self.pair_need = f64::NAN;
        self.lock(arrival + self.delay());
    }

    /// Phase-lock: the slot nearest to a real frame's display time should be exactly on it
    fn lock(&mut self, mut target: f64) {
        let p = self.period();
        if self.locked() {
            // the grid follows the screen, not the real frames: their content lands between slots and is made at its time
            if self.next_slot.is_nan() {
                let first = target.max(self.pres.last_at() + p);
                self.next_slot = display_clock::nearest(first + LEAD) - LEAD;
                if self.next_slot < first - 0.5 {
                    self.next_slot += display_clock::refresh();
                }
                self.phase_err = 0.0;
                self.pres.gap();
                return;
            }
            self.phase_err = display_clock::nearest(self.next_slot + LEAD) - LEAD - self.next_slot; // within half a refresh
            return;
        }
        if self.vblank_align && display_clock::ok() {
            // how far from a good present moment
            let (d, old) = (display_clock::nearest(target + LEAD) - LEAD - target, self.align_shift);
            let refresh = display_clock::refresh();
            // set once, never glided: with FreeSync the vblanks follow the presents, so following them chased its own tail
            // (live: the shift slid 1.5 ms a second and wrapped every few seconds, each wrap a jump in the picture's
            // timeline plus late frames). A grid that starts again keeps the shift too (live: 62 new shifts in 4 minutes,
            // the delay between 33.7 and 41.1 ms), unless the two clocks have had a minute to drift apart.
            let (now, again) = (pacer::now(), self.next_slot.is_nan());
            if !self.aligned || again && now - self.aligned_at > 60000.0 && d.abs() > refresh / 4.0 {
                self.align_shift = (old + d).rem_euclid(refresh.min(p)); // one refresh later is as good a moment
                (self.aligned, self.aligned_at) = (true, now);
                self.realigns += 1;
            }
            target += self.align_shift - old;
        } else {
            self.aligned = false;
        }
        if self.next_slot.is_nan() {
            self.next_slot = target.max(self.pres.last_at() + p); // first frame of a run: start the grid on it
            self.phase_err = 0.0;
            self.pres.gap();
            return;
        }
        let e = target - self.next_slot;
        self.phase_err = e - pacer::round(e / p) * p; // -P/2 .. P/2
    }

    fn show_real(&mut self, a: Real, s: f64, p: f64) {
        let nan = f64::NAN;
        self.pres.enqueue(Item { at: s, image: a.ring, max_late: p / 2.0, src: a.id, t: f32::NAN, gen_start: nan, gen_ready: nan });
        self.shown_id = a.id;
    }

    /// Decide every slot that can be decided now, in time order
    fn plan(&mut self) {
        if self.next_slot.is_nan() {
            return;
        }
        let Some(newest) = self.frames.len().checked_sub(1) else { return };
        while self.decide(newest) {
            self.advance();
        }
    }

    /// The next slot; false = not yet, the next sample may still change it
    fn decide(&mut self, newest: usize) -> bool {
        let (p, s) = (self.period(), self.next_slot);
        let at = s - self.delay();
        let snap = p * 0.15; // a real frame within this of the slot is shown as it is
        let Some(k) = self.frames.iter().rposition(|f| f.t <= at + snap) else {
            self.counts.skipped += 1; // older than anything still held
            return true;
        };
        let a = self.frames[k];
        if (at - a.t).abs() <= snap {
            self.show_real(a, s, p); // a real frame
            return true;
        }
        let steady = self.steady();
        // the next real frame may still land in time for this slot
        let may_come = self.last_sample + self.tick - self.margin() + self.lag <= s + if steady { 1.0 } else { 0.0 };
        if k == newest && self.extrapolate {
            if a.id != self.shown_id {
                self.show_real(a, s, p); // newest real first
                return true;
            }
            if may_come {
                return false;
            }
            let (span, ahead) = (if k > 0 { a.t - self.frames[k - 1].t } else { 0.0 }, at - a.t);
            // one source interval ahead at most, never across a cut; past that the newest real frame is held
            if k == 0 || a.cut || span < 10.0 || ahead > span * 1.1 {
                self.hold(ahead, steady);
                self.pres.gap();
                return true;
            }
            self.make_mid(s, p, 1.0 + (ahead / span).min(1.0) as f32, a, a.id);
            return true;
        }
        if k == newest && self.locked() && a.t + SOURCE + self.gen_avg > s + self.margin() {
            // Display lock: the grid does not follow the real frames, so a slot can fall just after the newest one, before
            // the next can arrive and be made. Show the newest real frame there (its motion is at most one slot early)
            // instead of repeating the previous picture; a repeat is the judder seen live (23 holds per second at 72 fps).
            if a.id != self.shown_id {
                self.show_real(a, s, p);
                self.counts.early_real += 1;
            } else {
                self.counts.holds += 1;
                self.pres.gap();
            }
            return true;
        }
        if k == newest {
            // past the newest real frame: wait for the next one if it can still arrive in time (the presenter takes a frame
            // a little late, which is far less visible than repeating the previous picture), else hold. Live a strict "by
            // the slot" left ~7 holds a second at 120 fps with a perfectly steady 30 fps game.
            // Steady 30 fps (the last real step was ~33 ms, as the stats log showed live for the whole game): the grid
            // wanders a little (the sample clock is smoothed), so wait 1 ms more. Uneven sources keep the strict rule.
            if may_come {
                return false;
            }
            // The grid drifts a little against the real frames, so a slot can land just after the newest one (within a third
            // of a slot): show that real frame there if it is not on screen yet, instead of holding the previous picture
            // (live: ~6 holds a second at 120 fps with a steady 30 fps game). Only after a steady 33 ms step; a hitch holds.
            if at - a.t < p * 0.3 && a.id != self.shown_id && steady {
                self.show_real(a, s, p);
                self.counts.early_real += 1;
                return true;
            }
            self.hold(at - a.t, steady);
            self.pres.gap();
            return true;
        }
        let b = self.frames[k + 1];
        if b.cut || k + 1 != newest {
            if b.cut {
                self.counts.holds += 1;
            } else {
                self.counts.skipped += 1;
            }
            self.pres.gap();
            return true;
        }
        self.make_mid(s, p, ((at - a.t) / (b.t - a.t)) as f32, a, b.id);
        true
    }

    /// One generated frame at moment t of the newest pair (t > 1: predicted past the newest real frame), queued for slot s.
    /// When it cannot be made in time the slot is left to the previous picture.
    fn make_mid(&mut self, s: f64, p: f64, t: f32, a: Real, newest_id: i64) {
        let at = s - self.delay();
        let slot = self.mid_next;
        self.mid_next = (slot + 1) % RING;
        self.pres.wait_free(RING + slot);
        let start = pacer::now();
        if start + self.gen_avg > s + p / 2.0 {
            // cannot be ready in time any more: do not spend the GPU on it (that would push every later frame back too)
            self.counts.late += 1;
            self.late_win += 1;
            self.counts.skipped += 1;
            self.pair_missed = true;
            self.pres.gap();
            // the estimate only learns from frames that are made: decay it here, or one slow frame (seen live after a
            // restart) stops generation for good ("gen 0, skipped 95" every second)
            self.gen_avg = (self.gen_avg * 0.85).max(2.0);
            return;
        }
        self.host.generate(t, slot);
        let ready = pacer::now();
        let is_late = ready > s + self.margin();
        if self.debug && is_late {
            println!(
                "    late {:.2} ms: slot {s:.1} newest {:.1} last {:.1} t {t:.3} lag {:.1} D {:.1} gen {:.1}",
                ready - s, a.t, self.last_sample, self.lag, self.delay(), ready - start
            );
        }
        self.gen_cost.push(ready - start);
        self.pair_work += ready - start;
        self.gen_avg = self.gen_avg * 0.8 + (ready - start) * 0.2;
        self.pair_need = (ready - s + self.lag).max(self.pair_need); // max ignores the NaN of a pair without one yet
        self.counts.generated += 1;
        if is_late {
            self.counts.late += 1;
            self.late_win += 1;
        }
        if self.test_mode && (at - self.truth_t).abs() < 3.0 {
            self.host.score(slot, a.ring);
            self.truth_t = f64::NAN;
        }
        if ready <= s + p / 2.0 {
            self.pres.enqueue(Item { at: s, image: RING + slot, max_late: p / 2.0, src: newest_id, t, gen_start: start, gen_ready: ready });
            return;
        }
        self.counts.skipped += 1;
        self.pair_missed = true;
        self.pres.gap();
    }

    /// The last three real steps were all ~33 ms (a steady 30 fps game, not a random 2/3 tick pattern). From real_gaps: the
    /// frame list only holds RING = 3 frames, so it cannot show three steps.
    fn steady(&self) -> bool {
        self.real_gaps.len() >= 3 && self.real_gaps.iter().all(|g| (g - SOURCE).abs() < 8.0)
    }

    /// Timing tolerance: a few times the arrival jitter of the capture clock, 0.3..1.5 ms
    fn margin(&self) -> f64 {
        (self.arr_jit * 3.0).clamp(0.3, 1.5)
    }

    fn advance(&mut self) {
        let corr = (self.phase_err * 0.25).clamp(-0.25, 0.25);
        self.phase_err -= corr;
        self.next_slot += self.period() + corr;
        // Up quickly (late frames), down slowly: live the lag swung 31..44 ms within seconds (a low target, late frames, back
        // up), and every change of the delay speeds the picture up or slows it down a little (felt as rubber banding)
        let down = if pacer::now() < self.settle_until { -0.1 } else { -0.01 }; // the first seconds settle quickly
        self.lag += (self.lag_target - self.lag).clamp(down, 0.1);
    }

    /// Two thirds of the pairs of the last three quarters of a second (half a second) were too much work: this is no hitch
    fn overloaded(&mut self, now: f64) -> bool {
        while self.load.front().is_some_and(|l| l.0 < now - 750.0) {
            self.load.pop_front();
        }
        let bad = self.load.iter().filter(|l| l.1).count();
        self.load.len() >= 4 && self.load[0].0 <= now - 600.0 && bad * 3 >= self.load.len() * 2
    }

    /// One rate lower for a while
    fn fall_back(&mut self, now: f64, why: String) {
        let rate = self.active_rate();
        self.active = if rate == 120 { 90 } else { 60 };
        // hysteresis: falling back soon after a climb is flapping, and each time it waits twice as long before the next
        // climb (10 s, 20, 40 ... 160); a cascade (120 -> 90 -> 60 in one spike) counts once
        if now - self.last_climb < 10000.0 && now - self.last_fallback > 3000.0 {
            self.quick_falls += 1;
        }
        self.backoff = 10000.0 * 2f64.powi((self.quick_falls - 1).clamp(0, 4));
        self.cooldown_until = now + self.backoff;
        self.last_fallback = now;
        self.fallbacks += 1;
        self.fallback_note = format!("{rate} -> {} ({why})", self.active);
        self.load.clear();
        self.wants.clear(); // this is no hitch: the lag follows at once
        self.strained = 0;
        self.rebase();
    }

    /// Every sample: rate fallback when the overload lasts. Once a second: lag from recent costs, fallback when frames keep
    /// coming late, step back up when they fit again
    fn adapt(&mut self) {
        let now = pacer::now();
        if self.active_rate() > 60 && self.overloaded(now) {
            self.fall_back(now, "too much work for half a second".into());
        }
        if now < self.retune_at {
            return;
        }
        let first = self.retune_at == 0.0;
        self.retune_at = now + 1000.0;
        if first {
            return;
        }
        if self.need.len() >= 5 {
            // the middle one of three seconds: a hitch of a few frames does not move the delay (in 6866 seconds of
            // live log the lag alone moved it by more than 3 ms within a second 102 times), a second one in a row does
            self.wants.push_back((p90(&self.need) + 1.0).clamp(4.0, LAG_MAX));
            if self.wants.len() > 3 {
                self.wants.pop_front();
            }
            let mut w: Vec<f64> = self.wants.iter().copied().collect();
            w.sort_by(f64::total_cmp);
            self.lag_target = if now < self.settle_until || w.len() < 3 { self.wants[w.len() - 1] } else { w[1] };
        }
        let (c, u) = (p90(&self.gen_cost), p90(&self.up_cost));
        let rate = self.active_rate();
        if now - self.last_fallback > 60000.0 {
            self.quick_falls = 0; // a quiet minute: forget earlier fallbacks
        }
        let at_cap = self.lag_target >= LAG_MAX - 0.1;
        // late frames first raise the lag (up to its cap); only late frames at the cap, or a rate that cannot fit, count
        let strained = (self.late_win >= 2 && at_cap) || (self.gen_cost.len() >= 5 && !fits(rate, u, c, 0.0));
        self.strained = if rate > 60 && strained { self.strained + 1 } else { 0 };
        if self.strained >= 3 {
            let lag = if at_cap { "hit" } else { "free" };
            self.fall_back(now, format!("late {}, lag cap {lag}, upload p90 {u:.1} ms, frame p90 {c:.1} ms", self.late_win));
        } else if rate < self.rate && now > self.cooldown_until && self.gen_cost.len() >= 5 {
            let up = if rate == 60 { 90 } else { 120 };
            if fits(up, u, c, if self.auto { 1.5 } else { 0.0 }) {
                self.active = if up == self.rate { 0 } else { up };
                self.fallback_note.clear();
                self.last_climb = now;
                self.rebase();
            }
            self.cooldown_until = now + if self.auto { 3000.0 } else { 10000.0 };
        }
        if self.auto && !self.pass_through {
            let fps = self.content_fps();
            let what = if fps > 27.0 && fps < 33.0 {
                "steady 30 fps game".to_string()
            } else if fps >= 33.0 {
                format!("uneven {fps:.0} fps, evened out")
            } else if fps > 0.0 {
                format!("{fps:.0} fps game")
            } else {
                "measuring".into()
            };
            let rate = self.active_rate();
            let why = if rate == self.rate {
                String::new()
            } else if now < self.last_fallback + self.backoff {
                format!(", GPU late at {}", if rate == 60 { 90 } else { 120 })
            } else {
                ", testing headroom".into()
            };
            self.auto_note = format!("{rate} fps, {what}{why}");
        }
        self.need.clear();
        self.gen_cost.clear();
        self.up_cost.clear();
        self.late_win = 0;
    }

    /// New slot period: keep the next slot where it is (the content timeline stays continuous because D changes by exactly
    /// the period difference), then phase-lock to the newest real frame on the new grid
    fn rebase(&mut self) {
        if let Some(f) = self.frames.last() {
            self.lock(f.t + self.delay());
        }
    }

    fn take_score(&mut self) {
        if let Some((made, repeat)) = self.host.read_score() {
            self.window_score.add(made, repeat);
            self.all_score.add(made, repeat);
        }
        let now = pacer::now();
        if self.log_at.is_nan() {
            self.log_at = now + self.log_every_ms;
        }
        if now < self.log_at {
            return;
        }
        self.log_at = now + self.log_every_ms;
        let (s, late) = (std::mem::take(&mut self.window_score), std::mem::take(&mut self.score_late));
        if s.n > 0 {
            let (made, repeat) = s.avg();
            let line = format!(
                "{}  rate {}/{}  frames {}  RIFE {made:.2} dB (min {:.2})  repeat {repeat:.2} dB  late {}  run avg RIFE {:.2} dB over {}",
                date_time(), self.active_rate(), self.rate, s.n, s.min, late, self.all_score.avg().0, self.all_score.n
            );
            self.host.log(&line);
        }
    }

    pub fn score_text(&self) -> String {
        let (made, repeat, n) = self.score_totals();
        if n == 0 {
            return "score: waiting (needs a 60 fps source; 90 has no 1/2 step)".into();
        }
        format!("score RIFE {made:.2} dB vs repeat {repeat:.2} dB ({n} frames)")
    }

    /// (in-between dB, repeat dB, frames) over the whole run
    pub fn score_totals(&self) -> (f64, f64, i32) {
        let (made, repeat) = self.all_score.avg();
        (made, repeat, self.all_score.n)
    }

    /// Per-second counters for the stats line; late also feeds the 10 s test log
    pub fn take_stats(&mut self) -> Counts {
        self.score_late += self.counts.late;
        std::mem::take(&mut self.counts)
    }
}
