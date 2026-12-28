//! Picture fidelity tests (offline, files only, FidTest.cs):
//!   --fidtest chroma <dir> <name>[,<name>...]  each <name>.yuv (one 1920x1080 YUY2 frame) converted at 1:1 with bilinear
//!        and with Catmull-Rom chroma: <name>_c0.rgb10 / _c1.rgb10 (raw R10G10B10A2), plus the direct 4K bicubic path as
//!        <name>_c0_4k.rgba / _c1_4k.rgba (8-bit), and the GPU time of both passes
//!   --fidtest dn <clip.yuv> <outdir>  temporal denoise: static noise (a frame repeated with card-like noise added), the
//!        real clip in order with the filter off and on (dumps raw_seq.rgb10 / dn_seq.rgb10 for analysis), and frame
//!        generation quality on the clip's even frames (in-between frame scored against the odd real frame)
//!   --fidtest sr <dir> <names> <weights>[,...]  upscalers on held-out frames, see sr()

use super::harness_gpu::Gpu;
use super::*;
use crate::render::Which;
use crate::util::Random;
use std::io::Write;
use std::sync::atomic::Ordering::Release;

pub fn run(a: &[&str]) -> anyhow::Result<i32> {
    match a {
        ["chroma", dir, names, ..] => chroma(Path::new(dir), names),
        ["dn", clip, out, ..] => dn(Path::new(clip), Path::new(out)),
        ["sr", dir, names, weights, ..] => sr(Path::new(dir), names, weights),
        _ => {
            println!("usage: --fidtest chroma <dir> <names> | --fidtest dn <clip.yuv> <outdir> | --fidtest sr <dir> <names> <weights>");
            Ok(2)
        }
    }
}

