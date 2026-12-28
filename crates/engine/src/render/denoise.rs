//! Light temporal denoise for the capture card's own noise (RendererDenoise.cs): the HD60 S adds about +-1..2 code values
//! to ~half the samples, different in every frame. Runs once per new real frame on the packed YUY2 texture (Y0 U Y1 V per
//! texel), before the YUV to RGB conversion, so everything after it (direct scaling, frame generation, FSR, AI 2x) sees
//! the cleaner frame.
//! Motion-gated recursive filter: where the frame did not change beyond the noise (3x3 mean absolute difference and the
//! sample's own difference both small), the output moves only part of the way from the previous output to the new sample;
//! anything that really changed passes straight through. The pull toward the previous output is also clamped to a couple
//! of code values, so the result is never further than that from the frame the card sent: no smear, no ghost trails.

use super::*;

const HLSL: &str = include_str!("../shaders/denoise.hlsl");

pub struct Denoise {
    /// Tuning (code values of 8-bit video): blend weight of the new sample in still areas, mean ramp start and end,
    /// absolute ramp start and end, clamp
    pub tune: [f32; 6],
    pass: Option<(Ps, ID3D11Buffer)>,
    tex: [Slot; 2],
    size: (i32, i32),
    cur: usize,
    used: bool,
    /// the history is valid (a frame without the filter resets it)
    history: bool,
}

impl Default for Denoise {
    fn default() -> Self {
        let tune = [0.3, 1.25, 2.5, 3.0, 6.0, 2.0];
        Self { tune, pass: None, tex: Default::default(), size: (0, 0), cur: 0, used: false, history: false }
    }
}

impl Core {
    /// What the YUV to RGB passes read: the filtered frame when the filter ran on the last upload, else the upload itself
    pub(super) fn src(&self) -> [Option<Srv>; 2] {
        if self.dn.used { [self.dn.tex[self.dn.cur].srv.clone(), None] } else { self.srvs.clone() }
    }

    /// After the upload of a new real frame. NV12 is not filtered (the HD60 S only sends YUY2).
    pub(super) fn denoise_frame(&mut self, fw: i32, fh: i32, yuy2: bool) -> anyhow::Result<()> {
        if !self.ctl.denoise.load(Acquire) || !yuy2 {
            (self.dn.used, self.dn.history) = (false, false);
            return Ok(());
        }
        if self.dn.pass.is_none() {
            self.dn.pass = Some((ps_shader(&self.dev, HLSL, "PSDn")?, constants(&self.dev, 32)?));
        }
        let size = (fw / 2, fh);
        if self.dn.size != size {
            for t in &mut self.dn.tex {
                // 16 bits per channel: the filtered values keep their fractions between code values
                *t = slot(&self.dev, DXGI_FORMAT_R16G16B16A16_UNORM, size.0, size.1)?;
            }
            (self.dn.size, self.dn.history) = (size, false);
        }
        let d = &self.dn;
        let (ps, cb) = d.pass.as_ref().unwrap();
        let [alpha, mean0, mean1, abs0, abs1, clamp] = d.tune;
        self.update(cb, &[alpha, if d.history { 0.0 } else { 1.0 }, mean0, mean1, abs0, abs1, clamp, 0.0]);
        let next = d.cur ^ 1;
        let inputs = [self.srvs[0].clone(), d.tex[d.cur].srv.clone()];
        self.pass(d.tex[next].rtv.as_ref().unwrap(), Area::full(size.0, size.1), ps, &inputs, &[], Some(cb));
        (self.dn.cur, self.dn.used, self.dn.history) = (next, true, true);
        Ok(())
    }
}
