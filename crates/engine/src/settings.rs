//! Port of Ui.cs (AppData, Settings). Same file and same JSON keys as the C# app, so settings carry over.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_SHARPNESS: f32 = 1.0;
/// FSR sharpening presets (RCAS stops), softest first.
pub const SHARPNESS_STEPS: [f32; 5] = [2.0, 1.5, 1.0, 0.5, 0.2];
pub const SHARPNESS_NAMES: [&str; 5] = ["very light", "light", "mild", "medium", "strong"];
/// Index = Settings::scaler
pub const SCALER_NAMES: [&str; 5] = ["bicubic", "pixel-exact", "bilinear", "FSR 1", "AI 2x"];
/// Index = Settings::look
pub const LOOK_NAMES: [&str; 4] = ["Off", "Faithful+", "Deband", "LUT"];
pub const LOOK_OFF: i32 = 0;
pub const LOOK_LUT: i32 = 3;
pub const DEFAULT_LOOK_AMOUNT: f32 = 0.5;
pub const PACE_AUTO: i32 = 0;
/// Settings::audio_in until the user picks one
pub const DEFAULT_AUDIO_IN: &str = "HD60 S Audio";

/// Which of the audio inputs is played. `own`: the one that belongs to the card in use. The user's choice comes first;
/// without one, or when that device is gone, the card's own. None = the user has to choose.
pub fn pick_audio_input(names: &[String], own: Option<usize>, saved: &str) -> Option<usize> {
    let chosen = names.iter().position(|n| !saved.is_empty() && crate::util::contains_ci(n, saved));
    if saved == DEFAULT_AUDIO_IN { own.or(chosen) } else { chosen.or(own) }
}

pub fn sharpness_index(stops: f32) -> usize {
    let mut best = 0;
    for i in 1..SHARPNESS_STEPS.len() {
        if (SHARPNESS_STEPS[i] - stops).abs() < (SHARPNESS_STEPS[best] - stops).abs() {
            best = i;
        }
    }
    best
}

pub fn valid_rate(r: i32) -> i32 {
    if r >= 120 { 120 } else if r >= 90 { 90 } else { 60 }
}

/// %APPDATA%\Nitid, or NITID_DATA_DIR (development and tests must set it: the user's own file is in use).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("NITID_DATA_DIR") {
        return PathBuf::from(dir);
    }
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Nitid")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    pub device: String,
    /// "" = auto (1080p60 NV12 first)
    pub video_format: String,
    /// DXGI device name such as \\.\DISPLAY2, "" = auto (secondary monitor)
    pub monitor: String,
    /// "<device name>|<what Windows knows that monitor by>", written by the engine: finds the monitor again when Windows
    /// numbers them anew. Counts only while the device name is still the one in `monitor`.
    pub monitor_id: String,
    pub fullscreen: bool,
    pub vsync: bool,
    pub scaler: i32,
    pub cnn_sharpen: bool,
    pub chroma_cubic: bool,
    pub denoise: bool,
    pub fsr_sharpness: f32,
    pub look: i32,
    pub look_amount: f32,
    pub look_lut: String,
    pub audio: bool,
    pub audio_sync: bool,
    pub audio_offset_ms: i32,
    pub audio_in: String,
    pub audio_out: String,
    /// 0..100, of the card's sound as Nitid plays it
    pub volume: i32,
    pub mute: bool,
    pub skip_dupes: bool,
    pub frame_gen: bool,
    pub auto: bool,
    pub output_rate: i32,
    pub fg_test: bool,
    pub pace_mode: i32,
    pub match_refresh: bool,
    pub fg_masks: String,
    pub fg_masks_on: bool,
    pub fg_low_lag: bool,
    pub fg_best_quality: bool,
    pub steady_hud: bool,
    pub exclusive: bool,
    pub stats: bool,
    pub cap_no_camera_plugins: bool,
    pub cap_processing: i32,
    pub waitable_swap_chain: bool,
    pub latency_log: bool,
    pub latency_marker: bool,
    /// a line of frame generation stats every second in stats.log. Off for new users; an existing settings.json without
    /// the key keeps it.
    pub stats_log: bool,
    pub top_most: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: "HD60".into(),
            video_format: String::new(),
            monitor: String::new(),
            monitor_id: String::new(),
            fullscreen: true,
            vsync: false,
            scaler: 3,
            cnn_sharpen: false,
            chroma_cubic: true,
            denoise: true,
            fsr_sharpness: DEFAULT_SHARPNESS,
            look: LOOK_OFF,
            look_amount: DEFAULT_LOOK_AMOUNT,
            look_lut: String::new(),
            audio: false,
            audio_sync: true,
            audio_offset_ms: 0,
            audio_in: DEFAULT_AUDIO_IN.into(),
            audio_out: String::new(),
            volume: 100,
            mute: false,
            skip_dupes: true,
            frame_gen: false,
            auto: true,
            output_rate: 60,
            fg_test: false,
            pace_mode: PACE_AUTO,
            match_refresh: true,
            fg_masks: String::new(),
            fg_masks_on: true,
            fg_low_lag: false,
            fg_best_quality: false,
            steady_hud: false,
            exclusive: false,
            stats: false,
            cap_no_camera_plugins: false,
            cap_processing: 0,
            waitable_swap_chain: false,
            latency_log: false,
            latency_marker: false,
            stats_log: false,
            top_most: false,
        }
    }
}

