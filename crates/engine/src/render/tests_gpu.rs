//! Self-test hooks (--scaletest, --looktest, --fgtest, --fidtest): offscreen targets, readbacks and GPU timing.

use super::*;
use std::ffi::c_void;

#[derive(Default)]
pub struct Test {
    /// (8-bit target, 10-bit target)
    out: [Option<(ID3D11Texture2D, Rtv, i32, i32)>; 2],
    queries: Option<[ID3D11Query; 3]>,
}

/// Which full-size RGB frame to read back
#[derive(Clone, Copy)]
pub enum Which {
    Prev,
    Cur,
    Mid(usize),
}

/// What test_look measures
#[derive(Clone, Copy, PartialEq)]
pub enum Time {
    Nothing,
    LookPass,
    WholeBlit,
}

impl Core {
    pub fn tune_denoise(&mut self, tune: [f32; 6]) {
        self.dn.tune = tune;
    }
    pub fn set_cnn_weights(&mut self, blob: Option<Vec<u8>>) {
        self.cnn.blob = blob;
    }
    pub fn set_look_always(&mut self, on: bool) {
        self.look.always = on;
    }

    fn slot_of(&self, w: Which) -> &Slot {
        match w {
            Which::Prev => &self.rgb[self.prev_real()],
            Which::Cur => &self.rgb[self.cur],
            Which::Mid(i) => &self.mid[i],
        }
    }

    pub fn test_frame(&mut self, f: &Frame) -> anyhow::Result<()> {
        self.textures(f)?;
        self.fg_resources(f.w, f.h)?;
        self.upload(f)?;
        self.denoise_frame(f.w, f.h, f.yuy2)?;
        self.to_rgb(f.yuy2);
        Ok(())
    }

    /// Runs the passes between two timestamps: GPU ms, NaN when the clock was disturbed
    fn timed(&mut self, f: impl FnOnce(&mut Core) -> anyhow::Result<()>) -> anyhow::Result<f64> {
        if self.test.queries.is_none() {
            let q = |kind| made(|o| unsafe { self.dev.CreateQuery(&D3D11_QUERY_DESC { Query: kind, MiscFlags: 0 }, Some(o)) });
            self.test.queries = Some([q(D3D11_QUERY_TIMESTAMP_DISJOINT)?, q(D3D11_QUERY_TIMESTAMP)?, q(D3D11_QUERY_TIMESTAMP)?]);
        }
        let [disjoint, begin, end] = self.test.queries.clone().unwrap();
        unsafe {
            self.ctx.Begin(&disjoint);
            self.ctx.End(&begin);
            f(self)?;
            self.ctx.End(&end);
            self.ctx.End(&disjoint);
            let mut d = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
            let (mut t0, mut t1) = (0u64, 0u64);
            self.result(&disjoint, (&raw mut d).cast(), size_of_val(&d));
            self.result(&begin, (&raw mut t0).cast(), 8);
            self.result(&end, (&raw mut t1).cast(), 8);
            Ok(if d.Disjoint.as_bool() { f64::NAN } else { (t1.wrapping_sub(t0)) as f64 * 1000.0 / d.Frequency as f64 })
        }
    }

    /// Spins until the query has its result. The generated wrapper turns "not ready" (S_FALSE) into success, so this calls
    /// the method itself.
    unsafe fn result(&self, q: &ID3D11Query, out: *mut c_void, size: usize) {
        while unsafe { (self.ctx.vtable().GetData)(self.ctx.as_raw(), q.as_raw(), out, size as u32, 0) } == S_FALSE {
            pacer::spin(20);
        }
    }

    fn test_target(&mut self, ten_bit: bool, w: i32, h: i32) -> Result<Rtv> {
        let o = &mut self.test.out[ten_bit as usize];
        if o.as_ref().is_none_or(|o| (o.2, o.3) != (w, h)) {
            let t = texture(&self.dev, &tex_desc(if ten_bit { RGB_FORMAT } else { DXGI_FORMAT_R8G8B8A8_UNORM }, w, h, TARGET))?;
            *o = Some((t.clone(), target_view(&self.dev, &t)?, w, h));
        }
        Ok(o.as_ref().unwrap().1.clone())
    }

    /// One scaling pass into an offscreen 8-bit w x h target; direct = from the uploaded frame like draw, else from the
    /// RGB frame like draw_image. The GPU time of the pass in ms.
    pub fn test_scale(&mut self, mode: i32, direct: bool, w: i32, h: i32) -> anyhow::Result<f64> {
        let t = self.test_target(false, w, h)?;
        let (fw, fh, yuy2) = self.video;
        self.timed(|c| {
            if direct {
                return c.direct_blit(&t, (w, h), (fw, fh), yuy2, mode);
            }
            let src = c.rgb[c.cur].srv.clone().unwrap();
            c.rgb_blit(&t, Area::full(w, h), &src, mode)
        })
    }

