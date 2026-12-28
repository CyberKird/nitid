//! Audio delay line between the capture card and the output device, so the sound waits for the picture (AudioDelay.cs).
//! The capture side writes interleaved float frames; the output side reads them back cushion + delay ms later.
//! The delay is never jumped: the reader plays slightly faster or slower (at most 0.5 %, about 9 cents, below what people
//! hear as pitch) until the buffered amount matches the target, then locks back to exactly 1:1 on a whole sample so the
//! steady state is a plain copy with no interpolation. The same loop absorbs clock drift between the card and the output
//! device. 4-point Hermite interpolation while the rate is off 1:1.
//! The owner keeps it in a mutex: the capture and the output threads take turns.

use crate::util::tick64;

const MAX_ADJUST: f64 = 0.005;
/// Cushion against capture packet jitter: starts at the minimum, +10 ms on every underrun (up to the maximum), -5 ms
/// after each quiet minute. Live the HD60 S showed 42 underruns with a fixed 20 ms.
const MIN_CUSHION_MS: f64 = 20.0;
const MAX_CUSHION_MS: f64 = 80.0;

pub struct DelayLine {
    ch: usize,
    sr: f64,
    ring: Vec<f32>,
    /// frames
    cap: i64,
    /// frames written so far
    written: i64,
    /// read position, in frames since the start
    pos: f64,
    pub rate: f64,
    avail_ms: f64,
    priming: bool,
    correcting: bool,
    pub cushion_ms: f64,
    /// Part of the video delay the audio path already has on its own (WASAPI output buffer ~30 ms minus the ~9 ms the
    /// composed picture spends before the screen), so it is not added twice
    pub compensation_ms: f64,
    quiet_since: i64,
    /// wanted extra delay (the video delay)
    pub delay_ms: f32,
    pub underruns: u32,
    last_set: i64,
}

impl DelayLine {
    pub fn new(channels: usize, sample_rate: u32) -> Self {
        let cap = sample_rate as i64 * 2; // two seconds
        Self {
            ch: channels,
            sr: sample_rate as f64,
            ring: vec![0.0; cap as usize * channels],
            cap,
            written: 0,
            pos: 0.0,
            rate: 1.0,
            avail_ms: -1.0,
            priming: true,
            correcting: false,
            cushion_ms: MIN_CUSHION_MS,
            compensation_ms: 21.0,
            quiet_since: tick64(),
            delay_ms: 0.0,
            underruns: 0,
            last_set: i64::MIN / 2,
        }
    }

    /// Delay currently heard on top of the cushion (smoothed), for the stats
    pub fn current_ms(&self) -> f64 {
        (self.avail_ms - self.cushion_ms).max(0.0)
    }

    /// Follow the measured video delay: at most once a second and only when it moved by more than 2 ms, so frame time
    /// noise never keeps the reader resampling. True when the target changed.
    pub fn follow(&mut self, ms: f64, now_ms: i64) -> bool {
        if ms < 0.0 {
            return false;
        }
        let v = ms.clamp(0.0, 250.0) as f32;
        if (v - self.delay_ms).abs() <= 2.0 || now_ms - self.last_set < 1000 {
            return false;
        }
        self.delay_ms = v;
        self.last_set = now_ms;
        true
    }

    /// Another output starts to read: from the target again, whatever piled up while nobody did
    pub fn restart(&mut self) {
        self.priming = true;
        self.avail_ms = -1.0;
    }

    fn target_ms(&self) -> f64 {
        self.cushion_ms + (self.delay_ms as f64 - self.compensation_ms).max(0.0)
    }
    fn target_frames(&self) -> f64 {
        self.target_ms() * self.sr / 1000.0
    }

