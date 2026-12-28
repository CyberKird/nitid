//! The video window and everything around it (Program.cs, PreviewForm): a raw Win32 window on its own thread, keys and
//! mouse, settings pushed to the renderer, the text over the picture, the audio bridge's timing, and the shutdown order.

use crate::audio::{self, AudioBridge, Card};
use crate::card_audio::{CardAudio, Key};
use crate::diagnose::{self, CaptureProblem, Facts};
use crate::fg::live::DUMP;
use crate::fg::presenter::FgPresenter;
use crate::gdi::{self, Button, Image};
use crate::mask_editor::{self, MaskEditor};
use crate::render::Renderer;
use crate::settings::{LOOK_LUT, SHARPNESS_STEPS, Settings, sharpness_index, valid_rate};
use crate::util::{AtomicF32, lock, sleep_ms, tick64, wide};
use crate::{Action, Event, Fmt, capture, clip_grab, display_clock, display_mode, lat_log, looks, stats_log, watchdog};
use futures::channel::mpsc::UnboundedSender;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcess, HIGH_PRIORITY_CLASS, SetPriorityClass};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const TITLE: &str = "Nitid";
/// Posted to the video window: commands are waiting; the text over the picture may have changed
const WM_COMMANDS: u32 = WM_APP + 1;
const WM_HUD: u32 = WM_APP + 2;
/// Timers: hide the cursor, end the welcome tip, the monitors have settled after a change, end a short note
const T_CURSOR: usize = 1;
const T_TIP: usize = 2;
const T_MONITORS: usize = 3;
const T_NOTE: usize = 4;
const VOLUME_STEP: i32 = 5;
/// Held: the picture as it comes from the card
const ORIGINAL: VIRTUAL_KEY = VK_B;
/// The scalers in the order S goes through them: FSR 1 -> AI 2x -> bicubic -> pixel-exact -> bilinear
const SCALER_ORDER: [i32; 5] = [3, 4, 0, 1, 2];

pub fn process_setup() {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        timeBeginPeriod(1);
    }
}

/// Window and monitor sizes on this thread are physical pixels, whatever the process was started as
pub fn dpi_aware() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

pub enum Command {
    /// The settings changed (they are in Shared already): push them. restart_device reopens the capture, relayout moves
    /// the window.
    Apply { restart_device: bool, relayout: bool },
    Run(Action),
    Close,
}

/// What the picture says when there is a problem: "Short title\nWhat to do", and the technical part for the stats
#[derive(Clone, Default, PartialEq)]
struct Status {
    text: String,
    detail: String,
    /// a problem the user can act on: the card also says where the settings and the menu are
    help: bool,
    /// the capture card that is switched off in Windows
    enable: Option<String>,
}

#[derive(Clone, Default, PartialEq)]
enum Enabling {
    #[default]
    Not,
    /// Windows is asking the user, or doing it
    Now,
    Failed(String),
}

const COPIED: &str = "Diagnostics copied";

/// The card for a status: its text, and what can be clicked on it
fn card(s: &Status, stats: bool, enabling: &Enabling, copied: bool) -> (String, Vec<(Action, Button)>) {
    let detail = match (s.detail.as_str(), stats) {
        ("", _) => String::new(),
        (d, true) => format!("\n\n{d}"),
        _ => "\nPress I for details.".into(),
    };
    let failed = match enabling {
        Enabling::Failed(why) if s.enable.is_some() => format!("\nWindows did not enable it. {why}"),
        _ => String::new(),
    };
    let help = if s.help { "\nF2 settings  ·  right-click for the menu" } else { "" };
    let button = |label: &str, longest, main| Button { label: label.into(), longest, main, hot: false };
    let mut buttons = Vec::new();
    if s.enable.is_some() {
        let label = if *enabling == Enabling::Now { "Asking Windows..." } else { "Enable the card" };
        buttons.push((Action::EnableCard, button(label, "Asking Windows...", true)));
    }
    if s.help {
        buttons.push((Action::CopyDiagnostics, button(if copied { "Copied" } else { "Copy diagnostics" }, "Copy diagnostics", false)));
    }
    (format!("{}{failed}{detail}{help}", s.text), buttons)
}

/// --cardsheet: the cards of all these problems, as the window draws them
pub fn cards_for(problems: Vec<CaptureProblem>, scale: f32) -> Vec<Image> {
    let status = |p: CaptureProblem| Status { text: p.message, detail: p.detail, help: true, enable: p.enable };
    let one = |(i, p)| {
        let (text, buttons) = card(&status(p), i == 1, &Enabling::Not, false);
        let mut buttons: Vec<Button> = buttons.into_iter().map(|b| b.1).collect();
        buttons[0].hot = i == 1;
        gdi::overlay_card(&text, scale, true, &buttons)
    };
    problems.into_iter().enumerate().map(one).collect()
}

/// State shared by the window thread, the capture thread and the app's handle
pub struct Shared {
    cfg: Mutex<Arc<Settings>>,
    tx: UnboundedSender<Event>,
    commands: Mutex<VecDeque<Command>>,
    pub hwnd: AtomicIsize,
    running: AtomicBool,
    pub restart: AtomicBool,
    status: Mutex<Status>,
    stats: Mutex<String>,
    pub devices: Mutex<Vec<String>>,
    /// the one that is open, or was last
    pub card: Mutex<Card>,
    /// the settings window opened: read the audio devices again
    pub names_wanted: AtomicBool,
    pub formats: Mutex<Vec<Fmt>>,
    /// Capture arrival -> Present returned, averaged over the frames that show new content (~0.7 s), -1 = not measured
    /// yet. The audio bridge follows it so the sound waits for the picture. Written by the capture thread only.
    video_delay: AtomicF32,
    pub audio: CardAudio<AudioBridge>,
    /// how loud the output plays it (Settings::gain); the card's stream has no part in that
    gain: Arc<AtomicF32>,
    /// the frame generation present thread, once it exists
    pub presenter: Mutex<Option<Arc<FgPresenter>>>,
    closed: (Mutex<bool>, Condvar),
    /// how switching the card on is going: the button's text, and what went wrong
    enabling: Mutex<Enabling>,
    /// the buttons on the picture, in client pixels; the window thread's
    pub buttons: Mutex<Vec<(Action, [i32; 4])>>,
    /// --enginetest: the renderer's controls
    ctl: Mutex<Option<Arc<crate::render::Controls>>>,
}

