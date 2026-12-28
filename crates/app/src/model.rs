//! The settings window and the menu without any drawing: which rows exist, their texts, what each choice does to the
//! settings (SettingsForm.cs, AppMenu.cs).

use crate::win::Gpu;
use nitid_engine::settings::*;
use nitid_engine::{Action, AudioDevices, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    CnnSharpen,
    ChromaCubic,
    Denoise,
    Auto,
    FrameGen,
    Masks,
    LowLag,
    BestQuality,
    SteadyHud,
    TestMode,
    NoCameraPlugins,
    WaitableSwapChain,
    LatencyLog,
    LatencyMarker,
    Audio,
    AudioSync,
    Mute,
    Vsync,
    Exclusive,
    SkipDupes,
    Stats,
    MatchRefresh,
    TopMost,
}

/// What a change needs besides being applied: reopen the capture, move the window
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Effect {
    pub restart: bool,
    pub relayout: bool,
}

impl Switch {
    fn field(self, s: &mut Settings) -> &mut bool {
        match self {
            Switch::CnnSharpen => &mut s.cnn_sharpen,
            Switch::ChromaCubic => &mut s.chroma_cubic,
            Switch::Denoise => &mut s.denoise,
            Switch::Auto => &mut s.auto,
            Switch::FrameGen => &mut s.frame_gen,
            Switch::Masks => &mut s.fg_masks_on,
            Switch::LowLag => &mut s.fg_low_lag,
            Switch::BestQuality => &mut s.fg_best_quality,
            Switch::SteadyHud => &mut s.steady_hud,
            Switch::TestMode => &mut s.fg_test,
            Switch::NoCameraPlugins => &mut s.cap_no_camera_plugins,
            Switch::WaitableSwapChain => &mut s.waitable_swap_chain,
            Switch::LatencyLog => &mut s.latency_log,
            Switch::LatencyMarker => &mut s.latency_marker,
            Switch::Audio => &mut s.audio,
            Switch::AudioSync => &mut s.audio_sync,
            Switch::Mute => &mut s.mute,
            Switch::Vsync => &mut s.vsync,
            Switch::Exclusive => &mut s.exclusive,
            Switch::SkipDupes => &mut s.skip_dupes,
            Switch::Stats => &mut s.stats,
            Switch::MatchRefresh => &mut s.match_refresh,
            Switch::TopMost => &mut s.top_most,
        }
    }

    pub fn get(self, s: &Settings) -> bool {
        *self.field(&mut s.clone())
    }

