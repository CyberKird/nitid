//! --gpucheck [--nobox] [--gpu <name>] (FgHarnessCheck.cs): what a new PC needs to know before the first game. Opens no
//! capture device and no visible window. Finds the graphics card (any maker), starts Direct3D 11 + DirectML + the RIFE
//! model on it, makes an in-between frame of a synthetic pan and compares it with the true middle frame (so the whole GPU
//! data path is checked, not only that nothing crashed), then times 1, 2 and 3 in-between frames per 30 fps source frame
//! (what 60, 90 and 120 fps output need).
//! The app has no console, so the report goes to gpucheck.txt in the data folder and a message box (unless --nobox).

use super::harness_gpu::Gpu;
use super::*;
use crate::pacer;
use crate::render::Which;
use crate::settings::data_dir;
use crate::util::{local_time, pct};
use windows::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};

/// 1920x1080 YUY2 test picture shifted `shift` px to the right: smooth waves + a 40 px checker + 8 px speckle, with colour
fn synth(shift: i32) -> Vec<u8> {
    let mut f = Vec::with_capacity(FRAME);
    for y in 0..H {
        for x in (0..W).step_by(2) {
            let sx = x + shift;
            let u = 128.0 + 30.0 * (sx as f64 * 0.007).sin();
            let v = 128.0 + 30.0 * (y as f64 * 0.009 + sx as f64 * 0.004).cos();
            f.extend([luma(sx, y), u as u8, luma(sx + 1, y), v as u8]);
        }
    }
    f
}

fn luma(x: i32, y: i32) -> u8 {
    let cell = (x >> 3).wrapping_mul(73856093) ^ (y >> 3).wrapping_mul(19349663);
    let (fx, fy) = (x as f64, y as f64);
    let waves = 110.0 + 50.0 * (fx * 0.031).sin() * (fy * 0.023).cos() + 30.0 * ((fx + fy) * 0.011).sin();
    let checker = if (x / 40 + y / 40) & 1 == 0 { 25.0 } else { -25.0 };
    (waves + checker + (cell & 31) as f64 - 16.0).clamp(20.0, 235.0) as u8
}

struct Report {
    text: String,
    bad: i32,
}
impl Report {
    fn say(&mut self, s: impl AsRef<str>) {
        println!("{}", s.as_ref());
        self.text += s.as_ref();
        self.text += "\r\n";
    }
    fn test(&mut self, ok: bool, what: &str) {
        self.say(format!("  [{}] {what}", if ok { "ok" } else { "FAIL" }));
        self.bad += !ok as i32;
    }
}

fn check(rep: &mut Report) -> anyhow::Result<i32> {
    let t = local_time();
    rep.say(format!("Nitid GPU check, {:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute));
    rep.say("graphics adapters:");
    for g in gpu_info::list()? {
        let (soft, skip) = (if g.software { " | software" } else { "" }, if g.usable() { "" } else { " | skipped" });
        rep.say(format!("  [{}] {} | {} | {} MB{soft}{skip}", g.index, g.name, g.vendor_name(), g.vram_bytes / 1048576));
    }
    let t0 = pacer::now();
    drop(Hidden::small()?);
    let cur = gpu_info::current().context("no adapter")?;
    rep.say(format!("using: {} ({}); Direct3D 11 ready in {:.0} ms", cur.label(), cur.vendor_name(), pacer::now() - t0));
    let t0 = pacer::now();
    let mut g = Gpu::new()?;
    rep.say(format!("DirectML and the RIFE model ready in {:.0} ms (adapter {})", pacer::now() - t0, g.r.adapter_index()));

    // data path: truth first (it goes through the same upload), then the pair
    let (pa, pb, pm) = (synth(0), synth(24), synth(12));
    g.feed(&pm)?;
    let truth = g.rgb(Which::Cur)?;
    g.feed(&pa)?;
    g.feed(&pb)?;
    let (ra, rb) = (g.rgb(Which::Prev)?, g.rgb(Which::Cur)?);
    g.own(0.5, 0)?;
    let mid = g.rgb(Which::Mid(0))?;
    let blend: Vec<u8> = ra.iter().zip(&rb).map(|(a, b)| (*a as u16 + *b as u16).div_ceil(2) as u8).collect();
    let (pr, pbl, prep) = (psnr(&mid, &truth), psnr(&blend, &truth), psnr(&ra, &truth));
    rep.say(format!("a 24 px pan, middle frame against the true one: RIFE {pr:.1} dB, plain blend {pbl:.1} dB, repeated frame {prep:.1} dB"));
    rep.test(mid.chunks_exact(4).any(|p| p[..3] != [0; 3]), "the in-between frame is not black");
    rep.test(pr > pbl + 1.0 && pr > prep + 1.0, "RIFE is closer to the true frame than a blend or a repeat (upload, model, copy back and warp all work)");

    rep.say("cost per 30 fps source frame (upload + in-between frames, GPU finished; close games, video and renders first, anything else on the GPU slows these numbers):");
    let mut p90 = [0.0; 4];
    for n in 1..=3 {
        let mut tot = Vec::new();
        for i in 0..70 {
            let s0 = pacer::now();
            g.feed(if i % 2 == 0 { &pa } else { &pb })?;
            for j in 1..=n {
                g.own(j as f32 / (n + 1) as f32, j - 1)?;
                g.sync()?;
            }
            let took = pacer::now() - s0;
            if i >= 10 {
                tot.push(took);
            }
            sleep_ms((33 - took as i64).max(1) as u64);
        }
        p90[n] = pct(&tot, 0.9);
        rep.say(format!("  {n} in-between per frame ({} fps out): p50 {:.1} ms, p90 {:.1} ms (a 30 fps frame lasts 33 ms)", (n + 1) * 30, pct(&tot, 0.5), p90[n]));
    }
    // everything for one source frame has to be done before the next one arrives (33 ms); this runs each step one after the
    // other with the GPU waited on, which is slower than the live pipeline, so passing here is a safe bet
    let max = [(3, 120), (2, 90), (1, 60)].into_iter().find(|(n, _)| p90[*n] < 33.0).map_or(0, |(_, fps)| fps);
    rep.test(max >= 60, "fast enough for at least 60 fps output");
    Ok(max)
}

pub fn run(quiet: bool) -> i32 {
    let mut rep = Report { text: String::new(), bad: 0 };
    let max = check(&mut rep).unwrap_or_else(|e| {
        rep.say(format!("FAILED: {e:#}"));
        rep.bad += 1;
        0
    });
    let label = gpu_info::current().map_or("?".into(), |g| g.label());
    let verdict = if rep.bad == 0 {
        format!("PASS: {label} runs frame generation, up to {max} fps output.")
    } else {
        format!("FAIL on {label}: send gpucheck.txt (details below). Update the graphics driver and run this again.")
    };
    rep.say(&verdict);
    let path = data_dir().join("gpucheck.txt");
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(&path, &rep.text);
    if !quiet {
        let text = wide(&format!("{verdict}\n\nReport: {}", path.display()));
        unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Nitid GPU check"), MB_OK) };
    }
    (rep.bad != 0) as i32
}
