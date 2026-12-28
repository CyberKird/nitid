//! Match refresh (DisplayMode.cs): while the preview runs fullscreen, the monitor is set to a refresh that is a whole
//! multiple of the output rate (144 Hz -> 120 Hz for 120 or 60 fps; without frame generation 60, so a 30 fps game gets
//! exactly 4 refreshes a frame). Live, Windows composed the preview most of the evening (FreeSync off, the screen fixed at
//! 144 Hz), and 120 fps on 144 refreshes shows one frame in five twice as long: "looks like 120 but feels odd". On a
//! matching refresh every frame gets the same time on screen with or without FreeSync. CDS_FULLSCREEN makes the change
//! temporary: Windows puts the saved mode back when the app exits, even after a crash.
//! Also the monitor list (Screen.AllScreens).

use crate::fg::scheduler::capture_hz;
use crate::settings::data_dir;
use crate::stats_log;
use crate::util::{from_wide, lock, sleep_ms, wide};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::{BOOL, PCWSTR};

#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// \\.\DISPLAY1
    pub device: String,
    pub rect: RECT,
    pub primary: bool,
}

pub fn screens() -> Vec<Screen> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<Screen>) };
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, (&raw mut mi).cast()) }.as_bool() {
            list.push(Screen {
                device: from_wide(&mi.szDevice),
                rect: mi.monitorInfo.rcMonitor,
                primary: mi.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
            });
        }
        true.into()
    }
    let mut list: Vec<Screen> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut list as isize));
    }
    list
}

struct State {
    /// device we set a temporary mode on
    changed: Option<String>,
    key: Option<(String, i32)>,
    note: String,
    logged: Option<String>,
    last_cap: f64,
}

/// The wish, the refresh the monitor runs at and the one saved in Windows, and the measured capture rate
type Look = (String, i32, i32, i32, u64);

/// Two cheap questions to Windows. Going through every mode of the monitor (hundreds) is only for when this changed.
fn look(device: &str, fps: i32) -> Look {
    let saved = get(device, ENUM_REGISTRY_SETTINGS).map_or(0, |m| m.dmDisplayFrequency as i32);
    (device.into(), fps, current_hz(device), saved, capture_hz().to_bits())
}

static STATE: Mutex<State> = Mutex::new(State { changed: None, key: None, note: String::new(), logged: None, last_cap: 0.0, seen: None });
static MATCHED: AtomicBool = AtomicBool::new(false);

/// The monitor runs at a refresh matched to the rate: pacing Auto then uses the vblank-aligned grid
/// (FgScheduler::vblank_align) and ignores its direct/composed signal, which no longer tells the two apart at a fixed
/// 120 Hz (6-12 ms both, live): it flipped between grids, and each switch moved the picture's timeline (felt as rubber
/// banding).
pub fn active() -> bool {
    MATCHED.load(Ordering::Acquire)
}

/// fps 0: put the saved mode back (if we changed it). Called on every settings change; acts only when the wish changes.
pub fn match_rate(device: &str, fps: i32) {
    let mut s = lock(&STATE);
    let k = (device.to_string(), fps);
    if s.key.as_ref() == Some(&k) {
        return;
    }
    // A quick restart set the mode while the previous copy still held it, then its exit put 144 Hz back (seen live): look
    // again every 3 s and set the mode once more if the monitor is not where it should be.
    if s.key.replace(k).is_none() {
        std::thread::spawn(|| {
            loop {
                sleep_ms(3000);
                lock(&STATE).apply();
            }
        });
    }
    s.apply();
}

impl State {
    fn apply(&mut self) {
        let Some((device, fps)) = self.key.clone() else { return };
        // published at the end only: the 3 s re-check briefly read "not matched" mid-way and the pacing switched grids and
        // back every 3 s (each a jump), live
        let ok = self.set(&device, fps);
        MATCHED.store(ok, Ordering::Release);
    /// what the last full look left behind; the same again needs no new look
    seen: Option<Look>,
        if self.logged.as_ref() != Some(&self.note) {
            let what = if self.note.is_empty() { "as set in Windows" } else { &self.note };
            stats_log::pacing(&format!("refresh: {what} ({device}|{fps})"));
            self.logged = Some(self.note.clone());
        }
    }

