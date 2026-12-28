//! --uitest (feature fake-engine): the settings window and the menu on made-up data, far off every screen, driven by
//! mouse and keyboard messages posted to those windows only. Prints one line per check. Needs NITID_DATA_DIR.

use crate::app::Ctl;
use crate::draw::R;
use crate::host::Dummy;
use crate::settings_window::Target;
use crate::win::{self, input};
use crate::{model::Item, popup::Content, theme};
use gpui::{AppContext as _, AsyncApp};
use nitid_engine::{Event, Settings, settings::data_dir};
use std::rc::Rc;
use std::time::Duration;

pub fn run() -> i32 {
    if std::env::var_os("NITID_DATA_DIR").is_none() {
        eprintln!("set NITID_DATA_DIR");
        return 2;
    }
    win::OFFSCREEN.store(true, std::sync::atomic::Ordering::Relaxed);
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        cx.text_system().add_fonts(theme::fonts()).expect("fonts");
        let host = Rc::new(Dummy { luts: vec!["a.cube".into(), "b.cube".into()], ..Default::default() });
        let h = host.clone();
        let ctl = cx.new(|_| Ctl::new(h, Settings::default(), None));
        cx.spawn(async move |cx| {
            let code = match checks(&ctl, &host, cx).await {
                Ok(0) => 0,
                Ok(n) => {
                    println!("{n} check(s) FAILED");
                    1
                }
                Err(e) => {
                    println!("stopped: {e:#}");
                    1
                }
            };
            std::process::exit(code);
        })
        .detach();
    });
    0
}

async fn wait(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor().timer(Duration::from_millis(ms)).await;
}

fn middle(r: R) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

async fn click(cx: &mut AsyncApp, h: isize, p: (f32, f32)) {
    input::point(h, p.0, p.1);
    input::press(h, p.0, p.1);
    input::release(h, p.0, p.1);
    wait(cx, 120).await;
}

