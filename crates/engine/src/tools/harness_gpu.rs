//! GPU parts of the frame generation harness (FgHarnessGpu.cs, FgHalo.cs, FgExtra.cs). Test data (1920x1080 YUY2 rawvideo,
//! BT.709 limited), made with ffmpeg from a 3840x2400 photo:
//!   pan120.yuv / fast120.yuv: 5 frames of a 120 fps pan (10,3 and 24,6 px per frame): A, 1/4, 1/2, 3/4, B
//!   pan90.yuv / fast90.yuv:   4 frames of a 90 fps pan at the same speeds: A, 1/3, 2/3, B
//!   pan60.yuv:                90 frames of a 60 fps pan (20,6 px per frame) for test mode and live pacing
//!   ffmpeg -loop 1 -framerate 120 -i img14.jpg -vf "scale=3840:-2,crop=1920:1080:x='300+10*n':y='200+3*n',
//!          scale=out_color_matrix=bt709:out_range=tv,format=yuyv422" -frames:v 5 -f rawvideo pan120.yuv

use super::*;
use crate::fg::framegen::FrameGen;
use crate::fg::{live, presenter};
use crate::render::Which;
use crate::util::{auto_reset_event, pct};
use crate::{display_clock, pacer};
use std::sync::Mutex;
use windows::Win32::Foundation::HANDLE;

/// Renderer and model on a hidden window
pub struct Gpu {
    pub fg: FrameGen,
    pub r: Hidden,
    event: HANDLE,
}

impl Gpu {
    pub fn new() -> anyhow::Result<Gpu> {
        let r = Hidden::small()?;
        Ok(Gpu { fg: FrameGen::new(r.adapter_index())?, r, event: auto_reset_event() })
    }
    pub fn feed(&mut self, f: &[u8]) -> anyhow::Result<()> {
        self.r.lock().new_frame(&Frame::packed(f, W, H), self.fg.next())
    }
    pub fn rgb(&self, w: Which) -> anyhow::Result<Vec<u8>> {
        self.r.lock().read_rgb(w)
    }
    /// The real frames as the renderer converts them
    fn truths<'a>(&mut self, l: impl IntoIterator<Item = &'a Vec<u8>>) -> anyhow::Result<Vec<Vec<u8>>> {
        l.into_iter().map(|f| self.feed(f).and_then(|_| self.rgb(Which::Cur))).collect()
    }
    /// Model run and warp for moment t of the pair, into in-between slot `slot`
    pub fn own(&mut self, t: f32, slot: usize) -> anyhow::Result<()> {
        self.fg.run(t)?;
        self.r.lock().interpolate(self.fg.link(), false, slot, None, 0.5)?;
        Ok(())
    }
    /// Warp of the last model run (made for 1/2) at moment t
    fn retimed(&mut self, t: f32) -> anyhow::Result<Vec<u8>> {
        self.r.lock().interpolate(self.fg.link(), false, 0, Some((0.5, t)), t)?;
        self.rgb(Which::Mid(0))
    }
    pub fn sync(&self) -> anyhow::Result<()> {
        let m = self.r.lock().mark()?;
        m.wait(self.event, 5000);
        Ok(())
    }
}