    pub fn write(&mut self, samples: &[f32]) {
        for frame in samples.chunks_exact(self.ch) {
            let at = (self.written % self.cap) as usize * self.ch;
            self.ring[at..at + self.ch].copy_from_slice(frame);
            self.written += 1;
        }
        // reader stalled (output device gone, PC hiccup): never read overwritten audio, restart from the target
        if self.written as f64 - self.pos > (self.cap - 1024) as f64 {
            self.pos = self.written as f64 - self.target_frames();
            self.avail_ms = -1.0;
        }
    }

    fn at(&self, frame: i64, c: usize) -> f32 {
        self.ring[frame.rem_euclid(self.cap) as usize * self.ch + c]
    }

    /// Always fills dst: silence while priming or after an underrun
    pub fn read(&mut self, dst: &mut [f32]) {
        let frames = dst.len() / self.ch;
        if frames == 0 {
            return;
        }
        let mut avail = self.written as f64 - self.pos;
        if self.priming {
            // start (or restart after an underrun) once the target amount is buffered: play from exactly target behind
            if avail < self.target_frames() {
                dst.fill(0.0);
                return;
            }
            self.pos = (self.written as f64 - self.target_frames()).floor();
            self.priming = false;
            self.rate = 1.0;
            self.correcting = false;
            self.avail_ms = -1.0;
            avail = self.written as f64 - self.pos;
        }
        if avail < frames as f64 * (1.0 + MAX_ADJUST) + 3.0 {
            self.underruns += 1;
            self.priming = true;
            dst.fill(0.0);
            self.cushion_ms = (self.cushion_ms + 10.0).min(MAX_CUSHION_MS);
            self.quiet_since = tick64();
            return;
        }
        // smoothed buffer level (capture packets arrive in 10 ms bursts) -> wanted rate
        let ms = avail * 1000.0 / self.sr;
        self.avail_ms = if self.avail_ms < 0.0 {
            ms
        } else {
            self.avail_ms + (ms - self.avail_ms) * (frames as f64 / (0.4 * self.sr)).min(1.0)
        };
        if self.cushion_ms > MIN_CUSHION_MS && tick64() - self.quiet_since > 60000 {
            self.cushion_ms = (self.cushion_ms - 5.0).max(MIN_CUSHION_MS);
            self.quiet_since = tick64();
        }
        let err = self.avail_ms - self.target_ms();
        if err.abs() > 2.0 {
            self.correcting = true;
        }
        let mut want = if self.correcting { 1.0 + (err * 0.0005).clamp(-MAX_ADJUST, MAX_ADJUST) } else { 1.0 };
        // finished: keep a tiny offset until the position reaches a whole sample, then lock to 1:1 there
        let mut stopping = self.correcting && err.abs() < 0.5;
        if stopping {
            want = 1.0 + if want >= 1.0 { 0.0002 } else { -0.0002 };
        }
        let step = ((want - self.rate) / frames as f64).clamp(-0.00001, 0.00001); // rate glides, never steps
        for f in 0..frames {
            if self.correcting {
                self.rate += step;
            }
            let i = self.pos.floor() as i64;
            let t = self.pos - i as f64;
            for c in 0..self.ch {
                dst[f * self.ch + c] = if !self.correcting || t == 0.0 {
                    self.at(i, c)
                } else {
                    let (y0, y1, y2, y3) = (self.at(i - 1, c) as f64, self.at(i, c) as f64, self.at(i + 1, c) as f64, self.at(i + 2, c) as f64);
                    let c1 = 0.5 * (y2 - y0);
                    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
                    (((c3 * t + c2) * t + c1) * t + y1) as f32
                };
            }
            let mut next = self.pos + if self.correcting { self.rate } else { 1.0 };
            // the fraction wraps (two whole samples passed at rate > 1, none at rate < 1): next is within |rate - 1| of a
            // whole sample
            if stopping && next.floor() as i64 - i != 1 && (self.rate - 1.0).abs() <= 0.0003 {
                next = next.round_ties_even(); // off by at most 0.0003 of a sample
                self.rate = 1.0;
                self.correcting = false;
                stopping = false;
            }
            self.pos = next;
        }
    }
}
