//! Nitid engine: everything that is not the settings window or the right-click menu.
//! It owns the video window (a raw Win32 window on its own thread, with its own swap chain), capture, rendering,
//! overlay text, mask editor, frame generation, pacing, audio, hotkeys and the display mode.
//! The app (GPUI) owns the settings window, the menu and saving settings.json.
//!
//! This file is the contract between the two. Keep the signatures; adding items is fine.

mod audio;
mod capture;
mod card_audio;
mod clip_grab;
mod delay_line;
mod diagnose;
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
mod pnp;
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
use std::sync::atomic::Ordering::{Acquire, Release};
/// A capture format offered by the device: key is what Settings::video_format stores.
#[derive(Clone, Debug, PartialEq)]
pub struct Fmt {
    pub key: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum AudioDevices {
    /// Not read yet, and not before there is a picture
    #[default]
    NoPicture,
    /// Read within seconds
    Reading,
    /// own: the input that belongs to the capture card in use
    Known { inputs: Vec<String>, outputs: Vec<String>, own: Option<usize> },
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
    Mute,
    VolumeUp,
    VolumeDown,
    /// Switches the capture card on in Windows, after Windows has asked the user; only while it is disabled
    EnableCard,
    CopyDiagnostics,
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
    /// devices(), card(), formats() or audio_devices() changed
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

pub struct StartOptions {
    pub settings: Settings,
    /// true when there is no settings.json yet: show the welcome tip
    pub first_run: bool,
    /// --dev: F9 and F10 write raw frames to the data folder (133 MB at a time)
    pub dev: bool,
}

pub struct Engine {
    sh: Arc<Shared>,
}

impl Engine {
    /// Opens the video window and starts capture. Returns at once; problems with the card are drawn in the picture.
    pub fn start(options: StartOptions) -> anyhow::Result<(Engine, UnboundedReceiver<Event>)> {
        engine::process_setup();
        let (tx, rx) = unbounded();
        clip_grab::DEV.store(options.dev, Release);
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

    /// The capture device in use, "" before the first one. Differs from the saved one while that is unplugged.
    pub fn card(&self) -> String {
        util::lock(&self.sh.card).name.clone()
    }

    /// The capture card is switched off in Windows: Action::EnableCard can change that
    pub fn card_disabled(&self) -> bool {
        self.sh.disabled_card().is_some()
    }

    /// The audio devices for the settings window (AudioNames.cs), read in the background after 6 s of steady video: reading
    /// them touches the card's audio, so never without a picture. Event::DevicesChanged follows.
    pub fn audio_devices(&self) -> AudioDevices {
        match audio::names() {
            Some(n) => AudioDevices::Known { inputs: n.inputs(), own: n.own(&util::lock(&self.sh.card)), outputs: n.outputs },
            None if self.sh.audio.flow.live(util::tick64()) => AudioDevices::Reading,
            None => AudioDevices::NoPicture,
        }
    }

    /// Reads them again as soon as the video is steady: something may have been plugged in since
    pub fn refresh_audio_devices(&self) {
        self.sh.names_wanted.store(true, Release);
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