/// --fgquality <dir>: in-between frames at 1/3 2/3 and 1/4 1/2 3/4 vs a 90/120 fps pan, timing
pub fn quality(dir: &Path) -> anyhow::Result<i32> {
    let mut c = Checks::default();
    let mut g = Gpu::new()?;
    for name in ["pan90", "fast90", "pan120", "fast120"] {
        let seq = load_seq(&dir.join(format!("{name}.yuv")))?;
        let k = seq.len() - 1; // pair A = 0, B = k, truths in between
        let truths = g.truths(&seq[1..k])?;
        g.feed(&seq[0])?;
        g.feed(&seq[k])?;
        let (ra, rb) = (g.rgb(Which::Prev)?, g.rgb(Which::Cur)?);
        println!("{name} (A to B moves {} px):", if name.starts_with("fast") { "96,24" } else { "40,12" });
        for (i, truth) in truths.iter().enumerate() {
            let t = (i + 1) as f32 / k as f32;
            g.own(t, 0)?;
            let mid = g.rgb(Which::Mid(0))?;
            let blend: Vec<u8> = ra.iter().zip(&rb).map(|(a, b)| (*a as f32 * (1.0 - t) + *b as f32 * t).round_ties_even() as u8).collect();
            let (pr, pb, pp, pa) = (psnr(&mid, truth), psnr(&blend, truth), psnr(if t < 0.5 { &ra } else { &rb }, truth), psnr(&ra, truth));
            g.fg.run(0.5)?;
            let pq = psnr(&g.retimed(t)?, truth);
            println!("  t={t:.3}: RIFE {pr:.2} dB   one run retimed {pq:.2}   blend {pb:.2}   nearest real {pp:.2}   repeat (30 fps) {pa:.2}");
            c.check(pr > pb + 3.0 && pr > pp + 3.0, format!("RIFE beats blend and repeat at t={t:.3}"));
        }
    }

    // cost per source interval: upload of the new real frame + 1, 2 or 3 in-between frames (model + warp), GPU finished
    println!("cost per real frame pair (upload + in-between frames, GPU synced), 60 pairs each:");
    let a = load_seq(&dir.join("pan120.yuv"))?;
    for n in 1..=3 {
        let (mut tot, mut per, mut first) = (vec![], vec![], vec![]);
        for i in 0..70 {
            let s0 = pacer::now();
            g.feed(&a[if i % 2 == 0 { 0 } else { 4 }])?;
            for j in 1..=n {
                let s1 = pacer::now();
                g.own(j as f32 / (n + 1) as f32, j - 1)?;
                g.sync()?;
                if i >= 10 {
                    per.push(pacer::now() - s1);
                    if j == 1 {
                        first.push(pacer::now() - s0);
                    }
                }
            }
            let took = pacer::now() - s0;
            if i >= 10 {
                tot.push(took);
            }
            sleep_ms((33 - took as i64).max(1) as u64);
        }
        println!(
            "  {n} per pair ({} fps): pair total p50 {:.1} p90 {:.1} ms   per in-between frame p50 {:.1} p90 {:.1}   first ready after arrival p50 {:.1} p90 {:.1}",
            (n + 1) * 30, pct(&tot, 0.5), pct(&tot, 0.9), pct(&per, 0.5), pct(&per, 0.9), pct(&first, 0.5), pct(&first, 0.9)
        );
    }
    Ok(c.result("fgquality"))
}

/// --fghalo <dir>: obj120.yuv / obj60.yuv: a textured background panning 16,6 px from A to B with a 640x320 textured "car"
/// moving 120 px right over it. Scores the in-between frames against the true ones over the whole frame and over the band
/// around the car's edges, where low-resolution flow drags the car's motion onto the background (the halo the user saw
/// around cars and people).
pub fn halo(dir: &Path) -> anyhow::Result<i32> {
    let mut g = Gpu::new()?;
    for name in ["obj60", "obj120"] {
        let seq = load_seq(&dir.join(format!("{name}.yuv")))?;
        let k = seq.len() - 1;
        let truths = g.truths(&seq[1..k])?;
        g.feed(&seq[0])?;
        g.feed(&seq[k])?;
        println!("{name}:");
        for (i, truth) in truths.iter().enumerate() {
            let t = (i + 1) as f32 / k as f32;
            let cx = (500.0 + 120.0 * t).round_ties_even() as i32;
            let score = |mid: &[u8]| format!("all {:.2} edge {:.2}", psnr(mid, truth), psnr_band(mid, truth, cx));
            g.own(t, 0)?;
            let own = score(&g.rgb(Which::Mid(0))?);
            g.fg.run(0.5)?;
            println!("  t={t:.2}: own run {own}   |   retimed {}", score(&g.retimed(t)?));
        }
    }
    Ok(0)
}

/// PSNR over 48 px around the edge of the car (640x320 at cx, 500), inside and outside
fn psnr_band(x: &[u8], y: &[u8], cx: i32) -> f64 {
    let (mut se, mut n) = (0.0, 0u64);
    for row in 452..868 {
        for col in (cx - 48).max(16)..(cx + 688).min(W - 16) {
            if (cx + 48..cx + 592).contains(&col) && (548..772).contains(&row) {
                continue; // inner part of the car: not the edge band
            }
            let i = ((row * W + col) * 4) as usize;
            for c in 0..3 {
                let d = x[i + c] as f64 - y[i + c] as f64;
                se += d * d;
            }
            n += 3;
        }
    }
    db(se / n.max(1) as f64)
}

