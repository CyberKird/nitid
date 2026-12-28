//! Frame generation test mode (score) and GPU marks (RendererScore.cs). A dropped real frame becomes the "truth"; the
//! in-between frame made for the same moment is compared with it on the GPU: squared error summed per 8x8 block into a
//! small float texture, read back a frame later (no stall), PSNR on the CPU. The previous real frame is scored the same
//! way: what a 30 fps game would show.

use super::*;
use windows::Win32::System::Threading::{ResetEvent, WaitForSingleObject};

const HLSL: &str = include_str!("../shaders/score.hlsl");

#[derive(Default)]
pub struct Score {
    ps: Option<Ps>,
    truth: Slot,
    size: (i32, i32),
    /// (error texture, its staging copy) for the in-between frame and for the repeated real frame
    err: Vec<(ID3D11Texture2D, Rtv, ID3D11Texture2D)>,
    pending: bool,
    marks: Option<(ID3D11Fence, ID3D11DeviceContext4)>,
    mark: u64,
}

/// A point in the GPU's work. wait() blocks until the GPU got there; call it without holding the renderer.
pub struct Mark {
    fence: ID3D11Fence,
    value: u64,
}

impl Mark {
    /// event: an auto-reset event of the calling thread
    pub fn wait(&self, event: HANDLE, ms: u32) {
        unsafe {
            if self.fence.GetCompletedValue() >= self.value {
                return;
            }
            let _ = ResetEvent(event); // a wait that timed out earlier may still have set it
            if self.fence.SetEventOnCompletion(self.value, event).is_ok() {
                WaitForSingleObject(event, ms);
            }
        }
    }
}

impl Core {
    /// Test mode: convert a captured frame into the truth texture (the real frame the in-between one must match)
    pub fn truth(&mut self, f: &Frame) -> anyhow::Result<()> {
        self.textures(f)?;
        self.fg_resources(f.w, f.h)?;
        let (ew, eh) = (f.w / 8, f.h / 8);
        if self.score.size != (f.w, f.h) {
            self.score.truth = slot(&self.dev, RGB_FORMAT, f.w, f.h)?;
            self.score.err.clear();
            for _ in 0..2 {
                let t = texture(&self.dev, &tex_desc(DXGI_FORMAT_R32_FLOAT, ew, eh, TARGET))?;
                let v = target_view(&self.dev, &t)?;
                self.score.err.push((t, v, staging(&self.dev, DXGI_FORMAT_R32_FLOAT, ew, eh)?));
            }
            self.score.pending = false;
            self.score.size = (f.w, f.h);
        }
        self.upload(f)?;
        let target = self.score.truth.rtv.clone().unwrap();
        self.convert(&target, f.yuy2, &self.srvs);
        Ok(())
    }

    /// Queue the error passes: in-between slot vs truth, and the real frame `real` vs truth. Results: read_score.
    pub fn score(&mut self, slot: usize, real: usize) -> anyhow::Result<()> {
        if self.score.err.is_empty() {
            return Ok(());
        }
        if self.score.ps.is_none() {
            self.score.ps = Some(ps_shader(&self.dev, HLSL, "PSErr")?);
        }
        let s = &self.score;
        let a = Area::full(self.rw / 8, self.rh / 8);
        for (src, (tex, rtv, stage)) in [&self.mid[slot], &self.rgb[real]].into_iter().zip(&s.err) {
            self.pass(rtv, a, s.ps.as_ref().unwrap(), &[src.srv.clone(), s.truth.srv.clone()], &self.linear2(), None);
            unsafe { self.ctx.CopyResource(stage, tex) };
        }
        self.score.pending = true;
        Ok(())
    }

    /// PSNR (dB) of the last queued score: (in-between, repeat). None while the GPU is not done yet or nothing is queued.
    pub fn read_score(&mut self) -> Option<(f64, f64)> {
        if !self.score.pending {
            return None;
        }
        let (ew, eh) = ((self.rw / 8) as usize, (self.rh / 8) as usize);
        let mut r = [0.0; 2];
        for (r, (_, _, stage)) in r.iter_mut().zip(&self.score.err) {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.ctx.Map(stage, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)).ok()?;
                let (mut sum, mut n) = (0.0, 0);
                // 16 px border ignored, like --fgtest
                for y in 2..eh - 2 {
                    let row = m.pData.cast::<u8>().add(y * m.RowPitch as usize).cast::<f32>();
                    for x in 2..ew - 2 {
                        sum += *row.add(x) as f64;
                        n += 1;
                    }
                }
                self.ctx.Unmap(stage, 0);
                *r = 10.0 * (1.0 / (sum / n.max(1) as f64).max(1e-10)).log10();
            }
        }
        self.score.pending = false;
        Some((r[0], r[1]))
    }

    /// Everything submitted so far. The scheduler uses it to know when an in-between frame is really done, now that the
    /// model and the warp are only queued.
    pub fn mark(&mut self) -> Result<Mark> {
        if self.score.marks.is_none() {
            let d5: ID3D11Device5 = self.dev.cast()?;
            let fence = made(|o| unsafe { d5.CreateFence(0, D3D11_FENCE_FLAG_NONE, o) })?;
            self.score.marks = Some((fence, self.ctx.cast()?));
        }
        self.score.mark += 1;
        let (fence, ctx4) = self.score.marks.as_ref().unwrap();
        unsafe {
            ctx4.Signal(fence, self.score.mark)?;
            self.ctx.Flush();
        }
        Ok(Mark { fence: fence.clone(), value: self.score.mark })
    }
}
