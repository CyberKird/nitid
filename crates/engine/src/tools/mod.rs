//! Command line tools and self-tests (Program.cs, Main): no capture device is opened and no window is shown.
//!   --displayinfo                             adapters, outputs and refresh rates
//!   --gpucheck [--nobox] [--gpu <name>]       can this PC run frame generation, and how fast (gpucheck.rs)
//!   --scaletest <dir> <name>[,<name>...]      every scaler to 4K, GPU times and PNGs (scaletest.rs)
//!   --looktest <dir> <names> [x,y,w,h;...]    every look, faithfulness and PNGs (looktest.rs)
//!   --comparetest [dir]                       the picture while the compare key is held, against plain bicubic (comparetest.rs)
//!   --fidtest chroma|dn|sr ...                picture fidelity (fidtest.rs)
//!   --fgtest <dir> <name> [nohud]             one in-between frame against the true one, timing (fgtest.rs)
//!   --fgsched | --fgquality <dir> | --fghalo <dir> | --fgextra <clip.yuv> [dir] | --fgtestmode <dir>   (harness*.rs)
//!   --enginetest <clip.yuv>                  the whole engine on a hidden window, fed from a file (enginetest.rs)
//!   --idletest                                the idle presenter's repaint on a hidden window
//!   --audiotest <dir>                         the audio delay line with a virtual clock (audiotest.rs)
//!   --audiooutput                             a second of silence through the audio output (no capture endpoint), then
//!                                             the output lost and changed
//!   --latsynth <dir>                          the latency log with a synthetic session (lat_log.rs)
//!   --overlaytest <out.png> <scale> <center|corner> <text>    the overlay card alone
//!   --cardsheet <out.png> <scale>             every card about a missing picture, on one page (cardsheet.rs)
//! Output goes to the console; the app itself has none, so redirect it.

mod audiotest;
mod cardsheet;
mod comparetest;
mod enginetest;
mod fgtest;
mod fidtest;
mod gpucheck;
mod harness;
mod harness_gpu;
mod looktest;
mod scaletest;

use crate::render::{Frame, Renderer};
use crate::util::{from_wide, sleep_ms, wide};
use crate::{audio, display_mode, engine, gdi, gpu_info, lat_log};
use anyhow::Context;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::Release;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
use windows::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass, NORMAL_PRIORITY_CLASS};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP};
use windows::core::{Interface, PCWSTR, w};

const W: i32 = 1920;
const H: i32 = 1080;
/// Bytes of a YUY2 1080p frame
const FRAME: usize = (W * H * 2) as usize;

