//! --comparetest [dir]: a made-up picture through a LUT with every sharpening scaler, then with the compare key held, then
//! let go, on both ways to the screen (straight from the card, and from the RGB frames of frame generation). Held, it must
//! be plain bicubic to the last bit; let go, what it was before. With a folder, both pictures are saved as PNG.

use super::*;
use crate::render::Time;
use crate::settings::{LOOK_LUT, LOOK_OFF};
use std::sync::atomic::Ordering::Release;

const OW: i32 = 3840;
const OH: i32 = 2160;

/// A warm evening: smooth sky, hills with fine texture, a few hard coloured edges (YUY2, 1920x1080)
pub fn scene() -> Vec<u8> {
    let at = |x: f64, y: f64| -> [f64; 3] {
        let hill = 0.62 + 0.05 * (x * 7.0).sin() + 0.03 * (x * 19.0 + 1.0).sin();
        let near = 0.8 + 0.03 * (x * 11.0 + 2.0).sin();
        let sun = ((x - 0.68) * 1.78).hypot(y - 0.42);
        if y > near {
            let g = 0.16 + 0.07 * ((x * 900.0).sin() * (y * 700.0 + x * 300.0).sin());
            [g * 0.8, g, g * 0.6]
        } else if y > hill {
            let g = 0.3 + 0.06 * (x * 500.0 + (y * 420.0).sin() * 2.0).sin();
            [g, g * 0.85, g * 0.9]
        } else if sun < 0.055 {
            [1.0, 0.93, 0.75]
        } else {
            let glow = (0.35 / (sun + 0.25)).min(1.0);
            [0.35 + 0.55 * glow * y * 1.4, 0.42 + 0.25 * glow * y, 0.62 - 0.2 * y]
        }
    };
    let mut out = Vec::with_capacity(FRAME);
    for y in 0..H {
        for x in (0..W).step_by(2) {
            let [a, b] = [x, x + 1].map(|x| at(x as f64 / W as f64, y as f64 / H as f64));
            let luma = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            let (ya, yb) = (luma(a), luma(b));
            let code = |v: f64, scale: f64, zero: f64| (zero + v * scale).round().clamp(1.0, 254.0) as u8;
            let (u, v) = ((a[2] - ya) / 1.8556, (a[0] - ya) / 1.5748);
            out.extend([code(ya, 219.0, 16.0), code(u, 224.0, 128.0), code(yb, 219.0, 16.0), code(v, 224.0, 128.0)]);
        }
    }
    out
}

/// R10G10B10A2 words to a PNG
pub fn png(words: &[u8], w: i32, h: i32, path: &Path) -> bool {
    let bgra: Vec<u8> = words
        .chunks_exact(4)
        .flat_map(|c| {
            let v = u32::from_le_bytes(c.try_into().unwrap());
            [(v >> 22) as u8, (v >> 12) as u8, (v >> 2) as u8, 255]
        })
        .collect();
    gdi::save_png(w, h, &bgra, path)
}

/// Warmer and with more contrast, so the look is easy to see
fn cube() -> String {
    let mut s = "LUT_3D_SIZE 2\n".to_string();
    for i in 0..8 {
        let [r, g, b] = [i & 1, i >> 1 & 1, i >> 2 & 1].map(|v| v as f32);
        s += &format!("{} {} {}\n", 0.05 + 0.95 * r, 0.02 + 0.9 * g, 0.75 * b);
    }
    s
}

pub fn run(dir: Option<&Path>) -> anyhow::Result<i32> {
    let mut t = Checks::default();
    let r = Hidden::small()?;
    let ctl = r.ctl.clone();
    let file = std::env::temp_dir().join(format!("nitid-compare-{}.cube", std::process::id()));
    std::fs::write(&file, cube())?;
    let loaded = r.set_lut(Some(&file));
    let _ = std::fs::remove_file(&file);
    loaded?;
    ctl.look_amount.set(1.0);
    ctl.cnn_sharpen.store(true, Release);
    let bytes = scene();
    let mut c = r.lock();
    c.test_frame(&Frame::packed(&bytes, W, H))?;
    let off = |a: &[u8], b: &[u8]| a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| a != b).count();
    for direct in [true, false] {
        let way = if direct { "straight" } else { "frame generation" };
        let mut shot = |look: i32, scaler: i32, held: bool| -> anyhow::Result<Vec<u8>> {
            ctl.look.store(look, Release);
            ctl.scaler.store(scaler, Release);
            ctl.original.store(held, Release);
            c.test_look(OW, OH, Time::Nothing, direct)?;
            c.test_read(true)
        };
        let plain = shot(LOOK_OFF, 0, false)?;
        for (scaler, name) in [(3, "FSR 1"), (4, "AI 2x + sharpening")] {
            let set = shot(LOOK_LUT, scaler, false)?;
            let held = shot(LOOK_LUT, scaler, true)?;
            let back = shot(LOOK_LUT, scaler, false)?;
            t.check(off(&set, &plain) > 1_000_000, format!("{way}, {name}: the settings change the picture"));
            t.check(held == plain, format!("{way}, {name}: held, it is plain bicubic"));
            // FSR 1 itself is not bit-stable from run to run (looktest.rs)
            let n = off(&set, &back);
            t.check(n < 100, format!("{way}, {name}: let go, it is what it was ({n} pixels differ)"));
        }
    }
    drop(c);
    if let Some(dir) = dir {
        ctl.look.store(LOOK_LUT, Release);
        ctl.scaler.store(4, Release);
        ctl.set_target(OW, OH);
        for (held, name) in [(false, "compare-settings.png"), (true, "compare-original.png")] {
            ctl.original.store(held, Release);
            ctl.set_overlay(if held { "Original" } else { "" }, 1.5, false);
            let shown = r.lock().test_screen()?;
            t.check(png(&shown, OW, OH, &dir.join(name)), name);
        }
    }
    Ok(t.result("comparetest"))
}