async fn checks(ctl: &gpui::Entity<Ctl>, host: &Rc<Dummy>, cx: &mut AsyncApp) -> anyhow::Result<u32> {
    let mut bad = 0;
    let mut check = |what: &str, ok: bool| {
        println!("{} {what}", if ok { "  ok  " } else { " FAIL " });
        bad += !ok as u32;
    };
    let weak = ctl.downgrade();
    let s = Ctl::settings_for_test(&weak, cx, None).await?;
    wait(cx, 500).await;
    let h = s.hwnd;
    let cfg = |cx: &mut AsyncApp| cx.update(|cx| ctl.read(cx).cfg.clone());
    let last = || host.calls.borrow().last().cloned().unwrap_or_default();
    let place = |cx: &mut AsyncApp, title: &str| {
        cx.update(|cx| {
            let v = s.view.read(cx);
            let i = v.row_named(title);
            let r = v.rect_of(Target::Row(i));
            middle(r.unwrap_or_else(|| panic!("{title} is not drawn")))
        })
    };
    let p = place(cx, "VSync");
    click(cx, h, p).await;
    check("click on a switch", cfg(cx).vsync && last() == "apply false false");
    let p = place(cx, "Always on top");
    click(cx, h, p).await;
    check("always on top moves the window", cfg(cx).top_most && last() == "apply false true");

    let p = place(cx, "Mute");
    click(cx, h, p).await;
    check("mute does not restart anything", cfg(cx).mute && last() == "apply false false");
    let r = cx.update(|cx| {
        let v = s.view.read(cx);
        v.track_of(v.row_named("Volume"))
    });
    input::press(h, r.x + r.w * 0.4, r.y + r.h / 2.0);
    input::release(h, r.x + r.w * 0.4, r.y + r.h / 2.0);
    wait(cx, 150).await;
    check("the volume fader", cfg(cx).volume == 40 && last() == "apply false false");

    let p = place(cx, "Capture device");
    click(cx, h, p).await;
    wait(cx, 250).await;
    let list = cx.update(|cx| ctl.read(cx).popups_for_test()[0].clone());
    check("a dropdown opens its list", list.as_ref().is_some_and(|l| win::visible(l.hwnd)));
    if let Some(l) = list {
        let p = cx.update(|cx| l.view.read(cx).row_rect(1).map(middle)).unwrap_or_default();
        click(cx, l.hwnd, p).await;
        check("picking a device restarts the capture", cfg(cx).device == "OBS Virtual Camera" && last() == "apply true false");
        check("the list closes", !win::visible(l.hwnd));
        let p = place(cx, "Capture device");
        click(cx, h, p).await;
        wait(cx, 200).await;
        let open = win::visible(l.hwnd);
        click(cx, h, (3.0, 3.0)).await;
        check("a click outside only closes the list", open && !win::visible(l.hwnd));
    }

    let (x, y) = cx.update(|cx| {
        let v = s.view.read(cx);
        middle(v.track_of(v.row_named("Sync offset")))
    });
    input::press(h, x, y);
    for d in 1..=20 {
        input::drag(h, x + d as f32 * 4.0, y);
    }
    input::release(h, x + 80.0, y);
    wait(cx, 200).await;
    let dragged = cfg(cx).audio_offset_ms;
    check("dragging a slider", dragged > 0 && dragged % 5 == 0);
    input::key(h, 0x27); // right
    wait(cx, 150).await;
    check("arrow keys step it", cfg(cx).audio_offset_ms == dragged + 5);

    wait(cx, 500).await;
    let saved = std::fs::read_to_string(data_dir().join("settings.json")).unwrap_or_default();
    check("saved shortly after", Settings::parse(&saved) == Some(cfg(cx)));

    // the page scrolls when it is taller than its window
    let b = win::bounds(h).unwrap_or_default();
    win::place(h, win::Rc { h: 500, ..b });
    wait(cx, 200).await;
    let y0 = place(cx, "Monitor").1;
    input::wheel(h, -1);
    wait(cx, 200).await;
    let y1 = place(cx, "Monitor").1;
    check(&format!("the wheel scrolls ({y0} -> {y1})"), y1 < y0);
    for _ in 0..24 {
        input::key(h, 0x09); // tab, down to the last row
    }
    wait(cx, 300).await;
    let far = cx.update(|cx| {
        let v = s.view.read(cx);
        (v.focus, v.focus.and_then(|t| v.rect_of(t)))
    });
    check(&format!("tab scrolls to what it reaches ({far:?})"), far.1.is_some_and(|r| r.y > 0.0));
    input::wheel(h, 30);
    win::place(h, b);
    wait(cx, 200).await;

    input::point(h, 3.0, 3.0);
    wait(cx, 700).await;
    let before = cx.update(|cx| s.view.read(cx).drawn);
    wait(cx, 2500).await;
    let after = cx.update(|cx| s.view.read(cx).drawn);
    check(&format!("nothing redraws at rest ({before} -> {after})"), before == after);

    let mut other = cfg(cx);
    other.vsync = false;
    cx.update(|cx| ctl.update(cx, |c, cx| c.event(Event::SettingsChanged(Box::new(other)), cx)));
    wait(cx, 250).await;
    let redrawn = cx.update(|cx| s.view.read(cx).drawn);
    check("a key pressed in the preview shows here", redrawn > after && !cfg(cx).vsync);

    input::key(h, 0x1B);
    wait(cx, 200).await;
    check("Esc hides the window", !win::visible(h));
    let t = std::time::Instant::now();
    cx.update(|cx| ctl.update(cx, |c, cx| c.event(Event::OpenSettings, cx)));
    while !win::visible(h) && t.elapsed().as_millis() < 2000 {
        wait(cx, 1).await;
    }
    check(&format!("F2 shows it again ({} ms)", t.elapsed().as_millis()), win::visible(h));
    check("and asks for the audio devices again", last() == "refresh audio");
    wait(cx, 400).await;

    cx.update(|cx| ctl.update(cx, |c, cx| c.event(Event::OpenMenu { x: -25000, y: -25000 }, cx)));
    wait(cx, 600).await;
    let [_, menu, _] = cx.update(|cx| ctl.read(cx).popups_for_test());
    let Some(menu) = menu else { anyhow::bail!("no menu") };
    check("right click opens the menu", win::visible(menu.hwnd));
    let entry = |cx: &mut AsyncApp, v: &gpui::Entity<crate::popup::PopupView>, name: &str| {
        cx.update(|cx| {
            let v = v.read(cx);
            let Content::Menu { items, .. } = &v.content else { panic!("not a menu") };
            let i = items.iter().position(|i| matches!(i, Item::Entry { text, .. } if text.starts_with(name))).unwrap();
            middle(v.row_rect(i).unwrap())
        })
    };
    let p = entry(cx, &menu.view, "Volume");
    click(cx, menu.hwnd, p).await;
    wait(cx, 300).await;
    let [_, _, sub] = cx.update(|cx| ctl.read(cx).popups_for_test());
    let Some(sub) = sub else { anyhow::bail!("no volume submenu") };
    let p = entry(cx, &sub.view, "75 %");
    click(cx, sub.hwnd, p).await;
    check("a volume from the menu, audible again", cfg(cx).volume == 75 && !cfg(cx).mute && !win::visible(menu.hwnd));
    cx.update(|cx| ctl.update(cx, |c, cx| c.event(Event::OpenMenu { x: -25000, y: -25000 }, cx)));
    wait(cx, 600).await;
    let p = entry(cx, &menu.view, "Picture");
    input::point(menu.hwnd, p.0, p.1);
    wait(cx, win::menu_delay() + 400).await;
    let [_, _, sub] = cx.update(|cx| ctl.read(cx).popups_for_test());
    let Some(sub) = sub else { anyhow::bail!("no submenu") };
    check("resting on Picture opens it", win::visible(sub.hwnd));
    let p = entry(cx, &sub.view, "Sharpen after");
    click(cx, sub.hwnd, p).await;
    check("an entry of it flips its setting", cfg(cx).cnn_sharpen);
    check("and closes both", !win::visible(sub.hwnd) && !win::visible(menu.hwnd));
    cx.update(|cx| ctl.update(cx, |c, cx| c.event(Event::OpenMenu { x: -25000, y: -25000 }, cx)));
    wait(cx, 300).await;
    for vk in [0x28, 0x28, 0x0D] {
        input::key(menu.hwnd, vk); // down, down, enter
    }
    wait(cx, 200).await;
    check("the keyboard walks the menu", last() == "run Fullscreen" && !win::visible(menu.hwnd));
    Ok(bad)
}