pub fn run(args: &[String]) -> Option<i32> {
    if let Some(i) = args.iter().position(|a| a == "--gpu")
        && let Some(name) = args.get(i + 1)
    {
        gpu_info::set_wanted(name);
    }
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let tool: Box<dyn Fn() -> anyhow::Result<i32>> = match a[..] {
        ["--fgtest", dir, name, ref rest @ ..] => {
            let steady = rest.first() != Some(&"nohud");
            Box::new(move || fgtest::run(Path::new(dir), name, steady))
        }
        ["--fidtest", ref rest @ ..] => {
            let rest = rest.to_vec();
            Box::new(move || fidtest::run(&rest))
        }
        ["--scaletest", dir, names, ..] => Box::new(move || scaletest::run(Path::new(dir), names)),
        ["--looktest", dir, names, ref rest @ ..] => {
            let crops = rest.first().copied().unwrap_or("");
            Box::new(move || looktest::run(Path::new(dir), names, crops))
        }
        ["--comparetest", ref rest @ ..] => {
            let dir = rest.first().copied();
            Box::new(move || comparetest::run(dir.map(Path::new)))
        }
        ["--enginetest", clip, ..] => Box::new(move || enginetest::run(Path::new(clip))),
        ["--idletest", ..] => Box::new(idle_test),
        ["--displayinfo", ..] => Box::new(display_info),
        ["--audiotest", dir, ..] => Box::new(move || audiotest::run(Path::new(dir))),
        ["--audiooutput", ..] => Box::new(|| {
            println!("audiooutput: {}", audio::output_test()?);
            println!("audiooutput: {}", audio::reopen_test()?);
            Ok(0)
        }),
        ["--latsynth", dir, ..] => Box::new(move || Ok(lat_log::self_test(Path::new(dir)))),
        ["--overlaytest", out, scale, place, text, ..] => Box::new(move || {
            let i = gdi::overlay_card(&text.replace("\\n", "\n"), scale.parse()?, place == "center", &[]);
            Ok(!gdi::save_png(i.w, i.h, &i.px, Path::new(out)) as i32)
        }),
        ["--cardsheet", out, scale, ..] => Box::new(move || cardsheet::run(Path::new(out), scale.parse()?)),
        ["--gpucheck", ..] => {
            let quiet = a.contains(&"--nobox");
            Box::new(move || Ok(gpucheck::run(quiet)))
        }
        ["--fgsched", ref rest @ ..] => {
            let only = rest.first().copied();
            Box::new(move || Ok(harness::sched(only)))
        }
        ["--fgquality", dir, ..] => Box::new(move || harness_gpu::quality(Path::new(dir))),
        ["--fghalo", dir, ..] => Box::new(move || harness_gpu::halo(Path::new(dir))),
        ["--fgextra", clip, ref rest @ ..] => {
            let dump = rest.first().copied();
            Box::new(move || harness_gpu::extra(Path::new(clip), dump.map(Path::new)))
        }
        ["--fgtestmode", dir, ..] => Box::new(move || harness_gpu::test_mode(Path::new(dir))),
        [first, ..] if first.starts_with("--fg") => Box::new(|| {
            println!("usage: --fgsched | --fgquality <dir> | --fgtestmode <dir>");
            Ok(2)
        }),
        _ => return None,
    };
    // the timings should be those of the app, unless the caller started this at a low priority on purpose
    if unsafe { GetPriorityClass(GetCurrentProcess()) } == NORMAL_PRIORITY_CLASS.0 {
        engine::process_setup();
    }
    engine::dpi_aware();
    Some(tool().unwrap_or_else(|e| {
        println!("FAILED: {e:#}");
        2
    }))
}

/// A renderer on a small window that is never shown
struct Hidden {
    r: Option<Arc<Renderer>>,
    hwnd: HWND,
}

