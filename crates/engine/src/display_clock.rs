//! The refresh clock of the monitor the window is on (DisplayClock.cs): a background thread waits for its vblanks
//! (IDXGIOutput::WaitForVBlank) and keeps the last one and the period. When the window is composed (no independent flip,
//! so no FreeSync), a frame only reaches the screen on one of these refreshes. Presenting on a fixed multiple of the
//! refresh (72 fps = every 2nd refresh at 144 Hz) gives every frame the same time on screen; 60 fps on 144 Hz alternates
//! 2 and 3 refreshes (13.9 / 20.8 ms), the judder seen live. DwmGetCompositionTimingInfo was tried first: with two
//! monitors it reported the other one's 165 Hz.

use crate::util::{from_wide, lock, set_priority, sleep_ms};
use crate::{display_mode, pacer};
use std::sync::Mutex;
use windows::Win32::Graphics::Dxgi::IDXGIOutput;
use windows::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL;

type Source = Box<dyn Fn() -> Option<IDXGIOutput> + Send>;

struct State {
    vblank: f64,
    refresh: f64,
}

static STATE: Mutex<State> = Mutex::new(State { vblank: f64::NAN, refresh: f64::NAN });
static SOURCE: Mutex<Option<Source>> = Mutex::new(None);

/// The monitor's set refresh rate (Windows display settings). Under FreeSync the vblank spacing follows the presents, so
/// learning the period from vblanks gave 86-91 fps "locked" output live; only the phase comes from the vblanks.
fn nominal(device: &str) -> f64 {
    let f = display_mode::current_hz(device);
    if f <= 20 {
        return f64::NAN;
    }
    // 59, 119 ... are the 1000/1001 rates (59.94, 119.88)
    if (f + 1) % 30 == 0 { 1000.0 * 1.001 / (f + 1) as f64 } else { 1000.0 / f as f64 }
}

/// Starts (once) the vblank thread; output() returns the output the window is on now (checked every 2 s)
pub fn start(output: Source) {
    if lock(&SOURCE).replace(output).is_none() {
        let _ = std::thread::Builder::new().name("vblank".into()).spawn(run);
    }
}

pub fn ok() -> bool {
    let s = lock(&STATE);
    !s.refresh.is_nan() && !s.vblank.is_nan()
}

/// The refresh period in ms, NaN when unknown
pub fn refresh() -> f64 {
    lock(&STATE).refresh
}

/// The refresh moment nearest to t (extrapolated from the last vblank)
pub fn nearest(t: f64) -> f64 {
    let s = lock(&STATE);
    if s.refresh.is_nan() || s.vblank.is_nan() {
        return t;
    }
    s.vblank + pacer::round((t - s.vblank) / s.refresh) * s.refresh
}

/// The scheduler's self-test: a made-up refresh clock (there the vblank thread never runs)
pub fn simulate(vblank: f64, refresh: f64) {
    *lock(&STATE) = State { vblank, refresh };
}

fn run() {
    set_priority(THREAD_PRIORITY_ABOVE_NORMAL);
    let mut out: Option<IDXGIOutput> = None;
    let mut device = String::new();
    let (mut check_at, mut last) = (0.0, f64::NAN);
    loop {
        let now = pacer::now();
        if out.is_none() || now >= check_at {
            check_at = now + 2000.0;
            let n = lock(&SOURCE).as_ref().and_then(|f| f());
            if let Some(n) = n
                && let Ok(d) = unsafe { n.GetDesc() }
            {
                let name = from_wide(&d.DeviceName);
                let nom = nominal(&name);
                if out.is_none() || name != device {
                    out = Some(n);
                    device = name;
                    last = f64::NAN;
                    *lock(&STATE) = State { refresh: nom, vblank: f64::NAN };
                } else if !nom.is_nan() {
                    lock(&STATE).refresh = nom; // the rate may change
                }
            }
        }
        let Some(o) = &out else {
            sleep_ms(200);
            continue;
        };
        if unsafe { o.WaitForVBlank() }.is_err() {
            out = None;
            sleep_ms(500);
            continue;
        }
        let t = pacer::now();
        if !last.is_nan() {
            let dt = t - last;
            let mut s = lock(&STATE);
            if s.refresh.is_nan() && dt > 3.0 && dt < 50.0 {
                s.refresh = dt; // only when Windows gave no rate; else the set rate
            }
            s.vblank = t;
        }
        last = t;
    }
}