/// --fgextra <clip.yuv> [dump dir]: low lag check on a real game clip (F9 saves one: real 30 fps frames). For each three
/// frames A B C it predicts C from A and B (t = 2, the farthest low lag goes) and scores it against the real C, next to
/// simply repeating B (what the screen shows without prediction) and to interpolation (B made from A and C, the normal
/// mode). dump: also writes each interpolated middle frame as rife_<n>.rgba (n = index of the real frame it stands for).
pub fn extra(clip: &Path, dump: Option<&Path>) -> anyhow::Result<i32> {
    let mut g = Gpu::new()?;
    let seq = load_seq(clip)?;
    anyhow::ensure!(seq.len() >= 3, "the clip needs at least three frames");
    let rgb = g.truths(&seq)?;
    let (mut sums, mut n) = ([0.0; 4], 0);
    for i in 0..seq.len() - 2 {
        let rep = psnr(&rgb[i + 1], &rgb[i + 2]);
        if rep > 50.0 {
            continue; // a repeated frame in the clip: nothing moves
        }
        g.feed(&seq[i])?;
        g.feed(&seq[i + 1])?;
        g.fg.run(0.5)?;
        let ex = psnr(&g.retimed(2.0)?, &rgb[i + 2]);
        let half = psnr(&g.retimed(1.5)?, &rgb[i + 1]); // sanity: 1.5 sits between B and C
        g.feed(&seq[i])?;
        g.feed(&seq[i + 2])?;
        g.own(0.5, 0)?;
        let mid = g.rgb(Which::Mid(0))?;
        let ip = psnr(&mid, &rgb[i + 1]);
        if let Some(d) = dump {
            std::fs::create_dir_all(d)?;
            std::fs::write(d.join(format!("rife_{:02}.rgba", i + 1)), &mid)?;
        }
        println!("  {i:2}: predicted C {ex:.2} dB   repeat B {rep:.2} dB   (interpolated B {ip:.2} dB, t=1.5 vs B {half:.2})");
        for (s, v) in sums.iter_mut().zip([ex, rep, ip, half]) {
            *s += v;
        }
        n += 1;
    }
    if n > 0 {
        let a = sums.map(|s| s / n as f64);
        println!("avg over {n}: predicted {:.2} dB, repeat {:.2} dB, interpolated {:.2} dB", a[0], a[1], a[2]);
    }
    // masks: inside a mask the in-between frame must be the nearest real frame (A before 1/2, B after), outside untouched
    let mut c = Checks::default();
    g.feed(&seq[0])?;
    g.feed(&seq[2])?;
    g.fg.run(0.5)?;
    let plain = g.retimed(0.25)?;
    *crate::util::lock(&g.r.ctl.masks) = vec![0.1, 0.1, 0.5, 0.5];
    let early = g.retimed(0.25)?;
    let late = g.retimed(0.75)?;
    let (ra, rb) = (g.rgb(Which::Prev)?, g.rgb(Which::Cur)?);
    let same = |x: &[u8], y: &[u8], x0: usize, y0: usize, x1: usize, y1: usize| {
        (y0..y1).all(|r| {
            let span = (r * W as usize + x0) * 4..(r * W as usize + x1) * 4;
            x[span.clone()].chunks_exact(4).zip(y[span].chunks_exact(4)).all(|(a, b)| a[..3] == b[..3])
        })
    };
    c.check(same(&early, &ra, 300, 200, 900, 500), "mask: inside = real A at t=0.25");
    c.check(same(&late, &rb, 300, 200, 900, 500), "mask: inside = real B at t=0.75");
    c.check(same(&early, &plain, 1100, 600, 1800, 1000), "mask: outside unchanged");
    Ok(c.result("fgextra"))
}