impl Hidden {
    fn new(w: i32, h: i32) -> anyhow::Result<Hidden> {
        let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("Static"), PCWSTR(wide("").as_ptr()), WS_POPUP, 0, 0, w, h, None, None, None, None)? };
        Ok(Hidden { r: Some(Arc::new(Renderer::new(hwnd, w, h, false)?)), hwnd })
    }
    fn small() -> anyhow::Result<Hidden> {
        Self::new(320, 180)
    }
    fn arc(&self) -> Arc<Renderer> {
        self.r.clone().unwrap()
    }
}
impl std::ops::Deref for Hidden {
    type Target = Renderer;
    fn deref(&self) -> &Renderer {
        self.r.as_ref().unwrap()
    }
}
impl Drop for Hidden {
    fn drop(&mut self) {
        self.r = None;
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn read(path: &Path) -> anyhow::Result<Vec<u8>> {
    std::fs::read(path).with_context(|| path.display().to_string())
}

/// The frames of a raw YUY2 1920x1080 file
fn load_seq(path: &Path) -> anyhow::Result<Vec<Vec<u8>>> {
    Ok(read(path)?.chunks_exact(FRAME).map(<[u8]>::to_vec).collect())
}

/// PSNR over RGB of two 1080p RGBA pictures. A 16 px border is ignored: clamped edges of a pan are not motion.
fn psnr(x: &[u8], y: &[u8]) -> f64 {
    let (mut se, mut n) = (0.0, 0u64);
    for row in 16..(H - 16) as usize {
        let span = (row * W as usize + 16) * 4..(row * W as usize + W as usize - 16) * 4;
        for (a, b) in x[span.clone()].chunks_exact(4).zip(y[span].chunks_exact(4)) {
            for c in 0..3 {
                let d = a[c] as f64 - b[c] as f64;
                se += d * d;
            }
            n += 3;
        }
    }
    db(se / n as f64)
}

fn db(mse: f64) -> f64 {
    10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10()
}

/// (p50, p90) of the GPU times of 200 runs after 20 to warm up
fn gpu_times(mut f: impl FnMut() -> anyhow::Result<f64>) -> anyhow::Result<(f64, f64)> {
    let mut t = Vec::new();
    for i in 0..220 {
        let ms = f()?;
        if i >= 20 && !ms.is_nan() {
            t.push(ms);
        }
    }
    t.sort_by(f64::total_cmp);
    anyhow::ensure!(!t.is_empty(), "no GPU times");
    Ok((t[t.len() / 2], t[t.len() * 9 / 10]))
}

/// Counts and prints the checks of a self-test
#[derive(Default)]
struct Checks {
    fails: i32,
}
impl Checks {
    fn check(&mut self, ok: bool, what: impl AsRef<str>) {
        println!("  [{}] {}", if ok { "ok" } else { "FAIL" }, what.as_ref());
        self.fails += !ok as i32;
    }
    fn result(&self, name: &str) -> i32 {
        if self.fails == 0 {
            println!("{name}: all checks passed");
            return 0;
        }
        println!("{name}: {} check(s) FAILED", self.fails);
        1
    }
}

fn display_info() -> anyhow::Result<i32> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for ad in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
            let name = from_wide(&ad.GetDesc1()?.Description);
            for o in (0..).map_while(|i| ad.EnumOutputs(i).ok()) {
                let d = o.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()).unwrap_or_default();
                let device = from_wide(&o.GetDesc()?.DeviceName);
                let space = match d.ColorSpace.0 {
                    0 => "RgbFullG22NoneP709".into(),
                    12 => "RgbFullG2084NoneP2020".into(), // HDR on
                    n => n.to_string(),
                };
                println!("{name} | {device} | colour space {space} | bits {} | max nits {}", d.BitsPerColor, d.MaxLuminance);
            }
        }
    }
    for s in display_mode::screens() {
        display_mode::print(&s.device);
        println!("  id {}", display_mode::monitor_id(&s.device));
    }
    Ok(0)
}

/// Core::repaint (the idle presenter) on a hidden window with a small synthetic frame: it must wait for the idle time,
/// then present again for every scaler, before any frame (black) and after one, and not before the idle time.
fn idle_test() -> anyhow::Result<i32> {
    let mut c = Checks::default();
    let r = Hidden::new(640, 360)?;
    c.check(r.lock().repaint(0.0)?, "no picture yet: repaint shows black");
    let bytes = vec![128u8; 256 * 144 * 3 / 2];
    let frame = Frame { data: bytes.as_ptr(), pitch: 256, w: 256, h: 144, yuy2: false };
    for scaler in 0..5 {
        r.ctl.scaler.store(scaler, Release);
        r.lock().draw(&frame)?;
        let before = r.last_present_count();
        c.check(!r.lock().repaint(10_000.0)?, format!("scaler {scaler}: not before the idle time"));
        sleep_ms(30);
        let did = r.lock().repaint(20.0)?;
        let after = r.last_present_count();
        c.check(did && after > before, format!("scaler {scaler}: repaints after the idle time (present count {before} -> {after})"));
        c.check(!r.lock().repaint(20.0)?, format!("scaler {scaler}: and then waits again"));
    }
    // "Skip repeated frames": a still picture stays as it is, a change shows once
    r.lock().draw(&frame)?;
    sleep_ms(120);
    c.check(!r.lock().idle(true)?, "skip repeats: a still picture is not presented again");
    let changes: [(&str, &dyn Fn()); 3] = [
        ("a new text", &|| r.ctl.set_overlay("Waiting for a signal", 1.0, true)),
        ("a new size", &|| r.ctl.set_target(480, 270)),
        ("a changed setting", &|| r.ctl.redraw.store(true, Release)),
    ];
    for (what, change) in changes {
        change();
        sleep_ms(120);
        let once = r.lock().idle(true)?;
        sleep_ms(120);
        let twice = r.lock().idle(true)?;
        c.check(once && !twice, format!("skip repeats: {what} is shown, once"));
    }
    c.check(r.lock().idle(false)?, "without it the still picture is presented again");
    Ok(c.result("idletest"))
}