    /// One blit of the current frame to an offscreen 10-bit w x h target like the app (direct = from YUY2 like draw)
    pub fn test_look(&mut self, w: i32, h: i32, time: Time, direct: bool) -> anyhow::Result<f64> {
        let t = self.test_target(true, w, h)?;
        let (mode, src) = (self.scaler(), self.rgb[self.cur].srv.clone().unwrap());
        if direct {
            self.direct_blit(&t, (w, h), (self.rw, self.rh), true, mode)?;
            return Ok(f64::NAN);
        }
        match time {
            Time::Nothing => self.rgb_blit(&t, Area::full(w, h), &src, mode).map(|_| f64::NAN),
            Time::LookPass => self.timed(|c| c.look_pass(&src).map(|_| ())),
            Time::WholeBlit => self.timed(|c| c.rgb_blit(&t, Area::full(w, h), &src, mode)),
        }
    }

    /// The uploaded frame with the overlay, as draw shows it, read back instead of presented (R10G10B10A2 words)
    pub fn test_screen(&mut self) -> anyhow::Result<Vec<u8>> {
        let (fw, fh, yuy2) = self.video;
        self.resize()?;
        self.direct_blit(&self.back(), (self.bw, self.bh), (fw, fh), yuy2, self.scaler())?;
        self.draw_overlay()?;
        Ok(self.read(&unsafe { self.sc.GetBuffer(0)? })?)
    }

    /// Texels where the look's output differs from its input (source size)
    pub fn test_look_vs_source(&mut self) -> anyhow::Result<usize> {
        let src = self.rgb[self.cur].srv.clone().unwrap();
        self.look_pass(&src)?;
        let a = self.read(self.rgb[self.cur].tex.as_ref().unwrap())?;
        let b = self.read(self.look.out.tex.as_ref().unwrap())?;
        Ok(a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| a != b).count())
    }

    /// The offscreen target of test_scale (8-bit RGBA bytes) or test_look (R10G10B10A2 words)
    pub fn test_read(&self, ten_bit: bool) -> anyhow::Result<Vec<u8>> {
        let t = self.test.out[ten_bit as usize].as_ref().context("nothing drawn")?;
        Ok(self.read(&t.0)?)
    }

    /// GPU time of the 1:1 YUY2 to RGB conversion of the uploaded frame
    pub fn test_to_rgb(&mut self) -> anyhow::Result<f64> {
        self.timed(|c| {
            c.to_rgb(true);
            Ok(())
        })
    }

    /// GPU time of one denoise pass on the uploaded frame
    pub fn test_denoise(&mut self) -> anyhow::Result<f64> {
        let (fw, fh, _) = self.video;
        self.timed(|c| c.denoise_frame(fw, fh, true))
    }

    /// A full-size RGB frame as 8-bit RGBA: the frames are 10-bit, a 1:1 point pass into an 8-bit copy gives the bytes
    pub fn read_rgb(&self, which: Which) -> anyhow::Result<Vec<u8>> {
        let t = texture(&self.dev, &tex_desc(DXGI_FORMAT_R8G8B8A8_UNORM, self.rw, self.rh, TARGET))?;
        let v = target_view(&self.dev, &t)?;
        let fg = self.fg();
        let src = [self.slot_of(which).srv.clone()];
        self.pass(&v, Area::full(self.rw, self.rh), &fg.point, &src, &self.linear2(), Some(&fg.cb));
        Ok(self.read(&t)?)
    }

    /// A full-size RGB frame as raw R10G10B10A2 words
    pub fn read_rgb10(&self, which: Which) -> anyhow::Result<Vec<u32>> {
        let b = self.read(self.slot_of(which).tex.as_ref().context("no frame")?)?;
        Ok(b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }

    /// Waits for the GPU and copies a texture of 4 bytes per texel, rows packed
    fn read(&self, t: &ID3D11Texture2D) -> Result<Vec<u8>> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            t.GetDesc(&mut d);
            let st = staging(&self.dev, d.Format, d.Width as i32, d.Height as i32)?;
            self.ctx.CopyResource(&st, t);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let row = d.Width as usize * 4;
            let mut out = vec![0u8; row * d.Height as usize];
            for (y, dst) in out.chunks_exact_mut(row).enumerate() {
                std::ptr::copy_nonoverlapping(m.pData.cast::<u8>().add(y * m.RowPitch as usize), dst.as_mut_ptr(), row);
            }
            self.ctx.Unmap(&st, 0);
            Ok(out)
        }
    }
}