impl Shared {
    pub fn new(settings: Settings, tx: UnboundedSender<Event>) -> Shared {
        let status = Status { text: "Starting Nitid\nOpening the capture card.".into(), ..Default::default() };
        let gain = Arc::new(AtomicF32::new(settings.gain()));
        Shared {
            gain,
            cfg: Mutex::new(Arc::new(settings)),
            tx,
            commands: Mutex::default(),
            hwnd: AtomicIsize::new(0),
            running: AtomicBool::new(true),
            restart: AtomicBool::new(false),
            status: Mutex::new(status),
            stats: Mutex::default(),
            devices: Mutex::default(),
            card: Mutex::default(),
            names_wanted: AtomicBool::new(true),
            formats: Mutex::default(),
            video_delay: AtomicF32::new(-1.0),
            audio: CardAudio::new(),
            presenter: Mutex::new(None),
            closed: (Mutex::new(false), Condvar::new()),
            enabling: Mutex::default(),
            buttons: Mutex::default(),
            ctl: Mutex::default(),
        }
    }

    pub fn running(&self) -> bool {
        self.running.load(Acquire)
    }

    pub fn settings(&self) -> Arc<Settings> {
        lock(&self.cfg).clone()
    }

    pub fn set_settings(&self, s: Settings) {
        self.gain.set(s.gain());
        *lock(&self.cfg) = Arc::new(s);
    }

    /// The engine itself changes a setting: the app saves it
    pub fn change(&self, f: impl FnOnce(&mut Settings)) {
        let new = {
            let mut cfg = lock(&self.cfg);
            f(Arc::make_mut(&mut cfg));
            self.gain.set(cfg.gain());
            cfg.clone()
        };
        self.send(Event::SettingsChanged(Box::new((*new).clone())));
    }

    fn send(&self, e: Event) {
        let _ = self.tx.unbounded_send(e);
    }

    pub fn command(&self, c: Command) {
        lock(&self.commands).push_back(c);
        self.post(WM_COMMANDS);
    }

    fn post(&self, message: u32) {
        let h = self.hwnd.load(Acquire);
        if h != 0 {
            let _ = unsafe { PostMessageW(Some(HWND(h as _)), message, WPARAM(0), LPARAM(0)) };
        }
    }

    /// text "" = nothing to say; called for every frame, so it does nothing when nothing changed
    pub fn set_status(&self, text: &str, detail: &str, help: bool) {
        let mut s = lock(&self.status);
        if s.text == text && s.detail == detail {
            return;
        }
        *s = Status { text: text.into(), detail: detail.into(), help: help && !text.is_empty(), enable: None };
        drop(s);
        self.post(WM_HUD);
    }

    pub fn set_problem(&self, p: CaptureProblem) {
        let new = Status { text: p.message, detail: p.detail, help: true, enable: p.enable };
        let mut s = lock(&self.status);
        if *s != new {
            *s = new;
            drop(s);
            self.post(WM_HUD);
        }
    }

    pub fn disabled_card(&self) -> Option<String> {
        lock(&self.status).enable.clone()
    }

    pub fn set_stats(&self, text: String) {
        *lock(&self.stats) = text;
        if self.settings().stats {
            self.post(WM_HUD);
        }
    }

    pub fn set_devices(&self, l: Vec<String>) {
        if std::mem::replace(&mut *lock(&self.devices), l.clone()) != l {
            self.send(Event::DevicesChanged);
        }
    }

    pub fn set_card(&self, c: Card) {
        let old = std::mem::replace(&mut *lock(&self.card), c.clone());
        if old.name != c.name {
            self.send(Event::DevicesChanged);
        }
    }

    pub fn set_formats(&self, l: Vec<Fmt>) {
        if std::mem::replace(&mut *lock(&self.formats), l.clone()) != l {
            self.send(Event::DevicesChanged);
        }
    }

    /// A frame with new content was shown delay_ms after its capture
    pub fn presented(&self, delay_ms: f64) {
        let (ms, old) = (delay_ms as f32, self.video_delay.get());
        self.video_delay.set(if old < 0.0 { ms } else { old + (ms - old) * 0.05 });
    }

    /// What the audio should wait: the video delay plus the user's offset when sync is on, nothing when off (-1 = not
    /// measured yet)
    fn audio_target(&self, cfg: &Settings) -> f64 {
        let v = self.video_delay.get() as f64;
        if !cfg.audio_sync {
            0.0
        } else if v < 0.0 {
            -1.0
        } else {
            (v + cfg.audio_offset_ms as f64).max(0.0)
        }
    }

