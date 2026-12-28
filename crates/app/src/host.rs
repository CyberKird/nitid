//! What the interface needs from the engine, so it can also run on made-up data (--settingspreview, self-test).

use nitid_engine::{Action, AudioDevices, Engine, Fmt, Settings};

pub trait Host {
    fn apply(&self, s: Settings, restart_device: bool, relayout: bool);
    fn run(&self, action: Action);
    fn devices(&self) -> Vec<String>;
    fn formats(&self) -> Vec<Fmt>;
    /// The capture device in use
    fn card(&self) -> String;
    /// It is switched off in Windows
    fn card_disabled(&self) -> bool;
    fn audio_devices(&self) -> AudioDevices;
    fn refresh_audio_devices(&self);
    fn lut_files(&self) -> Vec<String>;
    fn window(&self) -> isize;
    fn shutdown(&self);
}

impl Host for Engine {
    fn apply(&self, s: Settings, restart_device: bool, relayout: bool) {
        Engine::apply(self, s, restart_device, relayout)
    }
    fn run(&self, action: Action) {
        Engine::run(self, action)
    }
    fn devices(&self) -> Vec<String> {
        Engine::devices(self)
    }
    fn formats(&self) -> Vec<Fmt> {
        Engine::formats(self)
    }
    fn card(&self) -> String {
        Engine::card(self)
    }
    fn card_disabled(&self) -> bool {
        Engine::card_disabled(self)
    }
    fn audio_devices(&self) -> AudioDevices {
        Engine::audio_devices(self)
    }
    fn refresh_audio_devices(&self) {
        Engine::refresh_audio_devices(self)
    }
    fn lut_files(&self) -> Vec<String> {
        Engine::lut_files(self)
    }
    fn window(&self) -> isize {
        Engine::window(self)
    }
    fn shutdown(&self) {
        Engine::shutdown(self)
    }
}

/// Made-up card, formats and audio devices; remembers what it was asked to do
#[derive(Default)]
pub struct Dummy {
    pub luts: Vec<String>,
    /// No signal, so the audio devices are not known
    pub no_picture: bool,
    /// None of the audio inputs is the card's
    pub strange_audio: bool,
    pub calls: std::cell::RefCell<Vec<String>>,
}

impl Host for Dummy {
    fn apply(&self, _: Settings, restart_device: bool, relayout: bool) {
        self.calls.borrow_mut().push(format!("apply {restart_device} {relayout}"));
    }
    fn run(&self, action: Action) {
        self.calls.borrow_mut().push(format!("run {action:?}"));
    }
    fn devices(&self) -> Vec<String> {
        vec!["Game Capture HD60 S".into(), "OBS Virtual Camera".into()]
    }
    fn formats(&self) -> Vec<Fmt> {
        [("a", "1920x1080 60 fps NV12"), ("b", "1920x1080 60 fps YUY2"), ("c", "1280x720 60 fps NV12")]
            .map(|(key, label)| Fmt { key: key.into(), label: label.into() })
            .into()
    }
    fn card(&self) -> String {
        "Game Capture HD60 S".into()
    }
    fn card_disabled(&self) -> bool {
        self.no_picture
    }
    fn audio_devices(&self) -> AudioDevices {
        if self.no_picture {
            return AudioDevices::NoPicture;
        }
        AudioDevices::Known {
            inputs: vec!["Game Capture HD60 S Audio (Game Capture HD60 S)".into(), "Microphone (USB Audio)".into()],
            outputs: vec!["Digital Output (High Definition Audio Device)".into(), "Speakers (High Definition Audio Device)".into(), "Headphones (USB Audio)".into()],
            own: (!self.strange_audio).then_some(0),
        }
    }
    fn refresh_audio_devices(&self) {
        self.calls.borrow_mut().push("refresh audio".into());
    }
    fn lut_files(&self) -> Vec<String> {
        self.luts.clone()
    }
    fn window(&self) -> isize {
        0
    }
    fn shutdown(&self) {}
}
