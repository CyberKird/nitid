//! RIFE 4.22 lite (MIT, hzwer / vs-rife weights) on DirectML (FrameGen.cs): two half-size RGBA frames and a timestep in,
//! flow + blend mask out. The picture itself is warped and blended at full size by Core::interpolate. All data stays on
//! the GPU (share.rs).

use super::link::FgLink;
use super::ort::{Binding, Kind, Options, Session, Value};
use super::share::FgShare;
use crate::render::{HALF_H, HALF_W};
use crate::util::{half, shipped};
use anyhow::Context;

/// Made by the C# project's rife-bench scripts (export_flowt.py)
pub const MODEL: &str = "models/rife422lite_flowt_960x544.onnx";

pub struct FrameGen {
    // dropped in this order: bindings, the shared resources, the timestep, the session
    bindings: [Binding; 2],
    share: FgShare,
    step_in: Value,
    session: Session,
    /// Timestep: a 2-byte CPU tensor, bound again before every run (ORT takes its value at bind time). Boxed: ORT keeps
    /// the address.
    step: Box<u16>,
    diff_avg: f64,
    /// Counts real frames: a new pair starts with every next()
    pub pair: i64,
}
// used by one thread at a time; ONNX Runtime sessions are not bound to a thread
unsafe impl Send for FrameGen {}

impl FrameGen {
    pub fn new(adapter: i32) -> anyhow::Result<FrameGen> {
        let path = shipped(MODEL).with_context(|| format!("frame generation model missing: {}", MODEL.replace('/', "\\")))?;
        let options = Options::directml(adapter)?;
        let queue = options.queue()?; // ORT's own D3D12 queue: our copies and fences go on it, in order
        let session = Session::new(&path, &options)?;
        let share = FgShare::new(queue)?;
        let mut step = Box::new(half(0.5));
        let step_in = unsafe { Value::on_cpu((&raw mut *step).cast(), 2, &[1, 1, 1, 1], Kind::F16)? };
        // [k]: the newest half frame is input k
        let bind = |k: usize| -> anyhow::Result<Binding> {
            let (b, v) = (session.binding()?, &share.values);
            b.input(c"a", &v[k ^ 1])?;
            b.input(c"b", &v[k])?;
            b.output(c"flow", &v[2])?;
            b.output(c"mask", &v[3])?;
            Ok(b)
        };
        let bindings = [bind(0)?, bind(1)?];
        let mut fg = FrameGen { bindings, share, step_in, session, step, diff_avg: -1.0, pair: 0 };
        for _ in 0..3 {
            fg.run(0.5)?; // first runs compile the DirectML graph
        }
        Ok(fg)
    }

    /// The renderer's view of the shared textures
    pub fn link(&mut self) -> &mut FgLink {
        &mut self.share.link
    }

    pub fn remove_device(&self) -> anyhow::Result<()> {
        self.share.remove_device()
    }

    /// Flips which half texture the next real frame goes to (the newest)
    pub fn next(&mut self) -> &mut FgLink {
        self.pair += 1;
        self.share.link.cur ^= 1;
        &mut self.share.link
    }

    /// Queues the model at time t of the pair (previous, newest) after the renderer's last GPU work and returns once
    /// submitted; Core::interpolate waits for it on the GPU. 1/2 for 60 fps output, 1/3 2/3 for 90, 1/4 1/2 3/4 for 120.
    /// Several runs per pair are fine: each one waits on the GPU for the interpolate before it (shared fence), which
    /// reads flow and mask.
    pub fn run(&mut self, t: f32) -> anyhow::Result<()> {
        // ORT holds the address: write through it, not through a reference the compiler may reorder around the call
        unsafe { (&raw mut *self.step).write_volatile(half(t.clamp(0.0, 1.0))) };
        let b = &self.bindings[self.share.link.cur];
        b.input(c"t", &self.step_in)?; // a CPU input is copied when bound (bound once it stays at that value): every run
        self.share.before_run()?;
        self.session.run(b)?;
        self.share.after_run()?;
        Ok(())
    }

    /// Scene cut: a sudden jump in frame difference (fast camera motion is large but not sudden). diff: Core::read_diff,
    /// the summed absolute difference of every 13th pixel's RGB, against a running average of recent pairs.
    pub fn is_cut(&mut self, diff: u32) -> bool {
        let d = diff as f64 / (3 * (HALF_W * HALF_H).div_ceil(13)) as f64;
        let cut = self.diff_avg >= 0.0 && d > 40.0 && d > self.diff_avg * 4.0;
        if !cut {
            self.diff_avg = if self.diff_avg < 0.0 { d } else { self.diff_avg * 0.8 + d * 0.2 };
        }
        cut
    }
}
