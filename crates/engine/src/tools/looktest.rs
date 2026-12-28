//! --looktest <dir> <name>[,<name>...] [x,y,w,h;...] (LookTest.cs): reads <name>.yuv (1920x1080 YUY2), renders every look
//! through FSR 1 to a 3840x2160 10-bit target like the app, and prints per preset: GPU ms of the look pass (timestamps,
//! p50/p90 of 200 runs), faithfulness against Off (mean luma change, mean hue shift, mean saturation change, share of
//! pixels changed) and whether a neutral pass (intensity 0, forced) is bit-identical to Off. Writes <name>_<preset>.png
//! (4K) and, per crop rectangle (4K pixels), <name>_<preset>_c<i>.png at 1:1 plus <name>_<preset>_c<i>_amp.png with the
//! contrast around the crop's mean x8 (shows banding). An identity.cube is written to <dir>\luts and used for the LUT
//! preset (must come out unchanged).

use super::*;
use crate::looks::{DEBAND, FAITHFUL};
use crate::render::Time;
use crate::settings::{LOOK_LUT, LOOK_OFF};
use std::fmt::Write;
use std::sync::atomic::Ordering::Release;

const OW: i32 = 3840;
const OH: i32 = 2160;
type Rect = [i32; 4];

fn words(b: Vec<u8>) -> Vec<u32> {
    b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

pub fn run(dir: &Path, names: &str, crops: &str) -> anyhow::Result<i32> {
    let r = Hidden::small()?;
    let ctl = &r.ctl;
    ctl.scaler.store(3, Release);
    let rects: Vec<Rect> = crops
        .split(';')
        .filter(|c| !c.is_empty())
        .map(|c| c.split(',').map(|v| Ok(v.trim().parse()?)).collect::<anyhow::Result<Vec<i32>>>()?.try_into().map_err(|_| anyhow::anyhow!("crop {c}")))
        .collect::<anyhow::Result<_>>()?;
    std::fs::create_dir_all(dir.join("luts"))?;
    let identity = dir.join("luts").join("identity.cube");
    std::fs::write(&identity, identity_cube(33))?;
    if let Err(e) = r.set_lut(Some(&identity)) {
        println!("LUT load failed: {e}");
    }
    let mut log = String::new();
    let mut say = |s: String| {
        println!("{s}");
        log += &(s + "\r\n");
    };
    let set = |look: i32, amount: f32| {
        ctl.look.store(look, Release);
        ctl.look_amount.set(amount);
    };
    for name in names.split(',') {
        let f = read(&dir.join(format!("{name}.yuv")))?;
        let stem = |tag: &str| dir.join(format!("{name}_{tag}")).to_string_lossy().into_owned();
        let mut c = r.lock();
        c.test_frame(&Frame::packed(&f, W, H))?;
        set(LOOK_OFF, 0.0);
        c.test_look(OW, OH, Time::Nothing, false)?;
        c.test_look(OW, OH, Time::Nothing, false)?;
        // FSR 1 alone is not bit-stable run to run on some frames (0-43 pixels by 1 step): the look is also compared at its
        // own output
        let off = words(c.test_read(true)?);
        save(&off, &stem("off"), &rects, None);
        // neutral: the pass forced on with intensity 0 must give exactly the same bits as no pass
        c.set_look_always(true);
        set(FAITHFUL, 0.0);
        c.test_look(OW, OH, Time::Nothing, false)?;
        let img = words(c.test_read(true)?);
        let src_diff = c.test_look_vs_source()?;
        c.set_look_always(false);
        let verdict = |n: usize, what: &str| if n == 0 { "BIT-IDENTICAL".to_string() } else { format!("DIFFERENT ({n} {what})") };
        let diff = off.iter().zip(&img).filter(|(a, b)| a != b).count();
        say(format!(
            "{name} neutral pass (forced, intensity 0) vs off: look output {} to its input; 4K result {}",
            verdict(src_diff, "texels"), verdict(diff, "pixels")
        ));
        for (tag, look, amount) in [("faithful50", FAITHFUL, 0.5), ("faithful100", FAITHFUL, 1.0), ("deband100", DEBAND, 1.0), ("lutidentity", LOOK_LUT, 1.0)] {
            set(look, amount);
            let (p50, p90) = gpu_times(|| c.test_look(OW, OH, Time::LookPass, false))?;
            c.test_look(OW, OH, Time::Nothing, false)?;
            let img = words(c.test_read(true)?);
            say(format!("{name} {tag:<12} look pass GPU ms p50 {p50:.3} p90 {p90:.3} | {}", faith(&off, &img)));
            save(&img, &stem(tag), &rects, Some(&off));
        }
        // the direct path (no frame generation) with a non-RGB scaler goes through the RGB frame when a look is on
        set(FAITHFUL, 0.5);
        ctl.scaler.store(0, Release);
        c.test_look(OW, OH, Time::Nothing, true)?;
        save(&words(c.test_read(true)?), &stem("faithful50_bicubic_direct"), &[], None);
        ctl.scaler.store(3, Release);
        ctl.look.store(LOOK_OFF, Release);
        let (p50, _) = gpu_times(|| c.test_look(OW, OH, Time::WholeBlit, false))?;
        say(format!("{name} FSR 1 to 4K without look: whole blit GPU ms p50 {p50:.3}"));
        set(FAITHFUL, 1.0);
        let (p50, _) = gpu_times(|| c.test_look(OW, OH, Time::WholeBlit, false))?;
        say(format!("{name} FSR 1 to 4K with Faithful+ 100%: whole blit GPU ms p50 {p50:.3}"));
    }
    crate::util::append(&dir.join("looktest.txt"), &log);
    Ok(0)
}

fn identity_cube(n: u32) -> String {
    let mut s = format!("# identity\nLUT_3D_SIZE {n}\n");
    let v = |i: u32| i as f64 / (n as f64 - 1.0);
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let _ = writeln!(s, "{:.6} {:.6} {:.6}", v(r), v(g), v(b));
            }
        }
    }
    s
}

