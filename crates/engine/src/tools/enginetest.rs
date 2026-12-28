//! --enginetest <clip.yuv>: the whole engine as the app starts it, on a window that is never shown and with a YUY2 1080p
//! clip instead of a card (F9 in the app saves such a clip): keys, mouse, menu, mask editor, frame generation, stats and
//! the shutdown order. No capture device, no sound, no change of the display mode. Needs NITID_DATA_DIR, so the user's own
//! logs stay untouched.

use super::*;
use crate::capture::{LOSE, NO_CARD};
use crate::engine::{Command, Shared};
use crate::util::lock;
use crate::{clip_grab, diagnose, looks, mask_editor, pnp};
use crate::pacer;
use crate::{Action, Event, Settings};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use std::sync::atomic::Ordering::Acquire;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Test {
    sh: Arc<Shared>,
    rx: UnboundedReceiver<Event>,
    c: Checks,
}

impl Test {
    fn post(&self, msg: u32, wp: usize, lp: isize) {
        let _ = unsafe { PostMessageW(Some(HWND(self.sh.hwnd.load(Acquire) as _)), msg, WPARAM(wp), LPARAM(lp)) };
    }
    fn key(&self, k: VIRTUAL_KEY) {
        self.post(WM_KEYDOWN, k.0 as usize, 0);
    }
    fn mouse(&self, msg: u32, x: i32, y: i32) {
        self.post(msg, 0, (y << 16 | x) as isize);
    }
    /// The next event within 3 s
    fn event(&mut self) -> Option<Event> {
        let until = pacer::now() + 3000.0;
        while pacer::now() < until {
            if let Ok(e) = self.rx.try_recv() {
                return Some(e);
            }
            sleep_ms(5);
        }
        None
    }
    /// A key that changes a setting: the app is told, and the engine uses it itself
    fn changes(&mut self, k: VIRTUAL_KEY, what: &str, ok: impl Fn(&Settings) -> bool) {
        self.key(k);
        let told = matches!(self.event(), Some(Event::SettingsChanged(s)) if ok(&s));
        self.c.check(told && ok(&self.sh.settings()), what);
    }
    fn wait_original(&self, on: bool) -> bool {
        for _ in 0..100 {
            if self.sh.original() == on {
                return true;
            }
            sleep_ms(10);
        }
        false
    }
    fn wait(&self, s: u64, ready: impl Fn(&str, &str) -> bool) -> (String, String) {
        for _ in 0..s * 20 {
            let (status, stats) = self.sh.texts();
            if ready(&status, &stats) {
                break;
            }
            sleep_ms(50);
        }
        self.sh.texts()
    }
}