    /// Once a second from the capture thread: the bridge follows the video delay; its line for the stats. Never waits: the
    /// bridge is locked while it opens and closes.
    pub fn audio_line(&self, cfg: &Settings) -> String {
        let line = |a: Result<&AudioBridge, &str>| -> Result<String, String> {
            let a = a?;
            let _ = a.note()?;
            a.set_video_delay(self.audio_target(cfg));
            let (delay, cushion, underruns, db) = a.stats();
            let video = self.video_delay.get();
            let sync = match (cfg.audio_sync, cfg.audio_offset_ms) {
                (false, _) => "sync off".into(),
                (_, 0) => format!("video {video:.0} ms"),
                (_, off) => format!("video {video:.0} ms {off:+} ms"),
            };
            let under = if underruns > 0 { format!("   underruns {underruns}") } else { String::new() };
            let loud = match (cfg.mute, cfg.volume) {
                (true, _) => "   muted".into(),
                (_, 100) => String::new(),
                (_, v) => format!("   volume {v} %"),
            };
            Ok(format!("audio {db:.0} dB{loud}   delay {delay:.0} ms ({sync})   buffer {cushion:.0} ms{under}"))
        };
        self.audio.peek(line).map_or("audio: opening or closing".into(), |r| r.unwrap_or_else(|why| why))
    }

    /// The window can be seen (as far as Windows knows): there and not minimized
    pub fn visible(&self) -> bool {
        let h = HWND(self.hwnd.load(Acquire) as _);
        !h.is_invalid() && unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
    }

    /// The thread that opens and looks after the audio, a few times a second (card_audio.rs decides when); failure only
    /// shows in the stats
    fn run_audio(&self) {
        while self.running() {
            let cfg = self.settings();
            let card = lock(&self.card).clone();
            let open = |(input, output): &Key| AudioBridge::new(&card, input, output, self.audio_target(&cfg).max(0.0), self.gain.clone());
            self.audio.step(audio_key(&cfg), tick64(), open);
            // listing the devices also touches the capture card's audio endpoint: only once the video is steady
            if self.names_wanted.load(Acquire)
                && let Some(changed) = self.audio.while_steady(audio::read_names)
            {
                self.names_wanted.store(false, Release);
                if changed {
                    self.send(Event::DevicesChanged);
                }
            }
            sleep_ms(200);
        }
    }

    /// --enginetest: the compare key is held
    pub fn original(&self) -> bool {
        lock(&self.ctl).as_ref().is_some_and(|c| c.original.load(Acquire))
    }

    /// --enginetest: (status, stats) as they would be drawn
    pub fn texts(&self) -> (String, String) {
        (lock(&self.status).text.clone(), lock(&self.stats).clone())
    }

    fn close_done(&self) {
        *lock(&self.closed.0) = true;
        self.closed.1.notify_all();
    }

    /// Waits until close() is through. Bounded: the caller may own windows that ours are waiting for.
    pub fn wait_closed(&self) {
        let _ = self.closed.1.wait_timeout_while(lock(&self.closed.0), Duration::from_secs(10), |done| !*done);
    }
}

/// What the card's audio is opened with. Anything else about the sound must stay out of here: a change of the input closes
/// and opens the card's stream.
fn audio_key(cfg: &Settings) -> Option<Key> {
    cfg.audio.then(|| (cfg.audio_in.clone(), cfg.audio_out.clone()))
}

