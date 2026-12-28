//! What the interface needs from the engine, so it can also run on made-up data (--settingspreview, self-test).

use nitid_engine::{Action, Engine, Fmt, Settings};

pub trait Host {
    fn apply(&self, s: Settings, restart_device: bool, relayout: bool);
    fn run(&self, action: Action);
    fn devices(&self) -> Vec<String>;
    fn formats(&self) -> Vec<Fmt>;
    /// (inputs, outputs); both empty while they are still being read
    fn audio_endpoints(&self) -> (Vec<String>, Vec<String>);
    fn audio_endpoints_ready(&self) -> bool;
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
    fn audio_endpoints(&self) -> (Vec<String>, Vec<String>) {
        Engine::audio_endpoints(self)
    }
    fn audio_endpoints_ready(&self) -> bool {
        Engine::audio_endpoints_ready(self)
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
    fn audio_endpoints(&self) -> (Vec<String>, Vec<String>) {
        (
            vec!["Game Capture HD60 S Audio (Game Capture HD60 S)".into(), "Microphone (USB Audio)".into()],
            vec!["Digital Output (High Definition Audio Device)".into(), "Speakers (High Definition Audio Device)".into(), "Headphones (USB Audio)".into()],
        )
    }
    fn audio_endpoints_ready(&self) -> bool {
        true
    }
    fn lut_files(&self) -> Vec<String> {
        self.luts.clone()
    }
    fn window(&self) -> isize {
        0
    }
    fn shutdown(&self) {}
}
