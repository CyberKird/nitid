//! Nitid engine: everything that is not the settings window or the right-click menu.
//! It owns the video window (a raw Win32 window on its own thread, with its own swap chain), capture, rendering,
//! overlay text, mask editor, frame generation, pacing, audio, hotkeys and the display mode.
//! The app (GPUI) owns the settings window, the menu and saving settings.json.
//!
//! This file is the contract between the two. Keep the signatures; adding items is fine.

pub mod settings;

pub use settings::Settings;

use futures::channel::mpsc::UnboundedReceiver;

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
    /// devices() or formats() changed
    DevicesChanged,
    /// The video window is gone and audio and capture are stopped: the app quits now
    Closed,
}

/// Command line tools that need no card and no app window (--displayinfo, --gpucheck, --scaletest, --looktest,
/// --fgtest and the like, Program.cs, Main), and the engine-wide option --gpu <name>. Call it first in main:
/// Some(exit code) means a tool ran and the process should exit with it.
pub fn run_tool(_args: &[String]) -> Option<i32> {
    None
}

pub struct StartOptions {
    pub settings: Settings,
    /// true when there is no settings.json yet: show the welcome tip
    pub first_run: bool,
}

pub struct Engine {}

impl Engine {
    /// Opens the video window and starts capture. Returns at once; problems with the card are drawn in the picture.
    pub fn start(_options: StartOptions) -> anyhow::Result<(Engine, UnboundedReceiver<Event>)> {
        anyhow::bail!("engine not written yet")
    }

    /// Push changed settings (Program.cs, Apply). restart_device reopens the capture, relayout moves the window.
    pub fn apply(&self, _settings: Settings, _restart_device: bool, _relayout: bool) {}

    pub fn run(&self, _action: Action) {}

    pub fn settings(&self) -> Settings {
        Settings::default()
    }

    pub fn devices(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn formats(&self) -> Vec<Fmt> {
        Vec::new()
    }

    /// (inputs, outputs) endpoint names for the settings window (AudioNames.cs); read once in the background
    pub fn audio_endpoints(&self) -> (Vec<String>, Vec<String>) {
        (Vec::new(), Vec::new())
    }

    /// .cube file names found in the luts folders, read from disk on every call (Looks.cs)
    pub fn lut_files(&self) -> Vec<String> {
        Vec::new()
    }

    /// (device name, label) of the monitors, for the settings window
    pub fn monitors(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// HWND of the video window, 0 before it exists: the settings window and the menu are owned by it
    pub fn window(&self) -> isize {
        0
    }

    /// Close the video window and stop everything; blocks until done, in the order Program.cs, OnFormClosing uses
    pub fn shutdown(&self) {}
}
