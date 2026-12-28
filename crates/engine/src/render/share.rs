//! Frame generation, the renderer's side of the hand-off to the model (RendererShare.cs, see fg/share.rs): the half frames
//! are rendered straight into shared textures, the warp samples the shared flow texture, and a shared fence orders this
//! device and the model's D3D12 queue on the GPU, so the CPU never waits for the model.

use super::*;

// Cut: sum of |a - b| over every 13th pixel's RGB of the two half frames (exact bytes). Unmask: the model's fp16 mask,
// packed 4 per RGBA16F texel in tensor order, back to one value per pixel (same values, so filtering is unchanged).
const HLSL: &str = include_str!("../shaders/share.hlsl");

pub struct Share {
    ctx: ID3D11DeviceContext,
    ctx4: ID3D11DeviceContext4,
    cut: ID3D11ComputeShader,
    unmask: ID3D11ComputeShader,
    sum: ID3D11Buffer,
    sum_uav: ID3D11UnorderedAccessView,
    sum_read: ID3D11Buffer,
    mask_uav: ID3D11UnorderedAccessView,
    open: Option<Open>,
}

/// Opened from the current FgLink
struct Open {
    id: u64,
    fence: ID3D11Fence,
    half_rtv: [Rtv; 2],
    half_srv: [Srv; 2],
    flow: Srv,
    packed: Srv,
}

impl Share {
    pub fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, mask: &ID3D11Texture2D) -> anyhow::Result<Share> {
        let cs = |entry| -> anyhow::Result<ID3D11ComputeShader> {
            let code = compile(HLSL, entry, "cs_5_0")?;
            Ok(made(|o| unsafe { dev.CreateComputeShader(&code, None, Some(o)) })?)
        };
        let sum = buffer(dev, D3D11_BUFFER_DESC { ByteWidth: 16, BindFlags: UNORDERED, ..Default::default() }, None)?;
        let read = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let uav = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_UINT,
            ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
            Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D11_BUFFER_UAV { FirstElement: 0, NumElements: 4, Flags: 0 },
            },
        };
        Ok(Share {
            ctx: ctx.clone(),
            ctx4: ctx.cast()?,
            cut: cs("Cut")?,
            unmask: cs("Unmask")?,
            sum_uav: made(|o| unsafe { dev.CreateUnorderedAccessView(&sum, Some(&uav), Some(o)) })?,
            sum,
            sum_read: buffer(dev, read, None)?,
            mask_uav: made(|o| unsafe { dev.CreateUnorderedAccessView(mask, None, Some(o)) })?,
            open: None,
        })
    }

    fn open(&self) -> &Open {
        self.open.as_ref().expect("linked")
    }
    pub fn half_target(&self, k: usize) -> Rtv {
        self.open().half_rtv[k].clone()
    }
    pub fn flow(&self) -> Option<Srv> {
        Some(self.open().flow.clone())
    }
    /// GPU side wait and signal on the fence shared with the model's queue
    pub fn wait(&self, value: u64) -> Result<()> {
        unsafe { self.ctx4.Wait(&self.open().fence, value) }
    }
    pub fn signal(&self, value: u64) -> Result<()> {
        unsafe { self.ctx4.Signal(&self.open().fence, value) }
    }

    fn compute(&self, cs: &ID3D11ComputeShader, inputs: &[Option<Srv>], output: &ID3D11UnorderedAccessView) {
        unsafe {
            self.ctx.CSSetShader(cs, None);
            self.ctx.CSSetShaderResources(0, Some(inputs));
            self.ctx.CSSetUnorderedAccessViews(0, 1, Some(&Some(output.clone())), None);
            self.ctx.Dispatch(HALF_W.div_ceil(16), HALF_H.div_ceil(16), 1);
            self.ctx.CSSetShaderResources(0, Some(&[None, None]));
            self.ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
        }
    }
}

impl Core {
    /// Opens frame generation's shared textures and fence on this device (once per FrameGen)
    pub(super) fn link(&mut self, l: &FgLink) -> anyhow::Result<()> {
        let sh = &mut self.fg.as_mut().expect("frame generation resources").share;
        if sh.open.as_ref().is_some_and(|o| o.id == l.id) {
            return Ok(());
        }
        let d1: ID3D11Device1 = self.dev.cast()?;
        let d5: ID3D11Device5 = self.dev.cast()?;
        let tex = |h: HANDLE| unsafe { d1.OpenSharedResource1::<ID3D11Texture2D>(h) };
        let half = [tex(l.half(0))?, tex(l.half(1))?];
        sh.open = Some(Open {
            id: l.id,
            fence: made(|o| unsafe { d5.OpenSharedFence(l.fence(), o) })?,
            half_rtv: [target_view(&self.dev, &half[0])?, target_view(&self.dev, &half[1])?],
            half_srv: [view(&self.dev, &half[0])?, view(&self.dev, &half[1])?],
            flow: view(&self.dev, &tex(l.flow())?)?,
            packed: view(&self.dev, &tex(l.mask())?)?,
        });
        Ok(())
    }

    /// After the half pass: the cut sum against the other half frame, into a staging buffer for read_diff
    pub(super) fn cut_sum(&self, cur: usize) {
        self.targets(&[self.rtv.clone()]); // release the half texture so it can be read
        let sh = &self.fg().share;
        unsafe { self.ctx.ClearUnorderedAccessViewUint(&sh.sum_uav, &[0; 4]) };
        let h = &sh.open().half_srv;
        sh.compute(&sh.cut, &[Some(h[cur].clone()), Some(h[cur ^ 1].clone())], &sh.sum_uav);
        unsafe { self.ctx.CopyResource(&sh.sum_read, &sh.sum) };
    }

    /// Before the warp: the GPU waits for the model (flow + mask copied out), then unpacks the mask
    pub(super) fn unpack_mask(&self, value: u64) -> Result<()> {
        let sh = &self.fg().share;
        sh.wait(value)?;
        sh.compute(&sh.unmask, &[Some(sh.open().packed.clone())], &sh.mask_uav);
        Ok(())
    }

    /// Sum of |a - b| over the sampled pixels of the last new_frame's half picture and the one before it. Waits for that
    /// frame's upload + half pass on the GPU (the model runs after it anyway).
    pub fn read_diff(&self) -> Result<u32> {
        let b = &self.fg().share.sum_read;
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.ctx.Map(b, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let v = *m.pData.cast::<u32>();
            self.ctx.Unmap(b, 0);
            Ok(v)
        }
    }
}
