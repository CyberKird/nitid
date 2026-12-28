//! Looks (Looks.cs, picture side): picture enhancement that keeps the game's own colours and tone (no grading, no tint, no
//! vignette). One pixel pass on the RGB frame (real or generated) right before the scaler, so every scaler and both paths
//! get exactly the same picture:
//!   deband   the 8-bit source steps in skies, fog and dark rooms become smooth 10-bit gradients; only where every sample
//!            is within a couple of codes of the pixel (real texture and edges are never touched)
//!   clarity  a little more local contrast on 2-5 px texture (not 1 px sharpening, FSR/RCAS does that); luma only, applied
//!            by scaling R, G and B by the same factor so hue and saturation stay exactly as they were; large edges are
//!            left alone (soft limiter), so no halos
//!   LUT      advanced extra: a .cube 3D LUT, trilinear, mixed by the intensity
//!   dither   +-1 step of 10 bits after all of it, so the smooth result never contours again
//! Runs at source resolution (1920x1080): the 8-bit steps live there, and the scaler then upscales a clean picture instead
//! of sharpening the band edges. Intensity 0 (or Off) skips the pass entirely.

use super::*;
use crate::settings::LOOK_LUT;
use crate::util::half;

const HLSL: &str = include_str!("../shaders/look.hlsl");

#[derive(Default)]
pub struct Look {
    pub lut: Option<Lut>,
    /// Self-test only: run the pass even when it would change nothing (bit-exactness check)
    pub always: bool,
    pass: Option<(Ps, ID3D11Buffer)>,
    pub(super) out: Slot,
    size: (i32, i32),
}

pub struct Lut {
    srv: Srv,
    n: f32,
    lo: [f32; 3],
    hi: [f32; 3],
}

impl Lut {
    pub fn new(dev: &ID3D11Device, c: &looks::Cube) -> Result<Lut> {
        let texels: Vec<[u16; 4]> = c.data.chunks_exact(3).map(|v| [half(v[0]), half(v[1]), half(v[2]), half(1.0)]).collect();
        let n = c.n as u32;
        let d = D3D11_TEXTURE3D_DESC {
            Width: n,
            Height: n,
            Depth: n,
            MipLevels: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: SAMPLED,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: texels.as_ptr().cast(), SysMemPitch: n * 8, SysMemSlicePitch: n * n * 8 };
        let tex = made(|o| unsafe { dev.CreateTexture3D(&d, Some(&data), Some(o)) })?;
        Ok(Lut { srv: view(dev, &tex)?, n: c.n as f32, lo: c.lo, hi: c.hi })
    }
}

impl Core {
    /// [clarity gain, deband threshold, LUT mix, dither]; the first three zero = the pass would change nothing
    fn look_params(&self) -> [f32; 4] {
        let a = self.ctl.look_amount.get().clamp(0.0, 1.0);
        if a.is_nan() || a <= 0.0 {
            return [0.0; 4];
        }
        match self.ctl.look.load(Acquire) {
            looks::FAITHFUL => [1.1 * a, (2.0 + a) / 255.0, 0.0, 1.0], // smooth gradients at any intensity, clarity follows it
            looks::DEBAND => [0.0, 3.0 / 255.0 * a, 0.0, 1.0],
            LOOK_LUT if self.look.lut.is_some() => [0.0, 2.0 / 255.0 * a, a, 1.0],
            _ => [0.0; 4],
        }
    }

    pub(super) fn look_active(&self) -> bool {
        self.look.always || !self.ctl.original.load(Acquire) && self.look_params()[..3].iter().any(|v| *v > 0.0)
    }

    /// src (rw x rh) through the look; returns what the scaler should read
    pub(super) fn look_pass(&mut self, src: &Srv) -> anyhow::Result<Srv> {
        if self.look.pass.is_none() {
            self.look.pass = Some((ps_shader(&self.dev, HLSL, "PSLook")?, constants(&self.dev, 64)?));
        }
        if self.look.size != (self.rw, self.rh) {
            self.look.out = slot(&self.dev, RGB_FORMAT, self.rw, self.rh)?;
            self.look.size = (self.rw, self.rh);
        }
        let [clarity, thr, mix, dither] = self.look_params();
        let l = &self.look;
        let (n, lo, hi) = l.lut.as_ref().map_or((2.0, [0.0; 3], [1.0; 3]), |l| (l.n, l.lo, l.hi));
        let (ps, cb) = l.pass.as_ref().unwrap();
        self.update(cb, &[
            [1.0 / self.rw as f32, 1.0 / self.rh as f32, clarity, thr],
            [mix, n, dither, 0.0],
            [lo[0], lo[1], lo[2], 0.0],
            [1.0 / (hi[0] - lo[0]), 1.0 / (hi[1] - lo[1]), 1.0 / (hi[2] - lo[2]), 0.0],
        ]);
        let inputs = [Some(src.clone()), l.lut.as_ref().map(|l| l.srv.clone())];
        let out = l.out.clone();
        self.pass(out.rtv.as_ref().unwrap(), Area::full(self.rw, self.rh), ps, &inputs, &[Some(self.linear.clone())], Some(cb));
        Ok(out.srv.unwrap())
    }
}