/// The key as Windows sends it, with its modifiers, to the shortcut it is
fn action_for(key: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> Option<Action> {
    if alt && !ctrl && !shift && key == VK_RETURN {
        return Some(Action::Fullscreen);
    }
    if ctrl || shift || alt {
        return None;
    }
    Some(match key {
        VK_ESCAPE => Action::Escape,
        VK_M => Action::EditMasks,
        VK_F2 => Action::OpenSettings,
        VK_F9 => Action::SaveClip,
        VK_F10 => Action::DumpFrames,
        VK_F | VK_F11 => Action::Fullscreen,
        VK_L => Action::LosslessScalingWindow,
        VK_V => Action::Vsync,
        VK_S => Action::CycleScaler,
        VK_R => Action::CycleSharpness,
        VK_U => Action::CycleLook,
        VK_D => Action::SkipDupes,
        VK_G => Action::ToggleFrameGen,
        VK_A => Action::ToggleAuto,
        VK_O => Action::CycleRate,
        VK_P => Action::ToggleTestMode,
        VK_H => Action::SteadyHud,
        VK_K => Action::CyclePace,
        VK_E => Action::Exclusive,
        VK_I => Action::Stats,
        VK_T => Action::TopMost,
        VK_X => Action::LowLag,
        VK_N => Action::Mute,
        VK_UP => Action::VolumeUp,
        VK_DOWN => Action::VolumeDown,
        _ => return None,
    })
}

/// The settings after a shortcut that changes them, and whether the window has to move; None for the other shortcuts
fn changed_by(a: Action, s: &Settings) -> Option<(Settings, bool)> {
    let mut s = s.clone();
    let mut relayout = false;
    match a {
        Action::Fullscreen => (s.fullscreen, relayout) = (true, true),
        Action::LosslessScalingWindow => (s.fullscreen, relayout) = (false, true),
        Action::Vsync => s.vsync = !s.vsync,
        Action::CycleScaler => {
            let at = SCALER_ORDER.iter().position(|v| *v == s.scaler).map_or(0, |i| i + 1);
            s.scaler = SCALER_ORDER[at % SCALER_ORDER.len()];
        }
        Action::CycleSharpness => s.fsr_sharpness = SHARPNESS_STEPS[(sharpness_index(s.fsr_sharpness) + 1) % SHARPNESS_STEPS.len()],
        Action::CycleLook => looks::cycle(&mut s),
        Action::SkipDupes => s.skip_dupes = !s.skip_dupes,
        // the frame generation choices made by hand turn Auto off
        Action::ToggleFrameGen => (s.frame_gen, s.auto) = (!s.frame_gen, false),
        Action::ToggleTestMode => (s.fg_test, s.auto) = (!s.fg_test, false),
        Action::CycleRate => {
            s.output_rate = match s.output_rate {
                60 => 90,
                90 => 120,
                _ => 60,
            };
            s.auto = false;
        }
        Action::ToggleAuto => s.set_auto(!s.auto),
        Action::SteadyHud => s.steady_hud = !s.steady_hud,
        Action::CyclePace => s.pace_mode = (s.pace_mode.clamp(0, 2) + 1) % 3,
        Action::Exclusive => s.exclusive = !s.exclusive,
        Action::Stats => s.stats = !s.stats,
        Action::TopMost => s.top_most = !s.top_most,
        Action::LowLag => s.fg_low_lag = !s.fg_low_lag,
        Action::Mute => s.mute = !s.mute,
        // to the next 5, and louder also means audible again
        Action::VolumeUp => (s.volume, s.mute) = ((s.volume / VOLUME_STEP + 1) * VOLUME_STEP, false),
        Action::VolumeDown => s.volume = (s.volume - 1).max(0) / VOLUME_STEP * VOLUME_STEP,
        Action::Escape | Action::EditMasks | Action::OpenSettings | Action::SaveClip | Action::DumpFrames | Action::EnableCard
        | Action::CopyDiagnostics | Action::Quit => return None,
    }
    s.volume = s.volume.clamp(0, 100);
    Some((s, relayout))
}

/// The sound after a volume key, in a few words for the picture
fn sound_note(s: &Settings) -> String {
    let now = if s.mute { "Muted".into() } else { format!("Volume {} %", s.volume) };
    if s.audio { now } else { now + "\nThe card's sound is off: F2, Play capture audio." }
}

/// The window thread's own state. Messages re-enter the window procedure (SetWindowPos sends more of them), so every field
/// is a cell and no borrow is held across a Windows call.
struct Window {
    sh: Arc<Shared>,
    hwnd: HWND,
    r: Arc<Renderer>,
    capture: Cell<Option<JoinHandle<()>>>,
    masks: RefCell<MaskEditor>,
    tip: Cell<&'static str>,
    /// what a key just did, for a moment
    note: RefCell<String>,
    /// what the overlay was drawn from (centred, dpi, text, buttons, window size), to draw it only when it changes
    shown_overlay: RefCell<(bool, u32, String, Vec<Button>, (i32, i32))>,
    /// the button under the mouse, and the one the left button went down on
    hot: Cell<Option<Action>>,
    armed: Cell<Option<Action>>,
    title: RefCell<String>,
    cursor_hidden: Cell<bool>,
    double_click: Cell<bool>,
    top_most: Cell<bool>,
    lut: RefCell<String>,
    /// the monitors when the window was last put in its place
    monitors: RefCell<Vec<display_mode::Screen>>,
}

/// The window thread. clip: --enginetest, frames from a file instead of a card, and the window is never shown.
pub fn run(sh: Arc<Shared>, first_run: bool, clip: Option<Vec<Vec<u8>>>) {
    dpi_aware();
    if let Err(e) = open(&sh, first_run, clip) {
        let text = wide(&format!("Nitid could not start: {e:#}\n\nUpdate the graphics driver and try again."));
        unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Nitid"), MB_OK | MB_ICONERROR) };
        sh.running.store(false, Release);
        sh.close_done();
        sh.send(Event::Closed);
        return;
    }
    let mut m = MSG::default();
    while unsafe { GetMessageW(&mut m, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn create_window(place: RECT) -> windows::core::Result<HWND> {
    unsafe {
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        let exe = wide(&std::env::current_exe().unwrap_or_default().to_string_lossy());
        let (mut big, mut small) = (HICON::default(), HICON::default());
        ExtractIconExW(PCWSTR(exe.as_ptr()), 0, Some(&mut big), Some(&mut small), 1);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: module,
            hIcon: big,
            hIconSm: small,
            lpszClassName: w!("NitidVideo"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let r = place;
        let style = WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
        CreateWindowExW(
            WS_EX_APPWINDOW, class.lpszClassName, w!("Nitid"), style, r.left, r.top, r.right - r.left, r.bottom - r.top, None,
            None, Some(module), None,
        )
    }
}

fn open(sh: &Arc<Shared>, first_run: bool, clip: Option<Vec<Vec<u8>>>) -> anyhow::Result<()> {
    let screen = target_screen(sh);
    let cfg = sh.settings();
    if clip.is_none() {
        // now, before there is a window or an open card: a mode change blanks the screen
        match_refresh(&cfg, screen.as_ref());
    }
    let hwnd = create_window(target_rect(&cfg, screen.as_ref()))?;
    let (w, h) = client_size(hwnd);
    let r = Arc::new(Renderer::new(hwnd, w, h, cfg.waitable_swap_chain)?);
    lat_log::set_marker(cfg.latency_marker);
    lat_log::enable(cfg.latency_log);
    display_clock::start(r.output());

    let welcome = "Welcome to Nitid\nRight-click for the menu  ·  F2 settings  ·  F fullscreen  ·  Esc quit";
    // the window lives as long as the process
    let win: &'static Window = Box::leak(Box::new(Window {
        sh: sh.clone(),
        hwnd,
        r: r.clone(),
        capture: Cell::new(None),
        masks: RefCell::default(),
        tip: Cell::new(if first_run { welcome } else { "" }),
        note: RefCell::default(),
        shown_overlay: RefCell::default(),
        hot: Cell::new(None),
        armed: Cell::new(None),
        title: RefCell::new(TITLE.into()),
        cursor_hidden: Cell::new(false),
        double_click: Cell::new(false),
        top_most: Cell::new(cfg.top_most),
        lut: RefCell::default(),
        monitors: RefCell::new(display_mode::screens()),
    }));
    win.push_picture(&cfg);
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, win as *const Window as isize) };
    sh.hwnd.store(hwnd.0 as isize, Release);
    let (s, idle) = (sh.clone(), r.clone());
    std::thread::Builder::new().name("idle presenter".into()).spawn(move || idle_presenter(&s, &idle))?;
    let (s, capture) = (sh.clone(), std::thread::Builder::new().name("capture".into()));
    if let Some(clip) = clip {
        *lock(&sh.ctl) = Some(r.ctl.clone());
        win.capture.set(Some(capture.spawn(move || capture::run_clip(s, r, clip))?));
        win.update_hud();
        win.drain();
        return Ok(());
    }
    win.capture.set(Some(capture.spawn(move || capture::run(s, r))?));
    watchdog::start(sh.clone())?;
    let s = sh.clone();
    std::thread::Builder::new().name("audio".into()).spawn(move || s.run_audio())?;

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        // a freshly started process may not get foreground rights: topmost for a moment brings it up
        place(hwnd, true);
        place(hwnd, cfg.top_most);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), T_CURSOR, 1500, None);
        if first_run {
            SetTimer(Some(hwnd), T_TIP, 12000, None); // the welcome tip stays a while, then goes for good
        }
    }
    win.update_hud();
    win.drain(); // what the app asked for before the window existed
    Ok(())
}