    fn set(&mut self, device: &str, fps: i32) -> bool {
        if let Some(c) = self.changed.clone()
            && (fps <= 0 || c != device)
        {
            unsafe {
                ChangeDisplaySettingsExW(PCWSTR(wide(&c).as_ptr()), None, None, CDS_TYPE(0), None);
            }
            self.note.clear();
            self.changed = None;
        }
        if fps <= 0 {
            return false;
        }
        let Some(saved) = get(device, ENUM_REGISTRY_SETTINGS) else { return false };
        let saved_hz = saved.dmDisplayFrequency as i32;
        if saved_hz <= 0 {
            return false;
        }
        // The highest whole multiple of the rate the monitor offers (120 for 60 and 120 fps, so toggling frame generation
        // never changes the mode), and its 1000/1001 twin (119 = 119.88 Hz) instead when the measured capture is 59.94 (a
        // PS5): then the frame grid never slides against the monitor. The capture rate is measured once per run
        // (scheduler), so this switches at most once; switching 119/120 on every wobble crashed the PC live.
        let all = rates(device, saved.dmPelsWidth, saved.dmPelsHeight);
        let top = all.iter().copied().filter(|f| f % fps == 0 && *f <= saved_hz).max().unwrap_or(0);
        let has_twin = top > 0 && all.contains(&(top - 1));
        // the last run's capture rate until this run has measured its own, so a restart goes straight to the right mode
        // (each mode change blanks the screen; a restart used to cost three: back to 144, 120, then 119.88)
        let cap_file = data_dir().join("capture-hz.txt");
        let mut cap = capture_hz();
        if self.seen.as_ref().is_some_and(|s| *s == look(&device, fps)) {
            return; // the 3 s check: everything as it was left
        }
        if cap > 20.0 {
            if (cap - self.last_cap).abs() > 0.005 {
                let _ = std::fs::write(&cap_file, format!("{cap:.3}"));
                self.last_cap = cap;
        // a refused mode is asked for again every 3 s
        self.seen = (ok || !self.note.starts_with("could not")).then(|| look(&device, fps));
            }
        } else {
            if self.last_cap == 0.0 {
                self.last_cap = std::fs::read_to_string(&cap_file).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0.0);
            }
            cap = self.last_cap;
        }
        let best = if has_twin && is_ntsc(cap) { top - 1 } else { top };
        if best == 0 {
            self.note = format!("no {fps}-multiple refresh at {}x{}", saved.dmPelsWidth, saved.dmPelsHeight);
            return false;
        }
        // already there and either ours or the user's own setting: nothing to do (a mode left by a closing copy is not
        // ours, so it is set again below and stays after that copy's exit)
        if current_hz(device) == best && (self.changed.as_deref() == Some(device) || saved_hz == best) {
            if self.changed.is_none() {
                self.note.clear();
            }
            return true;
        }
        let mut dm = saved;
        dm.dmDisplayFrequency = best as u32;
        dm.dmFields |= DM_DISPLAYFREQUENCY;
        let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(wide(device).as_ptr()), Some(&dm), None, CDS_FULLSCREEN, None) };
        if r == DISP_CHANGE_SUCCESSFUL {
            self.changed = Some(device.to_string());
            self.note = format!("monitor at {best} Hz while playing (capture {cap:.2} Hz; back to {saved_hz} on exit)");
            return true;
        }
        self.note = format!("could not set {best} Hz (code {})", r.0);
        false
    }
}

/// A 1000/1001 rate such as 59.94
fn is_ntsc(cap: f64) -> bool {
    let off = |v: f64| (v - v.round_ties_even()).abs();
    cap > 20.0 && off(cap * 1.001) < off(cap) && off(cap * 1.001) < 0.02
}

fn get(device: &str, mode: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe { EnumDisplaySettingsW(PCWSTR(wide(device).as_ptr()), mode, &mut dm) }.as_bool().then_some(dm)
}

/// The refresh rate the monitor runs at now, whole Hz, 0 when unknown
pub fn current_hz(device: &str) -> i32 {
    get(device, ENUM_CURRENT_SETTINGS).map_or(0, |m| m.dmDisplayFrequency as i32)
}

/// Every refresh rate offered at this size
fn rates(device: &str, w: u32, h: u32) -> Vec<i32> {
    let mut l: Vec<i32> = (0..)
        .map_while(|i| get(device, ENUM_DISPLAY_SETTINGS_MODE(i)))
        .filter(|m| m.dmPelsWidth == w && m.dmPelsHeight == h)
        .map(|m| m.dmDisplayFrequency as i32)
        .collect();
    l.sort();
    l.dedup();
    l
}

/// --displayinfo: the refresh rates at the current size
pub fn print(device: &str) {
    let cur = get(device, ENUM_CURRENT_SETTINGS).unwrap_or_default();
    println!("{device}: now {}x{} @ {} Hz", cur.dmPelsWidth, cur.dmPelsHeight, cur.dmDisplayFrequency);
    for f in rates(device, cur.dmPelsWidth, cur.dmPelsHeight) {
        println!("  {f} Hz");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn capture_rates() {
        assert!(super::is_ntsc(59.94));
        assert!(!super::is_ntsc(60.0));
        assert!(!super::is_ntsc(0.0));
        assert!(!super::is_ntsc(57.21)); // a start-up stall
    }
}
