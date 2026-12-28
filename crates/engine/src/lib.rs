//! Nitid engine: everything that is not the settings window or the right-click menu.
//! It owns the video window (a raw Win32 window on its own thread, with its own swap chain), capture, rendering,
//! overlay text, mask editor, frame generation, pacing, audio, hotkeys and the display mode.
//! The app (GPUI) owns the settings window, the menu and saving settings.json.
//!
//! This file is the contract between the two. Keep the signatures; adding items is fine.

mod audio;
mod capture;
mod clip_grab;
mod delay_line;
mod display_clock;
mod display_mode;
mod engine;
mod fg;
mod gdi;
pub mod gpu_info;
mod lat_log;
pub mod looks;
mod mask_editor;
mod pace_auto;
mod pacer;
mod render;
mod repeat_check;
pub mod settings;
mod stats_log;
mod tools;
mod util;
mod watchdog;

pub use pace_auto::NAMES as PACE_NAMES;
pub use settings::Settings;

use engine::{Command, Shared};
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use std::sync::Arc;
use std::sync::atomic::Ordering::Acquire;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, TRUE};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, PWSTR, w};

/// A capture format offered by the device: key is what Settings::video_format stores.
#[derive(Clone, Debug, PartialEq)]
pub struct Fmt {
    pub key: String,
    pub label: String,
}

/// One per keyboard shortcut of the C# app (Program.cs, RunKey). The menu runs its items through these too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Escape,
    EditMasks,
    OpenSettings,
    SaveClip,
    DumpFrames,
    Fullscreen,
    LosslessScalingWindow,
    Vsync,
    CycleScaler,
    CycleSharpness,
    CycleLook,
    SkipDupes,
    ToggleFrameGen,
    ToggleAuto,
    CycleRate,
    ToggleTestMode,
    SteadyHud,
    CyclePace,
    Exclusive,
    Stats,
    TopMost,
    LowLag,
    Quit,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// F2, or Action::OpenSettings
    OpenSettings,
    /// Right click on the video window, in physical screen pixels
    OpenMenu { x: i32, y: i32 },
    /// The engine changed a setting (hotkey, double click, card guessed). The app saves it (debounced, 400 ms) and
    /// refreshes its windows. The engine has already applied it to itself: do not call apply for it.
    SettingsChanged(Box<Settings>),
    /// devices() or formats() changed, or audio_endpoints() became ready
    DevicesChanged,
    /// The video window is gone and audio and capture are stopped: the app quits now
    Closed,
}

/// Command line tools that need no card and no app window (--displayinfo, --gpucheck, --scaletest, --looktest,
/// --fgtest and the like, Program.cs, Main), and the engine-wide option --gpu <name>. Call it first in main:
/// Some(exit code) means a tool ran and the process should exit with it.
pub fn run_tool(args: &[String]) -> Option<i32> {
    tools::run(args)
}

/// The preview's own arguments (Program.cs, PreviewForm): --device <name part>, --monitor <n>, --stats, --ls (start in the
/// 1080p window)
pub fn apply_args(s: &mut Settings, args: &[String]) {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--device" => s.device = it.next().cloned().unwrap_or_default(),
            "--monitor" => {
                let v = it.next().cloned().unwrap_or_default();
                s.monitor = if v.parse::<i32>().is_ok() { format!(r"\\.\DISPLAY{v}") } else { v };
            }
            "--gpu" => {
                it.next(); // read by run_tool
            }
            "--stats" => s.stats = true,
            "--ls" => s.fullscreen = false,
            _ => {}
        }
    }
}

/// One preview at a time (SingleInstance.cs): a second copy cannot open the capture card and only shows black. False = one
/// is running already (the C# app counts too); its window was brought to the front, this process should exit.
pub fn claim_single_instance() -> bool {
    unsafe {
        let mutex = CreateMutexW(None, true, w!("Local\\Nitid.SingleInstance"));
        if mutex.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS {
            return true; // the handle stays open until the process ends
        }
        let _ = EnumWindows(Some(raise_other), LPARAM(0));
        false
    }
}