/// A user coming from the old ElgatoPreview name gets that folder moved over once (Ui.cs, AppData)
fn move_old_folder() {
    if std::env::var_os("NITID_DATA_DIR").is_some() {
        return;
    }
    let dir = data_dir();
    let old = dir.with_file_name("ElgatoPreview");
    let (new, before) = (dir.join("settings.json"), old.join("settings.json"));
    if !dir.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &dir);
    } else if !new.exists() && before.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::copy(before, new);
    }
}

impl Settings {
    fn file() -> PathBuf {
        data_dir().join("settings.json")
    }

    /// Returns the settings and whether this is the first run (no file yet: the preview shows a welcome tip).
    pub fn load() -> (Self, bool) {
        move_old_folder();
        match std::fs::read_to_string(Self::file()) {
            Ok(json) => (Self::parse(&json).unwrap_or_default(), false),
            Err(_) => (Self::default(), !Self::file().exists()),
        }
    }

    /// Missing keys keep their defaults, bad values are corrected, not reset.
    pub fn parse(json: &str) -> Option<Self> {
        let json = json.trim_start_matches('\u{feff}');
        let mut s: Self = serde_json::from_str(json).ok()?;
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        if value.get("Auto").is_none() {
            s.auto = false; // existing install: keep what the user had set up
        }
        if value.get("StatsLog").is_none() {
            s.stats_log = true;
        }
        s.output_rate = valid_rate(s.output_rate);
        if !(0..=4).contains(&s.scaler) { s.scaler = 3; }
        s.volume = s.volume.clamp(0, 100);
        if !(0..=2).contains(&s.cap_processing) { s.cap_processing = 0; }
        if !(0..LOOK_NAMES.len() as i32).contains(&s.look) { s.look = LOOK_OFF; }
        s.look_amount = if s.look_amount.is_finite() { s.look_amount.clamp(0.0, 1.0) } else { DEFAULT_LOOK_AMOUNT };
        Some(s)
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(data_dir());
        if let Ok(json) = serde_json::to_string(self) {
            let _ = std::fs::write(Self::file(), json);
        }
    }

    /// What the samples are multiplied with. Squared: the ear hears loudness in ratios, so half way is -12 dB.
    pub fn gain(&self) -> f32 {
        if self.mute { 0.0 } else { (self.volume.clamp(0, 100) as f32 / 100.0).powi(2) }
    }

    /// Turning Auto on also sets the picture options it relies on.
    pub fn set_auto(&mut self, on: bool) {
        self.auto = on;
        if !on { return; }
        self.scaler = 3;
        self.skip_dupes = true;
        self.vsync = false;
        self.steady_hud = false;
        self.pace_mode = PACE_AUTO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_input_follows_the_card() {
        let names = ["Microphone (USB)", "HD60 S Audio (HD60 S)", "Digital Audio Interface (Cam Link 4K)"].map(String::from);
        let pick = |own, saved| pick_audio_input(&names, own, saved);
        assert_eq!(pick(Some(2), DEFAULT_AUDIO_IN), Some(2), "nothing chosen: the sound of the card in use");
        assert_eq!(pick(None, DEFAULT_AUDIO_IN), Some(1));
        assert_eq!(pick(Some(2), "Microphone (USB)"), Some(0), "the user's choice wins");
        assert_eq!(pick(Some(2), "Headset"), Some(2));
        assert_eq!(pick(None, "Headset"), None, "nothing fits: choose");
        assert_eq!(pick(None, ""), None);
    }

    #[test]
    fn reads_the_csharp_file() {
        let s = Settings::parse(r#"{"Device":"X","FsrSharpness":1,"OutputRate":100,"Scaler":9,"LookLut":"a.cube"}"#).unwrap();
        assert_eq!(s.device, "X");
        assert_eq!(s.output_rate, 90);
        assert_eq!(s.scaler, 3);
        assert!(!s.auto && s.stats_log);
        assert!(!Settings::parse(&serde_json::to_string(&Settings::default()).unwrap()).unwrap().stats_log);
        assert!(serde_json::to_string(&s).unwrap().contains("\"CnnSharpen\":false"));
        assert!((s.volume, s.mute) == (100, false) && s.gain() == 1.0, "an older file plays as loud as before");
        let s = Settings::parse(r#"{"Volume":250,"Mute":true}"#).unwrap();
        assert!(s.volume == 100 && s.gain() == 0.0);
        assert_eq!(Settings { volume: 50, ..Default::default() }.gain(), 0.25);
    }
}