/// --fgtestmode <dir>: the real live path (model, renderer, present thread) fed from files at a 60 Hz capture cadence: test
/// mode score + live pacing
pub fn test_mode(dir: &Path) -> anyhow::Result<i32> {
    let mut c = Checks::default();
    let r = Hidden::small()?;
    let fg = FrameGen::new(r.adapter_index())?;
    let seq = load_seq(&dir.join("pan60.yuv"))?;
    let order: Vec<usize> = (0..seq.len()).chain((1..seq.len() - 1).rev()).collect(); // ping-pong, no jump
    let log = dir.join("fg-test.log");
    let _ = std::fs::remove_file(&log);
    let times = Arc::new(Mutex::new((Vec::new(), Vec::new())));
    let mut sch = live::start(r.arc(), fg, Some(log.clone()), Some(times.clone()));
    sch.log_every_ms = 3000.0;

    // one run: `ticks` capture ticks; game60 = every tick a new frame, else every frame shown for two ticks (30 fps game)
    let run = |sch: &mut live::FgLive, ticks: usize, game60: bool, rate: i32, test: bool, auto: bool| -> anyhow::Result<(i32, i32, presenter::Stats)> {
        (sch.rate, sch.test_mode, sch.auto) = (rate, test, auto);
        sch.reset();
        sch.presenter().take_stats();
        sch.take_stats();
        live::take_times(&times);
        let (t0, tick) = (pacer::now() + 30.0, 1000.0 / 60.0);
        let (mut made, mut late, mut idx) = (0, 0, 0);
        for i in 0..ticks {
            let cap = t0 + i as f64 * tick;
            pacer::wait_until(cap + 1.5);
            let changed = game60 || i % 2 == 0;
            idx += (changed && i > 0) as usize;
            sch.host.sample = Some(Frame::packed(&seq[order[idx % order.len()]], W, H));
            sch.on_sample(cap, changed);
            if let Some(e) = sch.host.error.take() {
                return Err(e);
            }
            if i % 60 == 59 {
                let s = sch.take_stats();
                made += s.generated;
                late += s.late;
            }
        }
        pacer::wait_until(pacer::now() + 60.0);
        let ps = sch.presenter().take_stats();
        let (w, p) = live::take_times(&times);
        println!("    present: lock wait p50 {:.3} p99 {:.3} ms, Present call p50 {:.3} p99 {:.3} ms", w.0, w.1, p.0, p.1);
        Ok((made, late, ps))
    };

    run(&mut sch, 180, false, 60, false, false)?; // warm-up: DirectML first runs and GPU clocks (not counted)
    println!("test mode (60 fps pan shown as 30 + generated, scored on the GPU):");
    let (made, late, ps) = run(&mut sch, 420, true, 60, true, false)?;
    let (rife, repeat, n) = sch.score_totals();
    println!("  60 out: scored {n}, RIFE {rife:.2} dB vs repeat {repeat:.2} dB, generated {made}, late {late}, jitter p50 {:.3} p99 {:.3} ms", ps.jitter.0, ps.jitter.1);
    c.check(n > 150, "scores arrive (one per generated frame)");
    c.check(rife > repeat + 5.0, "RIFE scores well above the repeat a 30 fps game shows");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    println!("  log: {}", text.lines().last().unwrap_or("(none)"));
    let lines = text.lines().count();
    c.check(lines >= 2, format!("summary appended to the log every interval ({lines} lines in 7 s at 3 s)"));

    println!("live pacing on this GPU (30 fps pan, real model, present thread):");
    for (rate, auto) in [(60, false), (90, false), (120, false), (120, true)] {
        let (made, late, ps) = run(&mut sch, if auto { 600 } else { 360 }, false, rate, false, auto)?;
        println!(
            "  {}: active {}, generated {made}, late {late}, presented {}, jitter p50 {:.3} p99 {:.3} max {:.2} ms, delay {:.1} ms (lag {:.1}), fallbacks {} {}{}",
            if auto { "Auto".into() } else { format!("{rate} out") }, sch.active_rate(), ps.presented, ps.jitter.0, ps.jitter.1, ps.jitter.2,
            sch.delay(), sch.lag(), sch.fallbacks, sch.fallback_note, if auto { format!(", \"{}\"", sch.auto_note) } else { String::new() }
        );
    }
    // display lock: slots on the monitor's refreshes
    display_clock::start(r.arc().output());
    pacer::wait_until(pacer::now() + 600.0);
    let refresh = display_clock::refresh();
    println!("display clock: ok {}, refresh {refresh:.3} ms ({:.1} Hz)", display_clock::ok(), 1000.0 / refresh);
    c.check(display_clock::ok(), "the display clock reads the refresh");
    sch.display_lock = true;
    let (made, late, ps) = run(&mut sch, 360, false, 60, false, false)?;
    let k = sch.period() / display_clock::refresh();
    let last = sch.presenter().last_at();
    let off = display_clock::nearest(last + 2.0) - 2.0 - last;
    println!(
        "  60 locked: output {:.1} fps ({k:.3} refreshes per frame), generated {made}, late {late}, presented {}, jitter p50 {:.3} p99 {:.3} max {:.2} ms, last present {off:.2} ms from its refresh slot, delay {:.1} ms",
        sch.out_fps(), ps.presented, ps.jitter.0, ps.jitter.1, ps.jitter.2, sch.delay()
    );
    c.check((k - k.round()).abs() < 1e-6, "locked period is a whole number of refreshes");
    c.check(off.abs() < 1.0, "presents sit on the refresh grid");
    Ok(c.result("fgtestmode"))
}
