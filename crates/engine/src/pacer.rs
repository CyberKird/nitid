//! Frame pacing clock (Pacer.cs, PreciseWait.cs): milliseconds on the QPC timeline and a precise wait. A high-resolution
//! waitable timer (Windows 10 1803+) sleeps until just before the target, a short spin does the rest, so present times
//! land within a few tens of microseconds without burning a core like a pure spin.

use std::cell::Cell;
use std::sync::OnceLock;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer, TIMER_ALL_ACCESS, WaitForSingleObject,
};

/// The high-resolution timer wakes up to ~0.3 ms late under load; spin the last bit.
const SPIN_MS: f64 = 0.35;

pub fn qpc() -> i64 {
    let mut t = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
    }
    t
}

fn tick_ms() -> f64 {
    static T: OnceLock<f64> = OnceLock::new();
    *T.get_or_init(|| {
        let mut f = 0;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        1000.0 / f.max(1) as f64
    })
}

pub fn now() -> f64 {
    qpc() as f64 * tick_ms()
}

pub fn to_ms(qpc: i64) -> f64 {
    qpc as f64 * tick_ms()
}

pub fn spin(n: u32) {
    for _ in 0..n {
        std::hint::spin_loop();
    }
}

thread_local!(static TIMER: Cell<isize> = const { Cell::new(0) });

/// One timer per thread; false when the timer is not available (old Windows).
fn timer_sleep(ms: f64) -> bool {
    unsafe {
        let mut h = TIMER.get();
        if h == 0 {
            h = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
                .map_or(-1, |h| h.0 as isize);
            TIMER.set(h);
        }
        if h == -1 {
            return false;
        }
        let due = -((ms * 10000.0) as i64); // relative, 100 ns units
        let h = HANDLE(h as _);
        if SetWaitableTimer(h, &due, 0, None, None, false).is_err() {
            return false;
        }
        WaitForSingleObject(h, 1000);
        true
    }
}

pub fn wait_until(ms: f64) {
    wait_until_spin(ms, SPIN_MS);
}

/// spin_ms: how long before the target the sleep ends and the spin starts
pub fn wait_until_spin(ms: f64, spin_ms: f64) {
    let left = ms - now();
    if left <= 0.0 {
        return;
    }
    if left > spin_ms && !timer_sleep(left - spin_ms) {
        while ms - now() > 1.5 {
            crate::util::sleep_ms(1); // old Windows: coarse sleep, then spin
        }
    }
    while now() < ms {
        spin(20);
    }
}

/// Present cadence: planned vs actual present times. Jitter = |actual interval - planned interval| between consecutive
/// presents.
pub struct Cadence {
    jitter: Vec<f64>,
    last_plan: f64,
    last_real: f64,
    pub count: usize,
}

pub type Jitter = (f64, f64, f64);

impl Cadence {
    pub fn new() -> Self {
        Self { jitter: Vec::new(), last_plan: f64::NAN, last_real: 0.0, count: 0 }
    }
    pub fn add(&mut self, plan: f64, real: f64) {
        if !self.last_plan.is_nan() && plan - self.last_plan < 60.0 {
            self.jitter.push(((real - self.last_real) - (plan - self.last_plan)).abs());
        }
        self.count += 1;
        self.last_plan = plan;
        self.last_real = real;
    }
    /// A gap on purpose (hold, mode change): do not count it as jitter
    pub fn brk(&mut self) {
        self.last_plan = f64::NAN;
    }
    /// (p50, p99, max)
    pub fn jitter(&self) -> Jitter {
        use crate::util::pct;
        (pct(&self.jitter, 0.5), pct(&self.jitter, 0.99), self.jitter.iter().copied().fold(0.0, f64::max))
    }
    pub fn clear(&mut self) {
        self.jitter.clear();
        self.count = 0;
    }
}

/// Arrival time of each captured sample on the Pacer timeline. Two candidates: when ReadSample returned (USB and thread
/// jitter) and the driver's capture timestamp (the card's own clock). Every 60 samples the steadier one is chosen (mean
/// distance of the intervals from whole capture ticks). The capture time is shifted by the smallest read delay seen, so
/// both sit on the same footing and switching between them moves the timeline by well under a millisecond.
pub struct ArrivalClock {
    last_read: f64,
    last_cap: f64,
    tick: f64,
    err_read: f64,
    err_cap: f64,
    win_min: f64,
    floor: f64,
    n: i32,
    use_cap: bool,
}

/// .NET Math.Round: halves go to the even neighbour
pub fn round(v: f64) -> f64 {
    v.round_ties_even()
}

impl ArrivalClock {
    pub fn new() -> Self {
        Self {
            last_read: f64::NAN,
            last_cap: f64::NAN,
            tick: 1000.0 / 60.0,
            err_read: 0.0,
            err_cap: 0.0,
            win_min: f64::MAX,
            floor: 0.0,
            n: 0,
            use_cap: false,
        }
    }

    pub fn source(&self) -> &'static str {
        if self.use_cap { "capture" } else { "read" }
    }

    /// age_ms: driver timestamp to ReadSample returned, NaN when the clocks do not agree
    pub fn arrival(&mut self, read_ms: f64, age_ms: f64) -> f64 {
        if age_ms.is_nan() {
            self.use_cap = false;
            self.last_cap = f64::NAN;
            self.last_read = read_ms;
            return read_ms;
        }
        let cap = read_ms - age_ms;
        self.win_min = self.win_min.min(age_ms);
        if !self.last_cap.is_nan() {
            let (dc, dr) = (cap - self.last_cap, read_ms - self.last_read);
            if dc > 10.0 && dc < 25.0 {
                self.tick = self.tick * 0.98 + dc * 0.02;
            }
            self.err_cap += (dc - round(dc / self.tick) * self.tick).abs();
            self.err_read += (dr - round(dr / self.tick) * self.tick).abs();
            self.n += 1;
            if self.n >= 60 {
                self.floor = if self.floor == 0.0 || !self.use_cap { self.win_min } else { self.floor * 0.8 + self.win_min * 0.2 };
                self.use_cap = self.err_cap <= self.err_read;
                self.err_cap = 0.0;
                self.err_read = 0.0;
                self.n = 0;
                self.win_min = f64::MAX;
            }
        }
        self.last_cap = cap;
        self.last_read = read_ms;
        if self.use_cap { cap + self.floor } else { read_ms }
    }
}
