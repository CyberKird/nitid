//! --scaletest <dir> <name>[,<name>...] (ScaleTest.cs): reads <name>.yuv (1920x1080 YUY2), upscales it to 3840x2160 with
//! every scaler through both paths (direct from YUY2 like Core::draw, and from the RGB frame like Core::draw_image under
//! frame generation), prints the GPU time per pass (timestamp queries, p50/p90 of 200 runs) and writes
//! <name>_<scaler>.png. FSR is also saved at several RCAS strengths, the learned scaler (cnn) also with RCAS after it.

use super::*;
use std::sync::atomic::Ordering::Release;

const OW: i32 = 3840;
const OH: i32 = 2160;
const NAMES: [&str; 5] = ["bicubic", "pixel", "bilinear", "fsr", "cnn"];

fn png(rgba: &[u8], path: &Path) {
    let bgra: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
    gdi::save_png(OW, OH, &bgra, path);
}

pub fn run(dir: &Path, names: &str) -> anyhow::Result<i32> {
    let r = Hidden::small()?;
    let mut log = String::new();
    let mut say = |s: String| {
        println!("{s}");
        log += &(s + "\r\n");
    };
    for name in names.split(',') {
        let f = read(&dir.join(format!("{name}.yuv")))?;
        let mut c = r.lock();
        c.test_frame(&Frame::packed(&f, W, H))?;
        for (mode, scaler) in NAMES.iter().enumerate() {
            for direct in [true, false] {
                let (p50, p90) = gpu_times(|| c.test_scale(mode as i32, direct, OW, OH))?;
                say(format!("{name} {scaler:<8} {}  GPU ms p50 {p50:.3}  p90 {p90:.3}", if direct { "direct YUY2" } else { "from RGB  " }));
                if !direct || mode >= 3 {
                    let tail = if direct { "_direct" } else { "" };
                    png(&c.test_read(false)?, &dir.join(format!("{name}_{scaler}{tail}.png")));
                }
            }
        }
        for s in [0.2, 0.5, 1.5, 2.0] {
            r.ctl.sharpness.set(s);
            c.test_scale(3, false, OW, OH)?;
            png(&c.test_read(false)?, &dir.join(format!("{name}_fsr_s{s:.1}.png")));
        }
        // the learned scaler followed by RCAS (cnn_sharpen) at a few strengths, timed like the rest
        r.ctl.cnn_sharpen.store(true, Release);
        for s in [2.0, 1.0] {
            r.ctl.sharpness.set(s);
            let (p50, p90) = gpu_times(|| c.test_scale(4, false, OW, OH))?;
            say(format!("{name} cnn+rcas{s:.1} from RGB    GPU ms p50 {p50:.3}  p90 {p90:.3}"));
            png(&c.test_read(false)?, &dir.join(format!("{name}_cnn_rcas{s:.1}.png")));
        }
        r.ctl.cnn_sharpen.store(false, Release);
        r.ctl.sharpness.set(1.0);
    }
    crate::util::append(&dir.join("scaletest.txt"), &log);
    Ok(0)
}
