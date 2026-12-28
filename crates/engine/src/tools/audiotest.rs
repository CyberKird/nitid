//! --audiotest <dir> (AudioTest.cs): offline check of the delay line with a virtual clock, no audio devices. The capture
//! side delivers 10 ms packets with jitter and bursts, the output side reads 10 ms blocks on a clock 50 ppm faster. The
//! video delay reported each second is noisy and jumps like toggling frame generation (5 ms -> 30 ms -> 5 ms). Channel 0 is
//! a 1 kHz sine (clicks show as second-difference spikes), channel 1 carries the source frame index, so every output sample
//! says how late it is. Prints settle times, rate range, underruns and the worst second difference; writes audiotest.csv
//! (t, video, target, heard).

use crate::delay_line::DelayLine;
use crate::util::{Random, append};
use std::f64::consts::PI;
use std::path::Path;

const SR: f64 = 48000.0;
const PK: usize = 480;

pub fn run(dir: &Path) -> anyhow::Result<i32> {
    let mut line = DelayLine::new(2, SR as u32);
    line.compensation_ms = 0.0; // the test drives the delay line itself, no output path to compensate
    let mut rnd = Random::new(7);
    let mut csv = "t_s,video_ms,target_ms,heard_ms,rate\r\n".to_string();
    let (mut src_frames, mut packets) = (0u64, 0u64);
    let (mut cap_clock, mut out_clock) = (0.0, 0.0); // seconds of the next capture packet / output read
    let mut buf = [0f32; PK * 2];
    let clean = (2.0 * PI * 1000.0 / SR).powi(2) * 0.5;
    let (mut worst, mut worst_at) = (0f32, 0.0);
    let (mut p1, mut p2) = (f32::NAN, f32::NAN);
    let (mut min_rate, mut max_rate, mut next_video, mut heard) = (1f64, 1f64, 0.0, 0.0);
    let mut settle: Vec<String> = Vec::new();
    let (mut last_change, mut last_target) = (-1.0, -1f32);
    let (mut off_sum, mut off_n, mut settled) = (0.0, 0, true);
    let mut t = 0.0;
    while t < 40.0 {
        while cap_clock <= t {
            let burst = if rnd.next_double() < 0.1 { 2 } else { 1 }; // sometimes two packets arrive together
            for _ in 0..burst {
                let mut pkt = [0f32; PK * 2];
                for s in pkt.chunks_exact_mut(2) {
                    s[0] = (0.5 * (2.0 * PI * 1000.0 * src_frames as f64 / SR).sin()) as f32;
                    s[1] = src_frames as f32 / 1e6;
                    src_frames += 1;
                }
                line.write(&pkt);
            }
            packets += burst; // jitter around the card's steady clock, it does not accumulate
            let late = if rnd.next_double() < 0.1 { 0.010 } else { 0.0 };
            cap_clock = packets as f64 * 0.010 + late + rnd.next_double() * 0.002;
        }
        while out_clock <= t {
            line.read(&mut buf);
            let now_frame = (out_clock * SR) as i64;
            if buf[1] != 0.0 {
                heard = (now_frame as f64 - buf[1] as f64 * 1e6) * 1000.0 / SR;
            }
            for s in buf.chunks_exact(2) {
                if s[1] == 0.0 {
                    (p1, p2) = (f32::NAN, f32::NAN); // silence (priming): not a click inside the sound
                    continue;
                }
                let d = (s[0] - 2.0 * p1 + p2).abs();
                if d > worst {
                    (worst, worst_at) = (d, out_clock);
                }
                (p2, p1) = (p1, s[0]);
            }
            min_rate = min_rate.min(line.rate);
            max_rate = max_rate.max(line.rate);
            out_clock += PK as f64 / (SR * 1.00005);
        }
        // cushion + packet size, measured while steady at 3..5 s
        let off = |sum: f64, n: i32, line: &DelayLine| if n > 0 { sum / n as f64 } else { line.cushion_ms };
        if t >= next_video {
            let video = if (5.0..20.0).contains(&t) { 30.0 } else { 5.0 } + (rnd.next_double() - 0.5) * 3.0; // +-1.5 ms noise
            if line.follow(video, (t * 1000.0) as i64) && (line.delay_ms - last_target).abs() > 5.0 {
                last_change = t;
                settled = false;
            }
            last_target = line.delay_ms;
            if (3.0..5.0).contains(&t) {
                off_sum += heard - line.delay_ms as f64;
                off_n += 1;
            }
            csv += &format!("{t:.2},{video:.1},{:.1},{:.2},{:.5}\r\n", line.delay_ms, heard - off(off_sum, off_n, &line), line.rate);
            next_video += 0.25;
        }
        if !settled && (heard - off(off_sum, off_n, &line) - line.delay_ms as f64).abs() < 1.5 {
            settle.push(format!("{:.0} ms reached {:.1} s after the change", line.delay_ms, t - last_change));
            settled = true;
        }
        t += 0.0005;
    }
    let base = if off_n > 0 { off_sum / off_n as f64 } else { line.cushion_ms };
    let msg = format!(
        "audiotest: {}; rate {min_rate:.4}..{max_rate:.4}; underruns {}; worst 2nd diff {worst:.4} at {worst_at:.2} s (clean sine {clean:.4}); base latency (cushion + packet) {base:.1} ms; final heard {:.1} ms vs target {:.1}",
        settle.join("; "), line.underruns, heard - base, line.delay_ms
    );
    println!("{msg}");
    std::fs::write(dir.join("audiotest.csv"), csv)?;
    append(&dir.join("audiotest.txt"), &format!("{msg}\r\n"));
    Ok(0)
}
