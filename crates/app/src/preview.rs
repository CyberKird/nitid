//! --settingspreview <out.png> [scale] [advanced] [menu] [disabled] [nopicture] [choose] [hover=N press=N focus=N] [height=N]: draws only
//! the settings window (or the menus and lists) with made-up data, far off every screen and without taking focus, saves a picture and exits.
//! No capture card, no engine, nothing saved to the settings.

use crate::app::Ctl;
use crate::draw::mix;
use crate::host::Dummy;
use crate::model::*;
use crate::popup::Content;
use crate::settings_window::Target;
use crate::{theme, win};
use gpui::{AppContext as _, AsyncApp, WeakEntity};
use nitid_engine::Settings;
use std::rc::Rc;
use std::time::Duration;

type Shot = (u32, u32, Vec<u8>);

pub fn run(args: Vec<String>) -> i32 {
    win::OFFSCREEN.store(true, std::sync::atomic::Ordering::Relaxed);
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        cx.text_system().add_fonts(theme::fonts()).expect("fonts");
        let has = |w: &str| args.iter().any(|a| a == w);
        let mut cfg = Settings { frame_gen: true, output_rate: 90, stats: true, look: 1, fg_best_quality: has("advanced"), ..Default::default() };
        let none = has("disabled");
        cfg.look_lut = "Nitid-Enhance-Balanced.cube".into();
        let luts = if none { vec![] } else { vec![cfg.look_lut.clone()] };
        let host = Rc::new(Dummy { luts, no_picture: has("nopicture"), strange_audio: has("choose"), ..Default::default() });
        if has("choose") {
            cfg.audio_in = "Digital Audio Interface".into();
        }
        let gpu = win::gpu(None);
        let ctl = cx.new(|_| {
            let mut c = Ctl::new(host, cfg, gpu);
            c.persist = false;
            c
        });
        let args = args.clone();
        cx.spawn(async move |cx| {
            let r = shoot(&ctl.downgrade(), cx, &args).await;
            if let Err(e) = &r {
                eprintln!("{e:#}");
            }
            std::process::exit(r.is_err() as i32);
        })
        .detach();
    });
    0
}

async fn settle(cx: &mut AsyncApp) {
    cx.background_executor().timer(Duration::from_millis(350)).await;
}

async fn shoot(ctl: &WeakEntity<Ctl>, cx: &mut AsyncApp, args: &[String]) -> anyhow::Result<()> {
    let scale: f32 = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(1.0);
    let has = |w: &str| args.iter().any(|a| a == w);
    let num = |w: &str| args.iter().find_map(|a| a.strip_prefix(w)?.parse::<usize>().ok());
    if let Some(h) = num("height=") {
        win::OFFSCREEN_HEIGHT.store(h as i32, std::sync::atomic::Ordering::Relaxed);
    }
    let snap = |h: isize| win::snapshot(h).ok_or_else(|| anyhow::anyhow!("no picture"));

    let shot = if has("menu") {
        let items = ctl.update(cx, |c, _| menu(&c.cfg, c.gpu.as_ref(), c.host.card_disabled()))?;
        let mut parts = Vec::new();
        let h = Ctl::popup_for_picture(ctl, cx, Content::Menu { items: items.clone(), level: 0 }, Some(4), scale).await?;
        settle(cx).await;
        parts.push(snap(h)?);
        for it in &items {
            if let Item::Entry { act: Act::Sub(sub), .. } = it {
                Ctl::popup_for_picture(ctl, cx, Content::Menu { items: sub.clone(), level: 1 }, None, scale).await?;
                settle(cx).await;
                parts.push(snap(h)?);
            }
        }
        let cfg = ctl.update(cx, |c, _| c.cfg.clone())?;
        for p in [Pick::Scaling, Pick::Pace] {
            let world = ctl.update(cx, |c, _| c.world())?;
            let opts = p.options(&cfg, &world);
            let content = Content::List { opts, row: 0, from: WeakEntity::new_invalid(), min_w: 300.0 * scale };
            Ctl::popup_for_picture(ctl, cx, content, Some(1), scale).await?;
            settle(cx).await;
            parts.push(snap(h)?);
        }
        sheet(parts, scale, 0x5F6B74)
    } else {
        let s = Ctl::settings_for_test(ctl, cx, Some(scale)).await?;
        s.window.update(cx, |_, window, cx| {
            s.view.update(cx, |v, cx| {
                v.clock.instant = true;
                v.refit(window, cx);
                cx.notify();
            })
        })?;
        settle(cx).await;
        // one row pointed at, one pressed, one with the keyboard focus
        s.window.update(cx, |_, _, cx| {
            s.view.update(cx, |v, cx| {
                let row = |w: &str| num(w).map(Target::Row);
                v.pressed = row("press=");
                v.hover = v.pressed.or(row("hover="));
                v.focus = row("focus=");
                v.cues = v.focus.is_some();
                cx.notify();
            })
        })?;
        settle(cx).await;
        snap(s.hwnd)?
    };
    save(&args[1], &shot)
}

/// Pictures in columns on a plain background, as over a game picture
fn sheet(parts: Vec<Shot>, scale: f32, back: u32) -> Shot {
    let gap = (28.0 * scale) as u32;
    // the menu, its submenus below each other, then the two lists
    let lists = parts.len() - 2;
    let columns = [&parts[..1], &parts[1..lists], &parts[lists..]];
    let w = columns.iter().map(|c| c.iter().map(|p| p.0).max().unwrap_or(0) + gap).sum::<u32>() + gap;
    let h = columns.iter().map(|c| c.iter().map(|p| p.1 + gap).sum::<u32>()).max().unwrap_or(0) + gap;
    let mut out = vec![255u8; (w * h * 4) as usize];
    for (i, px) in out.chunks_exact_mut(4).enumerate() {
        let c = mix(back, 0x1B2126, (i as u32 / w) as f32 / h as f32);
        px[..3].copy_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, c as u8]);
    }
    let mut x = gap;
    for c in columns {
        let mut y = gap;
        for (pw, ph, px) in c {
            for line in 0..*ph {
                let from = (line * pw * 4) as usize;
                let to = (((y + line) * w + x) * 4) as usize;
                out[to..to + (*pw * 4) as usize].copy_from_slice(&px[from..from + (*pw * 4) as usize]);
            }
            y += ph + gap;
        }
        x += c.iter().map(|p| p.0).max().unwrap_or(0) + gap;
    }
    (w, h, out)
}

fn save(path: &str, (w, h, px): &Shot) -> anyhow::Result<()> {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), *w, *h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()?.write_image_data(px)?;
    Ok(())
}