fn bytes(px: &[u32]) -> Vec<u8> {
    px.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn chroma(dir: &Path, names: &str) -> anyhow::Result<i32> {
    let r = Hidden::small()?;
    for name in names.split(',') {
        let f = read(&dir.join(format!("{name}.yuv")))?;
        for cubic in [false, true] {
            r.ctl.chroma_cubic.store(cubic, Release);
            let out = |tail: &str| dir.join(format!("{name}_c{}{tail}", cubic as i32));
            let mut c = r.lock();
            c.test_frame(&Frame::packed(&f, W, H))?;
            std::fs::write(out(".rgb10"), bytes(&c.read_rgb10(Which::Cur)?))?;
            let (t1, _) = gpu_times(|| c.test_to_rgb())?;
            let (t4, _) = gpu_times(|| c.test_scale(0, true, 3840, 2160))?;
            std::fs::write(out("_4k.rgba"), c.test_read(false)?)?;
            println!("{name} chroma {}  1:1 to RGB p50 {t1:.3} ms   direct 4K bicubic p50 {t4:.3} ms", if cubic { "Catmull-Rom" } else { "bilinear   " });
        }
    }
    Ok(0)
}

/// Upscalers on held-out frames: <name>.yuv is a 960x540 YUY2 input made from a real 1080p frame (tools/fid/make_sr.py);
/// every scaler takes it to 1920x1080 through the app's own passes and writes <name>_<scaler>.rgba (8-bit RGBA) for
/// scoring. weights: comma list of cnn.weights files ("embedded" = the shipped one); each is also timed at the real size,
/// 1080p -> 4K, on <dir>/time.yuv (a 1920x1080 frame).
fn sr(dir: &Path, names: &str, weights: &str) -> anyhow::Result<i32> {
    for (k, w) in weights.split(',').enumerate() {
        let shipped = w == "embedded";
        let stem = Path::new(w).file_stem().unwrap_or_default().to_string_lossy();
        let label = if shipped { "cnn".to_string() } else { format!("cnn_{stem}") };
        let blob = if shipped { None } else { Some(read(Path::new(w))?) };
        let r = Hidden::small()?;
        r.lock().set_cnn_weights(blob);
        for name in names.split(',') {
            let f = read(&dir.join(format!("{name}.yuv")))?;
            r.lock().test_frame(&Frame::packed(&f, 960, 540))?;
            let mut runs = vec![(label.as_str(), 4, 1.0)];
            if k == 0 {
                runs.extend([("bicubic", 0, 1.0), ("fsr_light", 3, 1.5), ("fsr_mild", 3, 1.0)]);
            }
            for (lab, mode, sharp) in runs {
                r.ctl.sharpness.set(sharp);
                let mut c = r.lock();
                c.test_scale(mode, false, W, H)?;
                std::fs::write(dir.join(format!("{name}_{lab}.rgba")), c.test_read(false)?)?;
            }
        }
        let f = read(&dir.join("time.yuv"))?;
        let mut c = r.lock();
        c.test_frame(&Frame::packed(&f, W, H))?;
        if k == 0 {
            r.ctl.sharpness.set(1.5);
            let (p50, p90) = gpu_times(|| c.test_scale(3, false, 3840, 2160))?;
            println!("fsr 1080p -> 4K GPU ms p50 {p50:.3}  p90 {p90:.3}");
        }
        let (p50, p90) = gpu_times(|| c.test_scale(4, false, 3840, 2160))?;
        println!("{label} 1080p -> 4K GPU ms p50 {p50:.3}  p90 {p90:.3}");
        std::fs::write(dir.join(format!("time_{label}.rgba")), c.test_read(false)?)?;
    }
    Ok(0)
}

/// Card-like noise: measured on static pixels of the user's GTA clips, about half the samples off by 1, a few by 2..3
fn add_noise(src: &[u8], seed: i32) -> Vec<u8> {
    let mut rnd = Random::new(seed);
    src.iter()
        .map(|v| {
            let u = rnd.next_double();
            let steps = [(0.52, 0), (0.72, 1), (0.92, -1), (0.95, 2), (0.98, -2), (0.99, 3)];
            let d = steps.iter().find(|s| u < s.0).map_or(-3, |s| s.1);
            (*v as i32 + d).clamp(0, 255) as u8
        })
        .collect()
}

fn lum(px: &[u32]) -> Vec<f32> {
    let c = |p: u32, s: u32| ((p >> s) & 1023) as f32;
    px.iter().map(|p| (c(*p, 0) * 0.2126 + c(*p, 10) * 0.7152 + c(*p, 20) * 0.0722) * (255.0 / 1023.0)).collect()
}

/// Every pixel but a 16 px border
fn inner() -> impl Iterator<Item = usize> {
    (16..H as usize - 16).flat_map(|r| (16..W as usize - 16).map(move |c| r * W as usize + c))
}

/// RGB error in 8-bit code values
fn rms(x: &[u32], y: &[u32]) -> f64 {
    let (mut se, mut n) = (0.0, 0u64);
    for i in inner() {
        for s in [0, 10, 20] {
            let d = ((x[i] >> s) & 1023).abs_diff((y[i] >> s) & 1023) as f64 * (255.0 / 1023.0);
            se += d * d;
            n += 1;
        }
    }
    (se / n as f64).sqrt()
}

/// Laplacian variance of x over the pixels where the truth has texture, divided by the truth's (1 = same fine detail)
fn detail(x: &[f32], t: &[f32]) -> f64 {
    let lap = |v: &[f32], i: usize| 4.0 * v[i] - v[i - 1] - v[i + 1] - v[i - W as usize] - v[i + W as usize];
    let (mut sx, mut st) = (0f64, 0f64);
    for i in inner() {
        let lt = lap(t, i);
        if lt.abs() >= 4.0 {
            let lx = lap(x, i);
            sx += (lx * lx) as f64;
            st += (lt * lt) as f64;
        }
    }
    sx / st
}

fn psnr_luma(x: &[f32], y: &[f32]) -> f64 {
    let (mut se, mut n) = (0f64, 0u64);
    for i in inner() {
        let d = (x[i] - y[i]) as f64;
        se += d * d;
        n += 1;
    }
    db(se / n as f64)
}

fn dn(clip: &Path, out: &Path) -> anyhow::Result<i32> {
    std::fs::create_dir_all(out)?;
    let mut g = Gpu::new()?;
    let r = g.r.arc();
    let seq = load_seq(clip)?;
    anyhow::ensure!(seq.len() > 5, "the clip needs more than five frames");
    // tuning override: FID_DN=alpha,mean0,mean1,abs0,abs1,clamp
    if let Ok(v) = std::env::var("FID_DN") {
        let v: Vec<f32> = v.split(',').map(|x| x.parse()).collect::<Result<_, _>>()?;
        r.lock().tune_denoise(v.try_into().map_err(|_| anyhow::anyhow!("FID_DN needs six numbers"))?);
    }
    let test = |f: &[u8]| r.lock().test_frame(&Frame::packed(f, W, H));
    let cur = || r.lock().read_rgb10(Which::Cur);
    // a frame without the filter resets its history
    let start = |on: bool| -> anyhow::Result<()> {
        r.ctl.denoise.store(false, Release);
        test(&seq[0])?;
        r.ctl.denoise.store(on, Release);
        Ok(())
    };
    let onoff = |on: bool| if on { "denoise on " } else { "denoise off" };

    // A. static noise: frame 5 as the truth, shown again 24 times with fresh card-like noise
    start(false)?;
    test(&seq[5])?;
    let truth = cur()?;
    for on in [false, true] {
        start(on)?;
        let (mut sum, mut n) = (0.0, 0);
        for i in 0..24 {
            test(&add_noise(&seq[5], 100 + i))?;
            if i >= 8 {
                sum += rms(&cur()?, &truth);
                n += 1;
            }
        }
        println!("static frame + card noise, RGB error vs the clean frame: {} {:.3} code values", onoff(on), sum / n as f64);
    }
    r.ctl.denoise.store(true, Release);
    test(&seq[5])?;
    let (p50, p90) = gpu_times(|| r.lock().test_denoise())?;
    println!("denoise pass GPU time p50 {p50:.3} ms  p90 {p90:.3} ms");

    // B. the real clip in order, filter off and on; per-frame difference and detail of the filtered vs the unfiltered one
    start(false)?;
    let mut raw = Vec::new();
    let mut file = std::fs::File::create(out.join("raw_seq.rgb10"))?;
    for f in &seq {
        test(f)?;
        raw.push(cur()?);
        file.write_all(&bytes(raw.last().unwrap()))?;
    }
    r.ctl.denoise.store(true, Release);
    let (mut rs, mut ds) = (0.0, 0.0);
    let mut file = std::fs::File::create(out.join("dn_seq.rgb10"))?;
    for (i, f) in seq.iter().enumerate() {
        test(f)?;
        let px = cur()?;
        file.write_all(&bytes(&px))?;
        if i > 0 {
            rs += rms(&px, &raw[i]);
            ds += detail(&lum(&px), &lum(&raw[i]));
        }
    }
    let n = (seq.len() - 1) as f64;
    println!("real clip (moving): filtered vs unfiltered RGB difference {:.3} code values, detail ratio {:.4}", rs / n, ds / n);

    // C. frame generation on the even frames, in-between frame vs the odd real frame (unfiltered, as captured)
    for on in [false, true] {
        start(on)?;
        g.feed(&seq[0])?;
        let (mut ps, mut de, mut n) = (0.0, 0.0, 0);
        for j in 1..seq.len().div_ceil(2) {
            g.feed(&seq[2 * j])?;
            g.own(0.5, 0)?;
            let mid = r.lock().read_rgb10(Which::Mid(0))?;
            let (lm, lt) = (lum(&mid), lum(&raw[2 * j - 1]));
            ps += psnr_luma(&lm, &lt);
            de += detail(&lm, &lt);
            n += 1;
            if j == 8 {
                std::fs::write(out.join(format!("fg_mid15_{}.rgb10", if on { "dn" } else { "raw" })), bytes(&mid))?;
            }
        }
        println!("frame generation, {}: in-between vs real luma PSNR {:.3} dB, detail ratio {:.4} ({n} frames)", onoff(on), ps / n as f64, de / n as f64);
    }
    Ok(0)
}