pub fn run(clip: &Path) -> anyhow::Result<i32> {
    anyhow::ensure!(std::env::var_os("NITID_DATA_DIR").is_some(), "set NITID_DATA_DIR to a temporary folder first");
    let clip = load_seq(clip)?;
    anyhow::ensure!(clip.len() > 1, "the clip needs more than one frame");
    let cfg = Settings { auto: false, frame_gen: false, match_refresh: false, audio: false, stats: true, fullscreen: false, ..Default::default() };
    let (tx, rx) = unbounded();
    let sh = Arc::new(Shared::new(cfg, tx));
    let s = sh.clone();
    std::thread::spawn(move || engine::run(s, true, Some(clip)));
    for _ in 0..200 {
        if sh.hwnd.load(Acquire) != 0 {
            break;
        }
        sleep_ms(50);
    }
    let mut t = Test { sh, rx, c: Checks::default() };
    let hwnd = HWND(t.sh.hwnd.load(Acquire) as _);
    t.c.check(!hwnd.is_invalid(), "the window exists");

    let (status, stats) = t.wait(5, |_, stats| stats.contains("fps"));
    println!("  {}", stats.replace('\n', "\n  "));
    t.c.check(status.is_empty() && stats.starts_with("1920x1080   30"), "a 30 fps clip on a 60 Hz signal is shown at 30 fps (repeats skipped)");

    t.key(VK_F2);
    let e = t.event();
    t.c.check(matches!(e, Some(Event::OpenSettings)), "F2 asks for the settings window");
    t.mouse(WM_CONTEXTMENU, 40, 50);
    let e = t.event();
    t.c.check(matches!(e, Some(Event::OpenMenu { x: 40, y: 50 })), "a right click asks for the menu there");
    t.changes(VK_S, "S goes on to AI 2x", |s| s.scaler == 4);
    t.changes(VK_U, "U goes on to Faithful+", |s| s.look == looks::FAITHFUL);
    t.changes(VK_V, "V turns vsync on", |s| s.vsync);
    t.changes(VK_V, "and off again", |s| !s.vsync);

    t.changes(VK_DOWN, "Down lowers the volume", |s| s.volume == 95 && !s.mute);
    t.changes(VK_N, "N mutes", |s| s.volume == 95 && s.mute);
    t.changes(VK_UP, "Up raises the volume and unmutes", |s| s.volume == 100 && !s.mute);

    // held, B shows the original; let go, or with the focus elsewhere, the picture is back; no setting changes
    let before = t.sh.settings();
    for (msg, wp) in [(WM_KEYUP, VK_B.0 as usize), (WM_KILLFOCUS, 0)] {
        t.key(VK_B);
        t.key(VK_B); // the key repeats
        let shown = t.wait_original(true);
        t.post(msg, wp, 0);
        t.c.check(shown && t.wait_original(false), "B shows the original while it is held");
    }
    t.c.check(*before == *t.sh.settings() && t.rx.try_recv().is_err(), "and no setting has changed");

    // masks: M, drag, M
    let (w, h) = {
        let mut r = Default::default();
        unsafe { GetClientRect(hwnd, &mut r)? };
        (r.right, r.bottom)
    };
    t.key(VK_M);
    t.mouse(WM_LBUTTONDOWN, w / 10, h / 10);
    t.mouse(WM_MOUSEMOVE, w / 4, h / 4);
    t.mouse(WM_LBUTTONUP, w / 2, h / 2);
    t.key(VK_M);
    let masks = match t.event() {
        Some(Event::SettingsChanged(s)) => s.fg_masks,
        _ => String::new(),
    };
    t.c.check(mask_editor::parse(&masks).len() == 1, format!("a mask drawn with the mouse is saved ({masks})"));

    // the app changes the settings
    let new = Settings { frame_gen: true, output_rate: 120, look: 0, ..(*t.sh.settings()).clone() };
    t.sh.set_settings(new);
    t.sh.command(Command::Apply { restart_device: false, relayout: true });
    t.wait(20, |_, stats| stats.contains("generated"));
    sleep_ms(4000);
    let (status, stats) = t.sh.texts();
    println!("  {}", stats.replace('\n', "\n  "));
    t.c.check(status.is_empty() && stats.contains("frame gen RIFE 4.22 lite on") && stats.contains("  generated "), "frame generation runs");
    // the developer keys write files only when asked for at the start
    let clips = crate::settings::data_dir().join("clips");
    let files = || std::fs::read_dir(&clips).map_or(0, |d| d.count());
    t.key(VK_F9);
    t.key(VK_F10);
    sleep_ms(500);
    t.c.check(files() == 0, "F9 and F10 do nothing without --dev");
    clip_grab::DEV.store(true, Release);
    sleep_ms(300);
    t.key(VK_F9);
    t.key(VK_F10);
    sleep_ms(1500);
    t.c.check(files() > 1, format!("with it they write their files ({})", files()));
    clip_grab::DEV.store(false, Release);
    let _ = std::fs::remove_dir_all(&clips);
    // the compare key does not touch the pacing
    let lag = |stats: &str| stats.split("   delay ").nth(1).and_then(|s| s.split(' ').next()?.parse::<f64>().ok()).unwrap_or(f64::NAN);
    t.key(VK_B);
    sleep_ms(3000);
    let held = t.sh.texts().1;
    t.post(WM_KEYUP, VK_B.0 as usize, 0);
    let same = (lag(&held) - lag(&stats)).abs() < 5.0;
    t.c.check(same && held.contains("  generated "), format!("frame generation goes on while B is held (delay {} ms, before {} ms)", lag(&held), lag(&stats)));
    // a card that is switched off in Windows: the picture says so, and its buttons work. Nothing on the PC is touched.
    *lock(&diagnose::PRETEND) = Some(Vec::new());
    let card = pnp::Device { id: r"USB\VID_0FD9&PID_0076\SERIAL".into(), name: "Game Capture HD60 S".into(), state: pnp::State::Disabled, driver: "1.1".into() };
    *lock(&NO_CARD) = Some(card);
    t.wait(3, |status, _| status.contains("disabled in Windows"));
    sleep_ms(200);
    let at = |t: &Test, a: Action| lock(&t.sh.buttons).iter().find(|b| b.0 == a).map(|(_, r)| (r[0] + r[2] / 2, r[1] + r[3] / 2)).unwrap_or_default();
    let done = || lock(&diagnose::PRETEND).clone().unwrap_or_default();
    let (enable, copy) = (at(&t, Action::EnableCard), at(&t, Action::CopyDiagnostics));
    t.c.check(enable != (0, 0) && copy != (0, 0) && done().is_empty(), "a disabled card is named, nothing happens by itself");
    t.mouse(WM_LBUTTONDOWN, enable.0, enable.1);
    t.mouse(WM_LBUTTONUP, 5, 5);
    sleep_ms(200);
    t.c.check(done().is_empty(), "nor when the mouse is let go elsewhere");
    t.mouse(WM_MOUSEMOVE, enable.0, enable.1);
    t.mouse(WM_LBUTTONDOWN, enable.0, enable.1);
    t.mouse(WM_LBUTTONUP, enable.0, enable.1);
    sleep_ms(300);
    t.c.check(done() == [r"enable USB\VID_0FD9&PID_0076\SERIAL"], "a click asks Windows to enable it, once");
    t.mouse(WM_LBUTTONDOWN, copy.0, copy.1);
    t.mouse(WM_LBUTTONUP, copy.0, copy.1);
    sleep_ms(300);
    let text = done().pop().unwrap_or_default();
    println!("  {}", text.replace('\n', "\n  "));
    t.c.check(text.contains("The capture card is disabled in Windows") && !text.contains("SERIAL"), "the diagnostics are copied, without the serial number");
    *lock(&NO_CARD) = None;
    t.wait(3, |status, _| status.is_empty());
    sleep_ms(200);
    t.c.check(t.sh.texts().0.is_empty() && lock(&t.sh.buttons).is_empty(), "gone once the picture is back");
    t.key(VK_F9); // the window still listens
    *lock(&diagnose::PRETEND) = None;
    sleep_ms(1500);
    // the graphics device goes away: the picture and frame generation come back by themselves
    for (how, what) in [(1, "the renderer's device"), (2, "the model's device")] {
        let shown = |t: &Test| t.sh.texts().1.contains("  generated ");
        LOSE.store(how, Release);
        sleep_ms(1500); // the stats of the second it happened in are out
        t.wait(20, |_, stats| stats.contains("  generated "));
        sleep_ms(2500);
        let (status, stats) = t.sh.texts();
        let fps: f64 = stats.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
        t.c.check(status.is_empty() && shown(&t) && fps > 50.0, format!("back after losing {what} ({fps} fps)"));
    }
    t.changes(VK_G, "G turns it off, and Auto stays off", |s| !s.frame_gen && !s.auto);
    t.wait(5, |_, stats| !stats.contains("frame gen"));
    t.c.check(!t.sh.texts().1.contains("frame gen"), "back to the direct path");

    let t0 = pacer::now();
    t.sh.command(Command::Run(Action::Quit));
    t.sh.wait_closed();
    let took = pacer::now() - t0;
    t.c.check(took < 3000.0, format!("closed in {took:.0} ms"));
    let e = t.event();
    t.c.check(matches!(e, Some(Event::Closed)), "the app is told that everything has stopped");
    Ok(t.c.result("enginetest"))
}