fn rgb(v: u32) -> [f32; 3] {
    [0, 10, 20].map(|k| ((v >> k) & 1023) as f32 / 1023.0)
}

fn luma(v: [f32; 3]) -> f64 {
    (0.2126 * v[0] as f64) + 0.7152 * v[1] as f64 + 0.0722 * v[2] as f64
}

fn hsv([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let (mx, mn) = (r.max(g.max(b)), r.min(g.min(b)));
    let d = mx - mn;
    let s = if mx > 0.0 { d / mx } else { 0.0 };
    let h = if d <= 0.0 {
        0.0
    } else if mx == r {
        60.0 * (((g - b) / d + 6.0) % 6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s, mx)
}

/// Hue: |shift| only where it means something (saturation > 0.15 and value > 0.1 in Off), plus the signed shift weighted by
/// saturation x value over every pixel, so near-grey pixels whose hue is just noise count as little as they show.
/// Saturation (HSV) everywhere.
fn faith(a: &[u32], b: &[u32]) -> String {
    let (mut dy, mut ady, mut dh, mut ds, mut ads, mut hw, mut wsum) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    let (mut nh, mut changed, mut max) = (0u64, 0u64, 0u32);
    let mut hues = Vec::new();
    for (i, (&pa, &pb)) in a.iter().zip(b).enumerate() {
        let (x, y) = (rgb(pa), rgb(pb));
        let ly = luma([y[0] - x[0], y[1] - x[1], y[2] - x[2]]);
        dy += ly;
        ady += ly.abs();
        let ((h0, s0, v0), (h1, s1, _)) = (hsv(x), hsv(y));
        ds += (s1 - s0) as f64;
        ads += (s1 - s0).abs() as f64;
        let mut sd = h1 - h0;
        if sd > 180.0 {
            sd -= 360.0;
        } else if sd < -180.0 {
            sd += 360.0;
        }
        let cw = s0 * v0;
        hw += (sd * cw) as f64;
        wsum += cw as f64;
        if s0 > 0.15 && v0 > 0.1 {
            dh += sd.abs() as f64;
            nh += 1;
            if i & 3 == 0 {
                hues.push(sd.abs());
            }
        }
        changed += (pa != pb) as u64;
        for k in [0, 10, 20] {
            max = max.max(((pa >> k) & 1023).abs_diff((pb >> k) & 1023));
        }
    }
    hues.sort_by(f32::total_cmp);
    let n = a.len() as f64;
    let p99 = hues.get(hues.len() * 99 / 100).copied().unwrap_or(0.0);
    format!(
        "dY mean {:+.4} abs {:.4} | hue |shift| mean {:.3} deg p99 {p99:.2}, signed chroma-weighted {:+.3} deg | dS mean {:+.4} abs {:.4} | changed {:.1}% | max channel change {max} of 1023",
        dy / n, ady / n, if nh > 0 { dh / nh as f64 } else { 0.0 }, if wsum > 0.0 { hw / wsum } else { 0.0 }, ds / n, ads / n,
        changed as f64 * 100.0 / n
    )
}

/// 4K PNG (8-bit, rounded) plus 1:1 crops and contrast-amplified crops (x8 around the mean of the reference crop)
fn save(px: &[u32], stem: &str, rects: &[Rect], reference: Option<&[u32]>) {
    png(px, [0, 0, OW, OH], format!("{stem}.png"), 1.0, 0.0);
    for (c, &q) in rects.iter().enumerate() {
        png(px, q, format!("{stem}_c{c}.png"), 1.0, 0.0);
        let src = reference.unwrap_or(px);
        let mean = pixels(q).map(|i| luma(rgb(src[i]))).sum::<f64>() / (q[2] * q[3]) as f64;
        png(px, q, format!("{stem}_c{c}_amp.png"), 8.0, mean as f32);
    }
}

fn pixels([x, y, w, h]: Rect) -> impl Iterator<Item = usize> {
    (y..y + h).flat_map(move |r| (x..x + w).map(move |c| (r * OW + c) as usize))
}

fn png(px: &[u32], q: Rect, path: String, gain: f32, mid: f32) {
    let to8 = |f: f32| (((f - mid) * gain + if gain == 1.0 { 0.0 } else { 0.5 }) * 255.0).round_ties_even().clamp(0.0, 255.0) as u8;
    let bgra: Vec<u8> = pixels(q)
        .flat_map(|i| {
            let v = rgb(px[i]);
            [to8(v[2]), to8(v[1]), to8(v[0]), 255]
        })
        .collect();
    gdi::save_png(q[2], q[3], &bgra, Path::new(&path));
}
