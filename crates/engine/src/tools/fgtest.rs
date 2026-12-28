//! --fgtest <dir> <name> [nohud] (FgTest.cs): reads <name>_0.yuv, <name>_1.yuv, <name>_2.yuv (1920x1080 YUY2: A, the true
//! middle, B), runs the frame generation path and prints PSNR of the in-between frame against the true middle, next to a
//! 50/50 blend and a repeat (what a 30 fps game shows), plus the time per in-between frame. Writes <name>_mid.rgba for a
//! look.

use super::*;
use crate::fg::framegen::FrameGen;
use crate::pacer;
use crate::render::Which;
use crate::repeat_check::RepeatCheck;
use crate::util::{Random, auto_reset_event};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentThread, GetProcessTimes, GetThreadTimes};

/// Kernel + user time in ms
fn cpu(f: impl Fn(*mut FILETIME, *mut FILETIME, *mut FILETIME, *mut FILETIME) -> windows::core::Result<()>) -> f64 {
    let mut t = [FILETIME::default(); 4];
    let [a, b, k, u] = &mut t;
    let _ = f(a, b, k, u);
    [t[2], t[3]].iter().map(|t| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 10_000.0).sum()
}
fn process_cpu() -> f64 {
    cpu(|a, b, k, u| unsafe { GetProcessTimes(GetCurrentProcess(), a, b, k, u) })
}
fn thread_cpu() -> f64 {
    cpu(|a, b, k, u| unsafe { GetThreadTimes(GetCurrentThread(), a, b, k, u) })
}

fn p50_p90(l: &mut [f64]) -> String {
    l.sort_by(f64::total_cmp);
    format!("{:.2}/{:.2}", l[l.len() / 2], l[l.len() * 9 / 10])
}

pub fn run(dir: &Path, name: &str, steady: bool) -> anyhow::Result<i32> {
    let r = Hidden::small()?;
    let mut fg = FrameGen::new(r.adapter_index())?;
    let load = |k: i32| read(&dir.join(format!("{name}_{k}.yuv")));
    let (a, t, b) = (load(0)?, load(1)?, load(2)?);
    let event = auto_reset_event();
    let feed = |fg: &mut FrameGen, f: &[u8]| r.lock().new_frame(&Frame::packed(f, W, H), fg.next());
    let warp = |fg: &mut FrameGen| r.lock().interpolate(fg.link(), steady, 0, None, 0.5);
    let sync = || -> anyhow::Result<()> {
        // a blocking wait, so the CPU time counts the app's work, not a spin
        let m = r.lock().mark()?;
        m.wait(event, 5000);
        Ok(())
    };

    feed(&mut fg, &t)?;
    let truth = r.lock().read_rgb(Which::Cur)?;
    feed(&mut fg, &a)?;
    feed(&mut fg, &b)?;
    let ra = r.lock().read_rgb(Which::Prev)?;
    let rb = r.lock().read_rgb(Which::Cur)?;
    fg.run(0.5)?;
    warp(&mut fg)?;
    let mid = r.lock().read_rgb(Which::Mid(0))?;
    let blend: Vec<u8> = ra.iter().zip(&rb).map(|(a, b)| (*a as u16 + *b as u16).div_ceil(2) as u8).collect();
    std::fs::write(dir.join(format!("{name}_mid.rgba")), &mid)?;

    // timing: the live path per in-between frame. frame in = new_frame + is_cut (what the live path does before the model),
    // model = run, warp = interpolate + GPU done. cpu = process CPU time per in-between frame (all threads).
    const N: usize = 240;
    let mut times: [Vec<f64>; 4] = Default::default();
    let mut cpu0 = 0.0;
    for i in 0..N + 6 {
        if i == 6 {
            cpu0 = process_cpu();
        }
        let s = pacer::now();
        feed(&mut fg, if i % 2 == 0 { &a } else { &b })?;
        let diff = r.lock().read_diff()?;
        fg.is_cut(diff);
        let s1 = pacer::now();
        fg.run(0.5)?;
        let s2 = pacer::now();
        warp(&mut fg)?;
        sync()?;
        let end = pacer::now();
        if i >= 6 {
            for (t, v) in times.iter_mut().zip([end - s, s1 - s, s2 - s1, end - s2]) {
                t.push(v);
            }
            sleep_ms(16);
        }
    }
    let cpu = (process_cpu() - cpu0) / N as f64;
    let [total, frame_in, model, w] = times.each_mut().map(|t| p50_p90(t));
    let msg = format!(
        "{name}: RIFE {:.2} dB   blend {:.2} dB   repeat {:.2} dB   ms p50/p90: total {total}  frame in {frame_in}  model {model}  warp {w}   cpu {cpu:.2} ms/frame",
        psnr(&mid, &truth), psnr(&blend, &truth), psnr(&ra, &truth)
    );
    println!("{msg}");
    drop(fg);
    let rest = format!("{}\r\n{}", capture_cost(&r, &a, &b)?, wait_cost());
    println!("{rest}");
    crate::util::append(&dir.join("results.txt"), &format!("{msg}\r\n{rest}\r\n"));
    Ok(0)
}