fn place(hwnd: HWND, top_most: bool) {
    let after = if top_most { HWND_TOPMOST } else { HWND_NOTOPMOST };
    let _ = unsafe { SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut r) };
    (r.right, r.bottom)
}

/// The chosen monitor (display_mode::pick); keeps the settings up to date with what Windows calls it now
fn target_screen(sh: &Shared) -> Option<display_mode::Screen> {
    let with_id = |s: display_mode::Screen| {
        let id = display_mode::monitor_id(&s.device);
        (s, id)
    };
    let all: Vec<_> = display_mode::screens().into_iter().map(with_id).collect();
    let cfg = sh.settings();
    let (screen, new) = display_mode::pick(&all, &cfg.monitor, &cfg.monitor_id);
    if let Some((monitor, id)) = new {
        sh.change(|s| (s.monitor, s.monitor_id) = (monitor, id));
    }
    screen
}

/// The monitor to a multiple of the output rate, or back to its own (display_mode.rs does it only when that changes)
fn match_refresh(cfg: &Settings, screen: Option<&display_mode::Screen>) {
    let fps = match (cfg.match_refresh && cfg.fullscreen, cfg.frame_gen, cfg.auto) {
        (false, ..) => 0,
        (_, false, _) => 60,
        (_, _, true) => 120,
        _ => valid_rate(cfg.output_rate),
    };
    if let Some(s) = screen {
        display_mode::match_rate(&s.device, fps);
    }
}

/// Fullscreen, or an exact 1920x1080 borderless window (not exclusive fullscreen) so Lossless Scaling can capture it
fn target_rect(cfg: &Settings, screen: Option<&display_mode::Screen>) -> RECT {
    let r = screen.map_or(RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, |s| s.rect);
    if cfg.fullscreen {
        return r;
    }
    let (x, y) = (r.left + (r.right - r.left - 1920) / 2, r.top + (r.bottom - r.top - 1080) / 2);
    RECT { left: x, top: y, right: x + 1920, bottom: y + 1080 }
}

