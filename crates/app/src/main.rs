//! Nitid: low-latency capture card preview. This crate is the process entry, the settings window and the right-click
//! menu; the picture, the hotkeys and everything drawn in it belong to the engine.
#![windows_subsystem = "windows"]

mod app;
mod draw;
mod host;
mod model;
mod popup;
mod preview;
#[cfg(feature = "fake-engine")]
mod selftest;
mod settings_window;
mod theme;
mod win;

use app::Ctl;
use futures::StreamExt;
use gpui::AppContext as _;
use nitid_engine::{Engine, Settings, StartOptions, settings::data_dir};
use std::rc::Rc;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    win::realtime_process();
    if args.len() >= 2 && args[0] == "--settingspreview" {
        std::process::exit(preview::run(args));
    }
    #[cfg(feature = "fake-engine")]
    if args.first().is_some_and(|a| a == "--uitest") {
        std::process::exit(selftest::run());
    }
    if let Some(code) = nitid_engine::run_tool(&args) {
        std::process::exit(code);
    }
    if !win::claim_single_instance() {
        return; // the first one is in front now
    }

    move_old_data();
    let (mut settings, first_run) = Settings::load();
    let gpu_wanted = read_args(&args, &mut settings);
    let (engine, mut events) = match Engine::start(StartOptions { settings: settings.clone(), first_run, dev: args.iter().any(|a| a == "--dev") }) {
        Ok(started) => started,
        Err(e) => {
            win::error_box(&format!("Nitid could not start.\n\n{e:#}"));
            std::process::exit(1);
        }
    };

    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        if let Err(e) = cx.text_system().add_fonts(theme::fonts()) {
            eprintln!("fonts: {e:#}");
        }
        let ctl = cx.new(|_| Ctl::new(Rc::new(engine), settings, win::gpu(gpu_wanted.as_deref())));
        app::quit_hooks(&ctl, cx);
        cx.spawn(async move |cx| {
            // build the settings window while nothing happens
            let early = ctl.downgrade();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(2500)).await;
                let _ = early.update(cx, |c, cx| c.prepare_settings(cx));
            })
            .detach();
            while let Some(e) = events.next().await {
                cx.update(|cx| ctl.update(cx, |c, cx| c.event(e, cx)));
            }
            // the engine is gone without saying so
            cx.update(|cx| ctl.update(cx, |c, cx| c.event(nitid_engine::Event::Closed, cx)));
        })
        .detach();
    });
}

/// --device <name part>, --monitor <n>, --ls (start in the 1080p window), --stats; --gpu <name part> is returned.
/// --dev (F9 and F10 save raw frames) goes to the engine.
fn read_args(args: &[String], s: &mut Settings) -> Option<String> {
    let mut gpu = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--device" => s.device = it.next().cloned().unwrap_or_else(|| s.device.clone()),
            "--monitor" => {
                if let Some(m) = it.next() {
                    s.monitor = m.trim().parse::<i32>().map_or_else(|_| m.clone(), |n| format!(r"\\.\DISPLAY{n}"));
                }
            }
            "--gpu" => gpu = it.next().cloned(),
            "--stats" => s.stats = true,
            "--ls" => s.fullscreen = false,
            _ => {}
        }
    }
    gpu
}

/// A user coming from the old ElgatoPreview name gets that folder moved over once (Ui.cs, AppData)
fn move_old_data() {
    if std::env::var_os("NITID_DATA_DIR").is_some() {
        return;
    }
    let new = data_dir();
    let old = new.with_file_name("ElgatoPreview");
    if !old.exists() {
        return;
    }
    let (from, to) = (old.join("settings.json"), new.join("settings.json"));
    if !new.exists() {
        let _ = std::fs::rename(&old, &new);
    } else if !to.exists() && from.exists() {
        let _ = std::fs::copy(from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        let mut s = Settings::default();
        let args = ["--device", "Cam", "--monitor", "2", "--gpu", "6800", "--ls", "--stats", "--device"].map(String::from);
        assert_eq!(read_args(&args, &mut s).as_deref(), Some("6800"));
        assert_eq!((s.device.as_str(), s.monitor.as_str(), s.fullscreen, s.stats), ("Cam", r"\\.\DISPLAY2", false, true));
    }
}