/// The per-frame CPU work outside frame generation: repeat detection on a noisy repeat, a new frame and a frame that changes
/// only in its last rows (checked against the plain rule), and the direct path (upload + draw + present, frame generation
/// off). Microseconds per call, p50.
fn capture_cost(r: &Hidden, a: &[u8], b: &[u8]) -> anyhow::Result<String> {
    let mut rnd = Random::new(7);
    let mut noisy = a.to_vec();
    for v in &mut noisy {
        if rnd.next(0, 3) == 0 {
            *v = (*v as i32 + rnd.next(-2, 3)).clamp(0, 255) as u8;
        }
    }
    let mut late = a.to_vec();
    let tail = late.len() * 95 / 100;
    late[tail..].iter_mut().for_each(|v| *v = 255 - *v);
    let mut rc = RepeatCheck::default();
    let mut case = |second: &[u8]| -> anyhow::Result<f64> {
        let plain = a.iter().zip(second).step_by(5).any(|(a, b)| a.abs_diff(*b) > 6);
        let mut t = Vec::new();
        for _ in 0..200 {
            rc.is_new(a);
            rc.is_new(a);
            let s = pacer::now();
            let new = rc.is_new(second);
            t.push((pacer::now() - s) * 1000.0);
            anyhow::ensure!(new == plain, "RepeatCheck disagrees with the plain rule");
        }
        t.sort_by(f64::total_cmp);
        Ok(t[100])
    };
    let (rep, new, lt) = (case(&noisy)?, case(b)?, case(&late)?);
    let mut td = Vec::new();
    let cpu0 = process_cpu();
    for k in 0..120 {
        let s = pacer::now();
        r.lock().draw(&Frame::packed(if k % 2 == 0 { a } else { b }, W, H))?;
        td.push((pacer::now() - s) * 1000.0);
        sleep_ms(16);
    }
    let cpu = (process_cpu() - cpu0) / 120.0;
    td.sort_by(f64::total_cmp);
    Ok(format!("capture us p50: repeat {rep:.0}  new {new:.0}  late change {lt:.0}   direct path: draw {:.0} us  cpu {cpu:.2} ms/frame", td[60]))
}

/// The wait before a present for the waits it sees (about 1.5 ms before a generated frame, about 8 ms before the real one):
/// lateness p50/p95/max in us and CPU time of this thread per wait
fn wait_cost() -> String {
    crate::util::boost_thread(); // as the capture thread
    let mut out = "wait:".to_string();
    for ms in [1.5, 8.0] {
        let mut late = Vec::new();
        let c0 = thread_cpu();
        for _ in 0..100 {
            let until = pacer::now() + ms;
            pacer::wait_until(until);
            late.push((pacer::now() - until) * 1000.0);
            sleep_ms(3);
        }
        let cpu = (thread_cpu() - c0) / 100.0;
        late.sort_by(f64::total_cmp);
        out += &format!("  {ms:.1} ms: [late {:.0}/{:.0}/{:.0} us cpu {cpu:.2} ms]", late[50], late[95], late[99]);
    }
    out
}