/// No new picture for 100 ms (no signal, a stalled card, a paused game): show the last one again at about 30 Hz so the
/// overlay, status card and setting changes still appear. Never runs while frames arrive (it needs the idle time first).
/// With "Skip repeated frames" a still picture is deliberately not presented again, except once for every such change.
fn idle_presenter(sh: &Shared, r: &Renderer) {
    while sh.running() {
        sleep_ms(33);
        if let Some(mut c) = r.try_lock() {
            let _ = c.idle(sh.settings().skip_dupes);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let win = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Window;
        if let Some(win) = win.as_ref()
            && let Some(r) = win.message(msg, wp, lp)
        {
            return r;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

impl Window {
    /// None = the default handling
    fn message(&self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let at = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
        match msg {
            WM_COMMANDS => self.drain(),
            // the window keeps its own size on a DPI change: it is the monitor's, or exactly 1920x1080
            WM_HUD | WM_DPICHANGED => self.update_hud(),
            WM_SIZE => {
                let (w, h) = (lp.0 & 0xFFFF, lp.0 >> 16 & 0xFFFF);
                if w > 0 && h > 0 {
                    self.r.ctl.set_target(w as i32, h as i32); // 0 x 0 = minimized
                    self.update_hud(); // the buttons move with the middle
                }
            }
            WM_ERASEBKGND => return Some(LRESULT(1)), // the swap chain paints everything
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
                let (key, mods) = (VIRTUAL_KEY(wp.0 as u16), (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU)));
                if key == ORIGINAL && mods == (false, false, false) {
                    self.show_original(true);
                } else if key == VK_N && lp.0 & 1 << 30 != 0 {
                    // held down: mute once, not on and off
                } else {
                    self.run(action_for(key, mods.0, mods.1, mods.2)?);
                }
            }
            WM_KEYUP | WM_SYSKEYUP if VIRTUAL_KEY(wp.0 as u16) == ORIGINAL => self.show_original(false),
            // the key is let go in another window: nobody would tell
            WM_KILLFOCUS => {
                self.show_original(false);
                return None;
            }
            // Exclusive fullscreen is dropped whenever the window loses focus (menus, settings, Alt+Tab) and restored on
            // return
            WM_ACTIVATE => {
                let cfg = self.sh.settings();
                self.r.ctl.exclusive.store(wp.0 & 0xFFFF != 0 && cfg.exclusive && cfg.fullscreen, Release);
                return None;
            }
            WM_SETCURSOR if lp.0 & 0xFFFF == HTCLIENT as isize => {
                self.set_cursor();
                return Some(LRESULT(1));
            }
            WM_TIMER if wp.0 == T_CURSOR => {
                if !lock(&self.sh.buttons).is_empty() {
                    return Some(LRESULT(0)); // something to click: the cursor stays, the timer goes on
                }
                let mut p = POINT::default();
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_CURSOR);
                    self.cursor_hidden.set(true);
                    if GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == self.hwnd {
                        self.set_cursor();
                    }
                }
            }
            WM_TIMER if wp.0 == T_NOTE => {
                let _ = unsafe { KillTimer(Some(self.hwnd), T_NOTE) };
                self.note.take();
                self.update_hud();
            }
            WM_TIMER if wp.0 == T_TIP => {
                let _ = unsafe { KillTimer(Some(self.hwnd), T_TIP) };
                self.tip.set("");
                self.update_hud();
            }
            // Several of these come while Windows moves things around, and one for every change of the refresh rate, our own
            // too: look once it is quiet
            WM_DISPLAYCHANGE => {
                unsafe { SetTimer(Some(self.hwnd), T_MONITORS, 700, None) };
                return None;
            }
            WM_TIMER if wp.0 == T_MONITORS => {
                unsafe {
                    if IsIconic(self.hwnd).as_bool() {
                        return Some(LRESULT(0)); // the timer goes on until the window is back
                    }
                    let _ = KillTimer(Some(self.hwnd), T_MONITORS);
                }
                if self.sh.running() && *self.monitors.borrow() != display_mode::screens() {
                    self.settle(&self.sh.settings(), true);
                }
            }
            WM_MOUSEMOVE => {
                if self.cursor_hidden.replace(false) {
                    self.set_cursor();
                }
                unsafe { SetTimer(Some(self.hwnd), T_CURSOR, 1500, None) };
                self.point(self.button_at(at));
                self.edit(|m, size| m.moved(at, size));
            }
            WM_MOUSELEAVE => self.point(None),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if self.button_at(at).is_some() => self.armed.set(self.button_at(at)),
            WM_LBUTTONUP if self.armed.get().is_some() => {
                if let Some(a) = self.armed.take().filter(|a| self.button_at(at) == Some(*a)) {
                    self.run(a);
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.double_click.set(msg == WM_LBUTTONDBLCLK);
                unsafe { SetCapture(self.hwnd) };
                self.edit(|m, _| m.left_down(at));
            }
            WM_LBUTTONUP => {
                let _ = unsafe { ReleaseCapture() };
                let (w, h) = client_size(self.hwnd);
                let inside = (0..w).contains(&at.0) && (0..h).contains(&at.1);
                if self.double_click.replace(false) && inside && !self.masks.borrow().editing {
                    let fullscreen = self.sh.settings().fullscreen;
                    self.run(if fullscreen { Action::LosslessScalingWindow } else { Action::Fullscreen });
                }
                self.edit(|m, size| m.left_up(at, size));
            }
            WM_RBUTTONDOWN => self.edit(|m, size| m.right_down(at, size)),
            WM_CONTEXTMENU => {
                let (mut x, mut y) = at;
                if lp.0 as i32 == -1 {
                    // the menu key: the middle of the window
                    let mut r = RECT::default();
                    let _ = unsafe { GetWindowRect(self.hwnd, &mut r) };
                    (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
                }
                if !self.masks.borrow().editing {
                    self.sh.send(Event::OpenMenu { x, y });
                }
            }
            WM_CLOSE => self.close(),
            WM_ENDSESSION if wp.0 != 0 => self.close(),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn set_cursor(&self) {
        let shape = if self.hot.get().is_some() { IDC_HAND } else { IDC_ARROW };
        unsafe { SetCursor(if self.cursor_hidden.get() { None } else { LoadCursorW(None, shape).ok() }) };
    }

    /// The button of the card on the picture at a place in the window
    fn button_at(&self, p: (i32, i32)) -> Option<Action> {
        let has = |r: &[i32; 4]| (r[0]..r[0] + r[2]).contains(&p.0) && (r[1]..r[1] + r[3]).contains(&p.1);
        lock(&self.sh.buttons).iter().find(|(_, r)| has(r)).map(|b| b.0)
    }

    fn point(&self, a: Option<Action>) {
        if self.hot.replace(a) == a {
            return;
        }
        if a.is_some() {
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            let _ = unsafe { TrackMouseEvent(&mut t) };
        }
        self.set_cursor();
        self.update_hud();
    }

    /// The user asked for it: Windows wants a yes from them before anything happens
    fn enable_card(&self) {
        let Some(id) = self.sh.disabled_card() else { return };
        if std::mem::replace(&mut *lock(&self.sh.enabling), Enabling::Now) == Enabling::Now {
            return;
        }
        self.update_hud();
        let (sh, owner) = (self.sh.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let done = diagnose::enable(&id, owner);
            if done == Ok(true) {
                sh.restart.store(true, Release); // look for the card now, not after the pause
            }
            *lock(&sh.enabling) = done.err().map_or(Enabling::Not, Enabling::Failed);
            sh.post(WM_HUD);
        });
    }

    fn copy_diagnostics(&self) {
        let (cfg, status) = (self.sh.settings(), lock(&self.sh.status).clone());
        // names of sound devices and LUT files are the user's own
        let mut shown = (*cfg).clone();
        let chosen = |s: &mut String, default: &str| if s != default { *s = "chosen".into() };
        chosen(&mut shown.audio_in, crate::settings::DEFAULT_AUDIO_IN);
        chosen(&mut shown.audio_out, "");
        chosen(&mut shown.look_lut, "");
        chosen(&mut shown.monitor_id, "");
        let mut private = vec![cfg.audio_out.clone(), cfg.look_lut.clone(), cfg.look_lut.trim_end_matches(".cube").to_string()];
        if cfg.audio_in != crate::settings::DEFAULT_AUDIO_IN {
            private.push(cfg.audio_in.clone());
        }
        let text = diagnose::report(&Facts {
            saved: cfg.device.clone(),
            devices: lock(&self.sh.devices).clone(),
            formats: lock(&self.sh.formats).len(),
            status: status.text,
            detail: status.detail,
            stats: lock(&self.sh.stats).clone(),
            settings: serde_json::to_string(&shown).unwrap_or_default(),
            private,
        });
        let done = diagnose::copy(&text, self.hwnd.0 as isize);
        self.say(if done { COPIED.into() } else { "The clipboard is in use, try again".into() });
    }

    fn drain(&self) {
        loop {
            let c = lock(&self.sh.commands).pop_front();
            match c {
                Some(Command::Apply { restart_device, relayout }) => self.apply(restart_device, relayout),
                Some(Command::Run(a)) => self.run(a),
                Some(Command::Close) => self.close(),
                None => return,
            }
        }
    }

    /// Every keyboard shortcut; the right-click menu runs its items through here too
    fn run(&self, a: Action) {
        if !self.sh.running() {
            return;
        }
        if let Some((new, relayout)) = changed_by(a, &self.sh.settings()) {
            let sound = matches!(a, Action::Mute | Action::VolumeUp | Action::VolumeDown);
            let note = sound.then(|| sound_note(&new));
            self.sh.change(|s| *s = new);
            match note {
                Some(text) => self.say(text), // nothing else to push: the output reads the gain by itself
                None => self.apply(false, relayout),
            }
            return;
        }
        match a {
            Action::Escape if self.masks.borrow().editing => self.toggle_masks(),
            Action::Escape | Action::Quit => self.close(),
            Action::EditMasks => self.toggle_masks(),
            Action::OpenSettings => self.sh.send(Event::OpenSettings),
            Action::SaveClip | Action::DumpFrames if !clip_grab::DEV.load(Acquire) => {}
            Action::SaveClip => clip_grab::save(),
            Action::EnableCard => self.enable_card(),
            Action::CopyDiagnostics => self.copy_diagnostics(),
            _ => DUMP.store(1, Release), // DumpFrames: real + generated frames (fg/live.rs)
        }
    }

    /// A few words on the picture for a moment
    fn say(&self, text: String) {
        self.note.replace(text);
        unsafe { SetTimer(Some(self.hwnd), T_NOTE, 1500, None) };
        self.update_hud();
    }

    /// Before / after: the picture without the look, the sharpening and the AI upscale while the key is held. Only the last
    /// step before the screen changes, so frame generation and the settings do not notice.
    fn show_original(&self, on: bool) {
        if self.r.ctl.original.swap(on, AcqRel) != on {
            self.r.ctl.redraw.store(true, Release);
            self.update_hud();
        }
    }

    /// Settings that only the renderer reads
    fn push_picture(&self, cfg: &Settings) {
        let c = &self.r.ctl;
        c.vsync.store(cfg.vsync, Release);
        c.scaler.store(cfg.scaler, Release);
        c.sharpness.set(cfg.fsr_sharpness);
        c.cnn_sharpen.store(cfg.cnn_sharpen, Release);
        c.chroma_cubic.store(cfg.chroma_cubic, Release);
        c.denoise.store(cfg.denoise, Release);
        c.look_amount.set(cfg.look_amount);
        // the LUT file is (re)loaded only when its name changes
        let want = if cfg.look == LOOK_LUT { cfg.look_lut.as_str() } else { "" };
        if *self.lut.borrow() != want {
            self.lut.replace(want.into());
            let _ = self.r.set_lut(looks::lut_path(want).as_deref());
        }
        c.look.store(cfg.look, Release);
        if !self.masks.borrow().editing {
            *lock(&c.masks) = mask_editor::active(cfg);
        }
        c.redraw.store(true, Release);
    }

    /// The right refresh on the chosen monitor, and the window in its place there
    fn settle(&self, cfg: &Settings, relayout: bool) {
        let screen = target_screen(&self.sh);
        match_refresh(cfg, screen.as_ref());
        if !relayout {
            return;
        }
        self.monitors.replace(display_mode::screens());
        let (want, mut now) = (target_rect(cfg, screen.as_ref()), RECT::default());
        let _ = unsafe { GetWindowRect(self.hwnd, &mut now) };
        if want != now {
            let (w, h) = (want.right - want.left, want.bottom - want.top);
            let _ = unsafe { SetWindowPos(self.hwnd, None, want.left, want.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
        }
    }

    /// Single entry point for every setting change: push it to the renderer, the window, the audio and the monitor
    fn apply(&self, restart_device: bool, relayout: bool) {
        if !self.sh.running() {
            return;
        }
        let cfg = self.sh.settings();
        lat_log::set_marker(cfg.latency_marker);
        lat_log::enable(cfg.latency_log);
        self.push_picture(&cfg);
        let active = unsafe { GetForegroundWindow() } == self.hwnd;
        self.r.ctl.exclusive.store(cfg.exclusive && cfg.fullscreen && active, Release);
        if self.top_most.replace(cfg.top_most) != cfg.top_most {
            place(self.hwnd, cfg.top_most);
        }
        self.settle(&cfg, relayout);
        self.update_hud();
        if restart_device {
            self.sh.restart.store(true, Release);
        }
    }

    /// What the picture shows on top: the mask editor's hint, else a problem/status card in the middle (with how to fix it,
    /// and its technical detail when stats are on), else what a key just did, else the first-run tip, else the stats.
    /// Rasterised only when it changes.
    /// Drawn in the picture: a window on top would stop FreeSync.
    fn update_hud(&self) {
        let cfg = self.sh.settings();
        let status = lock(&self.sh.status).clone();
        let stats = if cfg.stats { lock(&self.sh.stats).clone() } else { String::new() };
        let hint = self.masks.borrow().hint();
        let center = hint.is_none() && !status.text.is_empty();
        let mut buttons = Vec::new();
        let text = if let Some(h) = hint {
            h
        } else if center {
            let text;
            (text, buttons) = card(&status, cfg.stats, &lock(&self.sh.enabling), *self.note.borrow() == COPIED);
            text
        } else if self.r.ctl.original.load(Acquire) {
            "Original".into()
        } else if !self.note.borrow().is_empty() {
            self.note.borrow().clone()
        } else if !self.tip.get().is_empty() {
            self.tip.get().into()
        } else {
            stats.clone()
        };
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        let (actions, mut buttons): (Vec<Action>, Vec<Button>) = buttons.into_iter().unzip();
        for (a, b) in actions.iter().zip(&mut buttons) {
            b.hot = self.hot.get() == Some(*a);
        }
        let key = (center, dpi, text, buttons, client_size(self.hwnd));
        if *self.shown_overlay.borrow() != key {
            let places = self.r.ctl.set_card(&key.2, dpi as f32 / 96.0, center, &key.3);
            *lock(&self.sh.buttons) = actions.into_iter().zip(places).collect();
            self.shown_overlay.replace(key);
        }
        // also readable from the taskbar
        let title = match stats.lines().next() {
            Some(first) if status.text.is_empty() => format!("{TITLE} - {first}"),
            _ => TITLE.into(),
        };
        if *self.title.borrow() != title {
            let text = wide(&title);
            self.title.replace(title);
            let _ = unsafe { SetWindowTextW(self.hwnd, PCWSTR(text.as_ptr())) };
        }
    }

    /// Mouse input for the mask editor; f says whether the rectangles changed
    fn edit(&self, f: impl FnOnce(&mut MaskEditor, (i32, i32)) -> bool) {
        let size = client_size(self.hwnd);
        let mut m = self.masks.borrow_mut();
        if m.editing && f(&mut m, size) {
            drop(m);
            self.push_masks();
        }
    }

    fn toggle_masks(&self) {
        let cfg = self.sh.settings();
        let done = self.masks.borrow_mut().toggle(&cfg);
        if let Some(masks) = done {
            self.sh.change(|s| s.fg_masks = masks);
        }
        self.push_masks();
    }

    fn push_masks(&self) {
        let cfg = self.sh.settings();
        let m = self.masks.borrow();
        let (drawn, used) = if m.editing { m.shown(&cfg) } else { (Vec::new(), mask_editor::active(&cfg)) };
        drop(m);
        *lock(&self.r.ctl.mask_edit) = drawn;
        *lock(&self.r.ctl.masks) = used;
        self.r.ctl.redraw.store(true, Release);
        self.update_hud();
    }

    /// The order matters: the card's audio stream is closed first and gets time to settle before the video stream is torn
    /// down (the Elgato driver has blue-screened the PC on overlapping transitions).
    fn close(&self) {
        if !self.sh.running.swap(false, AcqRel) {
            return;
        }
        self.sh.audio.shutdown(); // returns 500 ms after the audio is closed
        if let Some(t) = self.capture.take() {
            let until = tick64() + 1500;
            while !t.is_finished() && tick64() < until {
                sleep_ms(10);
            }
        }
        if let Some(p) = lock(&self.sh.presenter).take() {
            p.stop();
        }
        lat_log::enable(false); // writes the summary
        stats_log::flush();
        // Tell the app first: hiding the window hands the focus to one of its windows, which would wait for the app's
        // thread while that waits here.
        self.sh.close_done();
        self.sh.send(Event::Closed);
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts() {
        let plain = |k| action_for(k, false, false, false);
        assert_eq!(plain(VK_F11), Some(Action::Fullscreen));
        assert_eq!(plain(VK_F10), Some(Action::DumpFrames));
        assert_eq!(plain(VK_RETURN), None);
        assert_eq!(action_for(VK_RETURN, false, false, true), Some(Action::Fullscreen));
        assert_eq!(action_for(VK_S, true, false, false), None);
        assert_eq!(action_for(VK_F4, false, false, true), None);
    }

    #[test]
    fn what_shortcuts_change() {
        let s = Settings::default();
        let after = |a, s: &Settings| changed_by(a, s).unwrap().0;
        let mut c = s.clone();
        let mut seen = Vec::new();
        for _ in 0..5 {
            c = after(Action::CycleScaler, &c);
            seen.push(c.scaler);
        }
        assert_eq!(seen, [4, 0, 1, 2, 3]);
        assert_eq!(after(Action::CycleSharpness, &s).fsr_sharpness, 0.5);
        let r = after(Action::CycleRate, &s);
        assert_eq!((r.output_rate, r.auto), (90, false));
        let g = after(Action::ToggleFrameGen, &s);
        assert!(g.frame_gen && !g.auto);
        assert!(after(Action::ToggleAuto, &g).auto);
        assert_eq!(after(Action::CyclePace, &Settings { pace_mode: 2, ..s.clone() }).pace_mode, 0);
        assert!(changed_by(Action::LosslessScalingWindow, &s).unwrap().1);
        assert!(changed_by(Action::Quit, &s).is_none());
        let v = |a, volume, mute| {
            let s = after(a, &Settings { volume, mute, ..s.clone() });
            (s.volume, s.mute)
        };
        assert_eq!([v(Action::VolumeUp, 100, false), v(Action::VolumeUp, 42, true)], [(100, false), (45, false)]);
        assert_eq!([v(Action::VolumeDown, 100, false), v(Action::VolumeDown, 42, true)], [(95, false), (40, true)]);
        assert_eq!([v(Action::VolumeDown, 0, false), v(Action::Mute, 30, false)], [(0, false), (30, true)]);
        let on = Settings { audio: true, ..s.clone() };
        for a in [Action::Mute, Action::VolumeUp, Action::VolumeDown] {
            assert_eq!(audio_key(&on), audio_key(&after(a, &on)), "the volume never opens the card's stream again");
        }
    }
}