/// The file name of a process's program, lower case
fn program_of(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut buf, mut n) = ([0u16; 1024], 1024);
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        Some(util::from_wide(&buf).rsplit('\\').next()?.to_lowercase())
    }
}

/// Brings the main window of another process of the same program to the front
unsafe extern "system" fn raise_other(h: HWND, _: LPARAM) -> BOOL {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let me = GetCurrentProcessId();
        let main = pid != me && IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).is_err();
        if main && program_of(pid).is_some_and(|n| Some(n) == program_of(me)) {
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
        }
    }
    TRUE
}

pub struct StartOptions {
    pub settings: Settings,
    /// true when there is no settings.json yet: show the welcome tip
    pub first_run: bool,
}

pub struct Engine {
    sh: Arc<Shared>,
}

impl Engine {
    /// Opens the video window and starts capture. Returns at once; problems with the card are drawn in the picture.
    pub fn start(options: StartOptions) -> anyhow::Result<(Engine, UnboundedReceiver<Event>)> {
        engine::process_setup();
        let (tx, rx) = unbounded();
        let sh = Arc::new(Shared::new(options.settings, tx));
        let s = sh.clone();
        std::thread::Builder::new().name("video window".into()).spawn(move || engine::run(s, options.first_run, None))?;
        Ok((Engine { sh }, rx))
    }

    /// Push changed settings (Program.cs, Apply). restart_device reopens the capture, relayout moves the window.
    pub fn apply(&self, settings: Settings, restart_device: bool, relayout: bool) {
        self.sh.set_settings(settings);
        self.sh.command(Command::Apply { restart_device, relayout });
    }

    pub fn run(&self, action: Action) {
        self.sh.command(Command::Run(action));
    }

    pub fn settings(&self) -> Settings {
        (*self.sh.settings()).clone()
    }

    pub fn devices(&self) -> Vec<String> {
        util::lock(&self.sh.devices).clone()
    }

    pub fn formats(&self) -> Vec<Fmt> {
        util::lock(&self.sh.formats).clone()
    }

    /// (inputs, outputs) endpoint names for the settings window (AudioNames.cs); read once in the background, a few seconds
    /// after the video runs. Empty until audio_endpoints_ready().
    pub fn audio_endpoints(&self) -> (Vec<String>, Vec<String>) {
        audio::names().unwrap_or_default()
    }

    /// Until then the settings window says that the names are being read; Event::DevicesChanged follows
    pub fn audio_endpoints_ready(&self) -> bool {
        audio::names().is_some()
    }

    /// .cube file names found in the luts folders, read from disk on every call (Looks.cs)
    pub fn lut_files(&self) -> Vec<String> {
        looks::lut_files()
    }

    /// (device name, label) of the monitors, for the settings window
    pub fn monitors(&self) -> Vec<(String, String)> {
        monitors().into_iter().map(|(device, label, _)| (device, label)).collect()
    }

    /// HWND of the video window, 0 before it exists: the settings window and the menu are owned by it
    pub fn window(&self) -> isize {
        self.sh.hwnd.load(Acquire)
    }

    /// Close the video window and stop everything; blocks until done, in the order Program.cs, OnFormClosing uses
    pub fn shutdown(&self) {
        self.sh.command(Command::Close);
        self.sh.wait_closed();
    }
}

/// (device name, label, is the primary one) of the monitors
pub fn monitors() -> Vec<(String, String, bool)> {
    engine::dpi_aware();
    display_mode::screens()
        .into_iter()
        .map(|s| {
            let (w, h) = (s.rect.right - s.rect.left, s.rect.bottom - s.rect.top);
            let label = format!("{}, {w}x{h}", s.device.replace(r"\\.\DISPLAY", "Monitor "));
            (s.device, label, s.primary)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let mut s = Settings::default();
        let args: Vec<String> = ["--gpu", "x", "--stats", "--monitor", "2", "--device", "Cam", "--ls"].map(String::from).to_vec();
        apply_args(&mut s, &args);
        assert_eq!((s.monitor.as_str(), s.device.as_str(), s.stats, s.fullscreen), (r"\\.\DISPLAY2", "Cam", true, false));
    }
}