    pub fn set(self, s: &mut Settings, on: bool) -> Effect {
        if self == Switch::Auto {
            s.set_auto(on);
            return Effect::default();
        }
        *self.field(s) = on;
        if matches!(self, Switch::FrameGen | Switch::TestMode) {
            s.auto = false; // a choice made by hand turns Auto off
        }
        Effect { restart: self == Switch::NoCameraPlugins, relayout: self == Switch::TopMost }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Device,
    Format,
    Monitor,
    Mode,
    Scaling,
    Sharpening,
    Look,
    Lut,
    Rate,
    Pace,
    Processing,
    AudioIn,
    AudioOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dial {
    LookAmount,
    AudioOffset,
    Volume,
}

impl Dial {
    pub const STEP: i32 = 5;
    pub fn range(self) -> (i32, i32) {
        match self {
            Dial::LookAmount | Dial::Volume => (0, 100),
            Dial::AudioOffset => (-100, 100),
        }
    }
    pub fn get(self, s: &Settings) -> i32 {
        match self {
            Dial::LookAmount => (s.look_amount.clamp(0.0, 1.0) * 100.0).round() as i32,
            Dial::AudioOffset => s.audio_offset_ms.clamp(-100, 100),
            Dial::Volume => s.volume.clamp(0, 100),
        }
    }
    pub fn set(self, s: &mut Settings, v: i32) {
        match self {
            Dial::LookAmount => s.look_amount = v as f32 / 100.0,
            Dial::AudioOffset => s.audio_offset_ms = v,
            Dial::Volume => s.volume = v,
        }
    }
    pub fn snap(self, v: f32) -> i32 {
        let (a, b) = self.range();
        ((v / Self::STEP as f32).round() as i32 * Self::STEP).clamp(a, b)
    }
    pub fn text(self, v: i32) -> String {
        match self {
            Dial::LookAmount | Dial::Volume => format!("{v} %"),
            Dial::AudioOffset => format!("{}{v} ms", if v > 0 { "+" } else { "" }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Opt {
    pub title: String,
    pub detail: String,
}

pub fn opt(title: impl Into<String>, detail: impl Into<String>) -> Opt {
    Opt { title: title.into(), detail: detail.into() }
}

/// The options of a choice, the selected one, and whether there is anything to choose
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub list: Vec<Opt>,
    pub sel: Option<usize>,
    pub enabled: bool,
}

/// Dropdown order of the scalers: FSR 1, AI 2x, bicubic, pixel-exact, bilinear (values of Settings::scaler)
const SCALERS: [i32; 5] = [3, 4, 0, 1, 2];
const RATES: [i32; 3] = [60, 90, 120];

/// What a closed dropdown says when nothing in its list is in use
pub const CHOOSE: &str = "Choose a device";

/// Everything the choices depend on besides the settings
#[derive(Clone, Debug, Default, PartialEq)]
pub struct World {
    pub devices: Vec<String>,
    /// the one in use
    pub card: String,
    /// the saved one is switched off in Windows
    pub card_disabled: bool,
    /// (key, label)
    pub formats: Vec<(String, String)>,
    /// (device name, what the list shows)
    pub monitors: Vec<(String, Opt)>,
    pub audio: AudioDevices,
    pub luts: Vec<String>,
}

fn has(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Pick {
    pub fn options(self, s: &Settings, w: &World) -> Options {
        let fixed = |list: &[(&str, &str)], sel: usize| Options {
            list: list.iter().map(|(t, d)| opt(*t, *d)).collect(),
            sel: Some(sel),
            enabled: true,
        };
        let note = |t: &str, d: &str| Options { list: vec![opt(t, d)], sel: Some(0), enabled: false };
        let not_yet = |a: &AudioDevices| match a {
            AudioDevices::NoPicture => note("No picture yet", "Available once there is a picture."),
            _ => note("Reading audio devices...", ""),
        };
        let plain = |names: &[String]| names.iter().map(|n| opt(n.as_str(), "")).collect::<Vec<_>>();
        match self {
            Pick::Device if w.devices.is_empty() && w.card_disabled => {
                Options { enabled: true, ..note("Disabled in Windows", "The preview says how to enable it.") }
            }
            Pick::Device if w.devices.is_empty() => {
                Options { enabled: true, ..note("No capture card found", "Plug it into a USB 3 port. The Elgato HD60 S also needs the Elgato driver.") }
            }
            Pick::Device => {
                // while the saved one is unplugged another may stand in for it
                let sel = w.devices.iter().position(|d| has(d, &s.device)).or_else(|| w.devices.iter().position(|d| *d == w.card));
                Options { list: plain(&w.devices), sel, enabled: true }
            }
            Pick::Format => {
                let mut list = vec![opt("Auto", "1080p60 NV12 when the card offers it.")];
                list.extend(w.formats.iter().map(|(_, l)| opt(l.as_str(), "")));
                Options { list, sel: Some(w.formats.iter().position(|(k, _)| *k == s.video_format).map_or(0, |i| i + 1)), enabled: true }
            }
            Pick::Monitor => {
                let mut list = vec![opt("Auto", "The secondary monitor, if there is one.")];
                list.extend(w.monitors.iter().map(|(_, o)| o.clone()));
                Options { list, sel: Some(w.monitors.iter().position(|(d, _)| *d == s.monitor).map_or(0, |i| i + 1)), enabled: true }
            }
            Pick::Mode => fixed(
                &[("Fullscreen", "Borderless, fills the monitor."), ("1080p window", "A 1920x1080 window for Lossless Scaling to capture.")],
                if s.fullscreen { 0 } else { 1 },
            ),
            Pick::Scaling => fixed(
                &[
                    ("AMD FSR 1", "Edge-aware upscale with light sharpening. Recommended."),
                    ("AI 2x", "Small learned upscaler. Exactly 1080p to 4K; other sizes use FSR 1."),
                    ("Bicubic", "Sharp and smooth, no extra processing."),
                    ("Pixel-exact", "Blocky. Only looks right at whole-number scales."),
                    ("Bilinear", "Soft, the cheapest."),
                ],
                SCALERS.iter().position(|&v| v == s.scaler).unwrap_or(0),
            ),
            Pick::Sharpening => fixed(
                &[("Very light", ""), ("Light", ""), ("Mild (default)", ""), ("Medium", ""), ("Strong", "")],
                sharpness_index(s.fsr_sharpness),
            ),
            Pick::Look => fixed(
                &[
                    ("Off", "The game exactly as captured."),
                    ("Faithful+", "Smooth gradients + a little texture clarity, colours unchanged."),
                    ("Deband", "Only smooths 8-bit banding in skies, fog and dark rooms."),
                    ("LUT", "Advanced: your own .cube colour LUT."),
                ],
                s.look.clamp(0, 3) as usize,
            ),
            Pick::Lut if w.luts.is_empty() => note("No .cube files found", ""),
            Pick::Lut => Options { list: plain(&w.luts), sel: Some(w.luts.iter().position(|l| same(l, &s.look_lut)).unwrap_or(0)), enabled: true },
            Pick::Rate => fixed(
                &[
                    ("60 fps", "1 generated frame per real one, least delay."),
                    ("90 fps", "2 generated frames per real one."),
                    ("120 fps", "3 generated frames per real one, most GPU."),
                ],
                RATES.iter().position(|&r| r == valid_rate(s.output_rate)).unwrap_or(0),
            ),
            Pick::Pace => fixed(
                &[
                    ("Auto", "Lines frames up with refreshes only while Windows composes the window. Recommended."),
                    ("On", "Always on refreshes. At 144 Hz, 60 and 90 become 72 fps, 120 becomes 144."),
                    ("Off", "Exactly the chosen rate. Smooth only with FreeSync."),
                ],
                s.pace_mode.clamp(0, 2) as usize,
            ),
            Pick::Processing => fixed(
                &[
                    ("Default", "Limited video processing in the capture reader, as Nitid always did."),
                    ("Off", "No processing in the reader. Try it for less work per frame; if the picture breaks, go back to Default."),
                    ("Advanced", "Lets the reader convert, resize and retime frames itself. For testing only, usually slower."),
                ],
                s.cap_processing.clamp(0, 2) as usize,
            ),
            Pick::AudioIn => match &w.audio {
                AudioDevices::Known { inputs, .. } if inputs.is_empty() => note("No audio input found", "Connect the capture card; its audio shows up here."),
                AudioDevices::Known { inputs, own, .. } => {
                    Options { list: plain(inputs), sel: pick_audio_input(inputs, *own, &s.audio_in), enabled: true }
                }
                wait => not_yet(wait),
            },
            Pick::AudioOut => match &w.audio {
                AudioDevices::Known { outputs, .. } => {
                    let mut list = vec![opt("Windows default", "")];
                    list.extend(plain(outputs));
                    let sel = if s.audio_out.is_empty() { Some(0) } else { outputs.iter().position(|n| has(n, &s.audio_out)).map(|i| i + 1) };
                    Options { list, sel, enabled: true }
                }
                wait => not_yet(wait),
            },
        }
    }

    /// Writes choice `i` to the settings; None when there is nothing to change
    pub fn set(self, i: usize, s: &mut Settings, w: &World) -> Option<Effect> {
        // lists that start with Auto / Windows default, stored as ""
        let after_auto = |list: Vec<&String>| i.checked_sub(1).map_or(Some(String::new()), |k| list.get(k).map(|v| v.to_string()));
        let restart = Effect { restart: true, relayout: false };
        let relayout = Effect { restart: false, relayout: true };
        match self {
            Pick::Device => s.device = w.devices.get(i)?.clone(),
            Pick::Format => s.video_format = after_auto(w.formats.iter().map(|f| &f.0).collect())?,
            Pick::Monitor => s.monitor = after_auto(w.monitors.iter().map(|m| &m.0).collect())?,
            Pick::Mode => s.fullscreen = i == 0,
            Pick::Processing => s.cap_processing = i as i32,
            Pick::Scaling => s.scaler = *SCALERS.get(i)?,
            Pick::Sharpening => s.fsr_sharpness = *SHARPNESS_STEPS.get(i)?,
            Pick::Look => {
                s.look = i as i32;
                // the LUT look needs a file that exists: take the one the list shows
                if s.look == LOOK_LUT && !w.luts.is_empty() && !w.luts.iter().any(|l| same(l, &s.look_lut)) {
                    s.look_lut = w.luts[0].clone();
                }
            }
            Pick::Lut => s.look_lut = w.luts.get(i)?.clone(),
            Pick::Rate => {
                s.output_rate = *RATES.get(i)?;
                s.auto = false;
            }
            Pick::Pace => s.pace_mode = i as i32,
            Pick::AudioIn | Pick::AudioOut => {
                let AudioDevices::Known { inputs, outputs, .. } = &w.audio else { return None };
                if self == Pick::AudioIn { s.audio_in = inputs.get(i)?.clone() } else { s.audio_out = after_auto(outputs.iter().collect())? }
            }
        }
        Some(match self {
            Pick::Device | Pick::Format | Pick::Processing => restart,
            Pick::Monitor | Pick::Mode => relayout,
            _ => Effect::default(),
        })
    }

}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ed {
    Switch(Switch),
    Pick(Pick),
    Dial(Dial),
    /// "Advanced": shows or hides the rows marked advanced
    Expander,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub title: &'static str,
    pub ed: Ed,
    pub hint: String,
    pub key: &'static str,
    pub advanced: bool,
}

pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

pub fn sections(gpu: Option<&Gpu>) -> Vec<Section> {
    let row = |title, ed, hint: &str, key| Row { title, ed, hint: hint.into(), key, advanced: false };
    let adv = |title, ed, hint: &str, key| Row { title, ed, hint: hint.into(), key, advanced: true };
    use Ed::{Dial as D, Pick as P, Switch as S};
    let exclusive = match gpu {
        Some(g) if g.vendor != "AMD" => format!("Only AMD Fluid Motion Frames needs it. Leave it off on {}.", g.vendor),
        _ => "Needed only for AMD Fluid Motion Frames. Off by default.".into(),
    };
    vec![
        Section {
            title: "Capture",
            rows: vec![
                row("Capture device", P(Pick::Device), "The card to show. Changing it restarts the capture.", ""),
                row("Video format", P(Pick::Format), "Change it only if the picture looks wrong.", ""),
                row("Monitor", P(Pick::Monitor), "Where the fullscreen preview opens.", ""),
                row("Window mode", P(Pick::Mode), "Double-click the preview to switch.", "F / L"),
            ],
        },
        Section {
            title: "Picture",
            rows: vec![
                row("Scaling", P(Pick::Scaling), "", "S"),
                row("Sharpening", P(Pick::Sharpening), "Strength used by FSR 1, and by AI 2x when the switch below is on.", "R"),
                row("Sharpen after AI 2x", S(Switch::CnnSharpen), "Adds the sharpening above to AI 2x. Off: only the detail the network adds.", ""),
                row("Sharp colour edges", S(Switch::ChromaCubic), "Rebuilds the card's half-width colour with a sharper filter (Catmull-Rom) instead of a soft blend. On by default.", ""),
                row("Reduce capture noise", S(Switch::Denoise), "Calms the card's faint flicker in still areas. Anything that moves passes untouched. On by default.", ""),
                row("Look", P(Pick::Look), "Hold B on the preview to see the original picture.", "U"),
                row("Look intensity", D(Dial::LookAmount), "How strong the look is. Has no effect when the look is Off.", ""),
                row("LUT file", P(Pick::Lut), r"Used by the LUT look. Put .cube files in %APPDATA%\Nitid\luts.", ""),
            ],
        },
        Section {
            title: "Frame generation",
            rows: vec![
                row("Auto", S(Switch::Auto), "Recommended. Turns frame generation on or off and picks the output rate from what is on screen. Turning it on also sets FSR 1, VSync off and pacing Auto.", "A"),
                row("Frame generation", S(Switch::FrameGen), "In-between frames (RIFE) for 30 fps games. Changing it or the output rate by hand turns Auto off.", "G"),
                row("Output rate", P(Pick::Rate), "", "O"),
                row("Masks", S(Switch::Masks), "Areas that always show the real frame (minimap, subtitles). Press M on the preview to draw them, right-click one to remove it.", "M"),
                row("Advanced", Ed::Expander, "", ""),
                adv("Pace to the monitor", P(Pick::Pace), "", "K"),
                adv("Low lag", S(Switch::LowLag), "Predicts ahead instead of waiting for the next real frame. About 25 ms less delay, artifacts on sudden moves.", "X"),
                adv("Best quality", S(Switch::BestQuality), "Runs the model for every generated frame. May wobble at edges, uses more GPU. Off: fast, one run per real pair.", ""),
                adv("Steady HUD", S(Switch::SteadyHud), "Keeps pixels that did not change between real frames. Off scored better in tests.", "H"),
                adv("Test mode", S(Switch::TestMode), "For testing: shows a 60 fps source as 30 plus generated frames and scores them against the real ones. Turns Auto off.", "P"),
                adv("Capture video processing", P(Pick::Processing), "Latency test. Restarts the capture. The format Auto picked shows in the stats (I).", ""),
                adv("Skip camera plugins", S(Switch::NoCameraPlugins), "Latency test. Stops Windows from adding camera effects to the capture. Restarts the capture. Off by default.", ""),
                adv("Waitable swap chain", S(Switch::WaitableSwapChain), "Latency test. Frames wait until Windows can take them instead of queueing. Takes effect the next time Nitid starts. Compare with the latency log.", ""),
                adv("Latency log", S(Switch::LatencyLog), r"Writes every frame's timing to latency.csv in %APPDATA%\Nitid, with a p50 / p95 / p99 summary when you switch it off or close Nitid.", ""),
                adv("Latency marker", S(Switch::LatencyMarker), "Draws 16 small squares in the top-left corner with the frame number, for measuring with a 240 fps camera. Turn it off for normal use.", ""),
            ],
        },
        Section {
            title: "Audio",
            rows: vec![
                row("Play capture audio", S(Switch::Audio), "Plays the card's sound through Nitid. Off by default: turn it on if you hear nothing.", ""),
                row("Mute", S(Switch::Mute), "Silence without stopping the sound.", "N"),
                row("Volume", D(Dial::Volume), "Nitid's own volume. Up and Down on the preview change it too.", ""),
                row("Keep in sync", S(Switch::AudioSync), "Delays the sound by the measured video delay so it matches the picture.", ""),
                row("Sync offset", D(Dial::AudioOffset), "Fine tuning on top of the measured delay. A positive value plays the sound later.", ""),
                row("Input", P(Pick::AudioIn), "The capture card's audio device.", ""),
                row("Output", P(Pick::AudioOut), "Where the sound plays.", ""),
            ],
        },
        Section {
            title: "Display",
            rows: vec![
                row("VSync", S(Switch::Vsync), "Off gives the lowest delay but may tear.", "V"),
                row("Exclusive fullscreen", S(Switch::Exclusive), &exclusive, "E"),
                row("Skip repeated frames", S(Switch::SkipDupes), "The window follows the game's real frame rate. Useful for Lossless Scaling.", "D"),
                row("Show stats", S(Switch::Stats), "Live numbers in the top-left corner of the preview, and the details when something goes wrong.", "I"),
                row("Match refresh", S(Switch::MatchRefresh), "In fullscreen, sets the monitor to a multiple of the frame rate (144 Hz becomes 120 Hz) so every frame shows equally long, with or without FreeSync. Restored when Nitid closes.", ""),
                row("Always on top", S(Switch::TopMost), "Keeps the preview above other windows.", "T"),
            ],
        },
    ]
}

pub const FOOTER: &str = "Changes apply right away and are saved. Letters are keyboard shortcuts in the preview; right-click it for the menu.";

/// The selected option's description, then the fixed hint
pub fn compose(detail: &str, hint: &str) -> String {
    match (detail, hint) {
        ("", h) => h.into(),
        (d, "") => d.into(),
        (d, h) => format!("{d} {h}"),
    }
}

/// A non-default advanced choice keeps the advanced rows visible
pub fn advanced_in_use(s: &Settings) -> bool {
    s.fg_best_quality || s.fg_low_lag || s.steady_hud || s.fg_test || s.pace_mode != 0 || s.cap_processing != 0
        || s.cap_no_camera_plugins || s.waitable_swap_chain || s.latency_log || s.latency_marker
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Key(Action),
    Flip(Switch),
    Volume(i32),
    Sub(Vec<Item>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Head(String, String),
    Sep,
    Entry {
        text: String,
        key: &'static str,
        /// None: an action or a choice; Some: a switch and its state
        check: Option<bool>,
        act: Act,
    },
}

fn cap(t: &str) -> String {
    let mut c = t.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn look_label(s: &Settings) -> String {
    if s.look == LOOK_OFF {
        return "off".into();
    }
    let name = if s.look == LOOK_LUT {
        format!("LUT {}", std::path::Path::new(&s.look_lut).file_stem().unwrap_or_default().to_string_lossy())
    } else {
        LOOK_NAMES[s.look.clamp(0, 3) as usize].into()
    };
    format!("{name} {}%", (s.look_amount * 100.0).round())
}

/// The right-click menu. An item with a key runs exactly what that key runs, so the two can never disagree.
pub fn menu(s: &Settings, gpu: Option<&Gpu>, card_disabled: bool) -> Vec<Item> {
    let entry = |text: String, key, check, act| Item::Entry { text, key, check, act };
    let key = |text: &str, a, k| entry(text.into(), k, None, Act::Key(a));
    let tog = |text: &str, a, k, on| entry(text.into(), k, Some(on), Act::Key(a));
    let flip = |text: &str, sw: Switch| entry(text.into(), "", Some(sw.get(s)), Act::Flip(sw));
    let sub = |text: &str, items| entry(text.into(), "", None, Act::Sub(items));
    let exclusive = if gpu.is_none_or(|g| g.vendor == "AMD") { "Exclusive fullscreen (for AMD AFMF)" } else { "Exclusive fullscreen (only AMD AFMF needs it)" };
    let mut items = vec![
        Item::Head("Nitid".into(), gpu.map_or(String::new(), |g| g.label.clone())),
        key("Settings...", Action::OpenSettings, "F2"),
        Item::Sep,
        tog("Fullscreen", Action::Fullscreen, "F", s.fullscreen),
        tog("1080p window for Lossless Scaling", Action::LosslessScalingWindow, "L", !s.fullscreen),
        Item::Sep,
        key(&format!("Scaling: {}", cap(SCALER_NAMES[s.scaler.clamp(0, 4) as usize])), Action::CycleScaler, "S"),
        tog("Frame generation", Action::ToggleFrameGen, "G", s.frame_gen),
        tog("Auto frame generation", Action::ToggleAuto, "A", s.auto),
        key(&format!("Output rate: {} fps", valid_rate(s.output_rate)), Action::CycleRate, "O"),
        Item::Sep,
        flip("Play capture audio", Switch::Audio),
        tog("Mute", Action::Mute, "N", s.mute),
        sub(&format!("Volume: {} %", s.volume), {
            let mut l = vec![key("Louder", Action::VolumeUp, "Up"), key("Quieter", Action::VolumeDown, "Down"), Item::Sep];
            l.extend([100, 75, 50, 25].map(|v| entry(format!("{v} %"), "", Some(s.volume == v), Act::Volume(v))));
            l
        }),
        flip("Keep audio in sync", Switch::AudioSync),
        tog("Show stats", Action::Stats, "I", s.stats),
        Item::Sep,
        sub("Picture", vec![
            key(&format!("Sharpening: {}", cap(SHARPNESS_NAMES[sharpness_index(s.fsr_sharpness)])), Action::CycleSharpness, "R"),
            flip("Sharpen after AI 2x", Switch::CnnSharpen),
            tog(&format!("Look: {}", look_label(s)), Action::CycleLook, "U", s.look != LOOK_OFF),
        ]),
        sub("Display", vec![
            tog("VSync", Action::Vsync, "V", s.vsync),
            tog("Skip repeated frames", Action::SkipDupes, "D", s.skip_dupes),
            tog(exclusive, Action::Exclusive, "E", s.exclusive),
            tog("Always on top", Action::TopMost, "T", s.top_most),
        ]),
        sub("Advanced", vec![
            key(&format!("Pace to the monitor: {}", ["Auto", "On", "Off"][s.pace_mode.clamp(0, 2) as usize]), Action::CyclePace, "K"),
            tog("Low lag frame generation", Action::LowLag, "X", s.fg_low_lag),
            flip("Best quality frame generation", Switch::BestQuality),
            tog("Steady HUD", Action::SteadyHud, "H", s.steady_hud),
            Item::Sep,
            tog("Frame generation test mode", Action::ToggleTestMode, "P", s.fg_test),
            Item::Sep,
            flip("Latency log", Switch::LatencyLog),
            flip("Latency marker", Switch::LatencyMarker),
            Item::Sep,
            key("Copy diagnostics", Action::CopyDiagnostics, ""),
        ]),
        Item::Sep,
        key("Quit Nitid", Action::Quit, "Esc"),
    ];
    if card_disabled {
        items.insert(2, key("Enable the capture card...", Action::EnableCard, ""));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        World {
            devices: vec!["OBS Virtual Camera".into(), "Game Capture HD60 S".into()],
            formats: vec![("k1".into(), "1080p".into())],
            monitors: vec![(r"\\.\DISPLAY1".into(), opt("Monitor 1", ""))],
            card: "Game Capture HD60 S".into(),
            card_disabled: false,
            audio: AudioDevices::Known { inputs: vec!["Mic".into(), "HD60 S Audio (x)".into()], outputs: vec!["Speakers".into()], own: Some(1) },
            luts: vec!["a.cube".into(), "b.cube".into()],
        }
    }

    #[test]
    fn choices_round_trip() {
        let w = world();
        for p in [
            Pick::Device, Pick::Format, Pick::Monitor, Pick::Mode, Pick::Scaling, Pick::Sharpening, Pick::Look, Pick::Lut,
            Pick::Rate, Pick::Pace, Pick::Processing, Pick::AudioIn, Pick::AudioOut,
        ] {
            let mut s = Settings::default();
            for i in 0..p.options(&s, &w).list.len() {
                assert!(p.set(i, &mut s, &w).is_some(), "{p:?} {i}");
                assert_eq!(p.options(&s, &w).sel, Some(i), "{p:?} {i}");
            }
        }
    }

    #[test]
    fn by_hand_turns_auto_off() {
        let mut s = Settings::default();
        assert!(s.auto);
        Pick::Rate.set(2, &mut s, &world());
        assert!(!s.auto && s.output_rate == 120);
        s.vsync = true;
        Switch::Auto.set(&mut s, true);
        assert!(s.auto && !s.vsync);
        Switch::FrameGen.set(&mut s, true);
        assert!(!s.auto);
    }

    #[test]
    fn effects() {
        let (mut s, w) = (Settings::default(), world());
        assert!(Pick::Device.set(0, &mut s, &w).unwrap().restart);
        assert!(Pick::Processing.set(1, &mut s, &w).unwrap().restart);
        assert!(Pick::Mode.set(1, &mut s, &w).unwrap().relayout);
        assert!(Switch::TopMost.set(&mut s, true).relayout);
        assert!(Switch::NoCameraPlugins.set(&mut s, true).restart);
        assert_eq!(Switch::Denoise.set(&mut s, false), Effect::default());
    }

    #[test]
    fn lut_look_takes_a_file_that_exists() {
        let mut s = Settings { look_lut: "gone.cube".into(), ..Default::default() };
        Pick::Look.set(3, &mut s, &world());
        assert_eq!(s.look_lut, "a.cube");
    }

    #[test]
    fn nothing_to_choose() {
        let (mut s, w) = (Settings::default(), World::default());
        assert!(!Pick::Lut.options(&s, &w).enabled);
        assert!(!Pick::AudioOut.options(&s, &w).enabled);
        assert_eq!(Pick::Device.set(0, &mut s, &w), None);
        assert_eq!(Pick::Device.options(&s, &World { card_disabled: true, ..w.clone() }).list[0].title, "Disabled in Windows");
        let input = |audio| Pick::AudioIn.options(&Settings::default(), &World { audio, ..w.clone() });
        assert_eq!(input(AudioDevices::NoPicture).list[0].detail, "Available once there is a picture.");
        assert!(input(AudioDevices::Reading).list[0].title.starts_with("Reading"));
    }

    #[test]
    fn nothing_is_shown_as_chosen_that_is_not() {
        let mut w = world();
        let mut s = Settings::default();
        w.audio = AudioDevices::Known { inputs: vec!["Mic".into(), "Line In".into()], outputs: vec!["Speakers".into()], own: None };
        assert_eq!(Pick::AudioIn.options(&s, &w).sel, None);
        s.audio_out = "Headset".into();
        assert_eq!(Pick::AudioOut.options(&s, &w).sel, None);
        s.device = "Cam Link".into();
        assert_eq!(Pick::Device.options(&s, &w).sel, Some(1), "the card that stands in for the saved one");
        w.card = String::new();
        assert_eq!(Pick::Device.options(&s, &w).sel, None);
    }

    #[test]
    fn enabling_the_card_is_offered_only_when_it_is_off() {
        let offered = |off| menu(&Settings::default(), None, off).iter().any(|i| matches!(i, Item::Entry { act: Act::Key(Action::EnableCard), .. }));
        assert!(offered(true) && !offered(false));
    }

    #[test]
    fn dials_snap() {
        assert_eq!(Dial::LookAmount.snap(52.4), 50);
        assert_eq!(Dial::AudioOffset.snap(-400.0), -100);
        assert_eq!(Dial::AudioOffset.text(5), "+5 ms");
    }
}
