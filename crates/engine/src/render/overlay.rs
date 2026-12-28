//! Stats and status text drawn into the swap chain itself (RendererOverlay.cs). The old overlay was a separate window on
//! top of the game, and any window on top makes Windows compose the picture: no independent flip, so no FreeSync, and
//! 120 fps on a fixed 144 Hz judders (measured with PresentMon). The text is rasterised with GDI+ only when it changes
//! (about once a second, gdi.rs) and drawn as one small alpha-blended quad. Status messages sit in the middle of the
//! picture, stats and tips in the top-left corner.

use super::*;
use crate::gdi::Image;

const HLSL: &str = include_str!("../shaders/overlay.hlsl");

#[derive(Default)]
pub struct Overlay {
    pub image: Option<Image>,
    pub center: bool,
    pub dirty: bool,
}

#[derive(Default)]
pub struct OverlayGpu {
    pass: Option<(Ps, ID3D11BlendState)>,
    card: Option<(ID3D11Texture2D, Srv, i32, i32)>,
    center: bool,
    mask: Option<Srv>,
}

/// Where a card of w x h goes in a picture of bw x bh
pub(super) fn place(center: bool, w: i32, h: i32, bw: i32, bh: i32) -> Area {
    if center {
        return Area { x: ((bw - w) / 2).max(0), y: ((bh - h) / 2).max(0), w: w.min(bw), h: h.min(bh) };
    }
    let m = 16 * (bw / 1920).max(1);
    Area { x: m, y: m, w: w.min(bw - m), h: h.min(bh - m) }
}

impl Core {
    /// Render thread, after the picture and before Present, premultiplied alpha
    pub(super) fn draw_overlay(&mut self) -> anyhow::Result<()> {
        self.draw_mask_edit()?;
        let ctl = self.ctl.clone();
        let mut o = lock(&ctl.overlay);
        if std::mem::take(&mut o.dirty) {
            self.over.center = o.center;
            // the pixels stay: a new device needs them again
            match &o.image {
                None => self.over.card = None,
                Some(i) => {
                    if self.over.card.as_ref().is_none_or(|c| (c.2, c.3) != (i.w, i.h)) {
                        let t = texture(&self.dev, &tex_desc(DXGI_FORMAT_B8G8R8A8_UNORM, i.w, i.h, SAMPLED))?;
                        self.over.card = Some((t.clone(), view(&self.dev, &t)?, i.w, i.h));
                    }
                    let t = &self.over.card.as_ref().unwrap().0;
                    unsafe { self.ctx.UpdateSubresource(t, 0, None, i.px.as_ptr().cast(), i.w as u32 * 4, 0) };
                }
            }
        }
        drop(o);
        let Some((_, srv, w, h)) = self.over.card.clone() else { return Ok(()) };
        self.overlay_shaders()?;
        self.blend(&srv, &[place(self.over.center, w, h, self.bw, self.bh)]);
        Ok(())
    }

    fn overlay_shaders(&mut self) -> anyhow::Result<()> {
        if self.over.pass.is_some() {
            return Ok(());
        }
        let rt = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let d = D3D11_BLEND_DESC { RenderTarget: [rt; 8], ..Default::default() };
        let blend = made(|o| unsafe { self.dev.CreateBlendState(&d, Some(o)) })?;
        self.over.pass = Some((ps_shader(&self.dev, HLSL, "PSOver")?, blend));
        Ok(())
    }

    fn blend(&self, srv: &Srv, areas: &[Area]) {
        let (ps, blend) = self.over.pass.as_ref().unwrap();
        unsafe { self.ctx.OMSetBlendState(blend, None, u32::MAX) };
        for a in areas {
            self.pass(&self.back(), *a, ps, &[Some(srv.clone())], &[Some(self.point.clone())], None);
        }
        unsafe { self.ctx.OMSetBlendState(None, None, u32::MAX) };
    }

    /// Mask editing: each rectangle filled with translucent red, drawn as a viewport over a 1x1 texture (no full-screen
    /// upload while dragging)
    fn draw_mask_edit(&mut self) -> anyhow::Result<()> {
        let masks = lock(&self.ctl.mask_edit).clone();
        if masks.len() < 4 {
            return Ok(());
        }
        self.overlay_shaders()?;
        if self.over.mask.is_none() {
            let px: u32 = 90 << 24 | 90 << 16 | 20 << 8 | 20; // B8G8R8A8 premultiplied: alpha 90, red 90, green and blue 20
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: (&raw const px).cast(), SysMemPitch: 4, SysMemSlicePitch: 0 };
            let d = tex_desc(DXGI_FORMAT_B8G8R8A8_UNORM, 1, 1, SAMPLED);
            let t = made(|o| unsafe { self.dev.CreateTexture2D(&d, Some(&init), Some(o)) })?;
            self.over.mask = Some(view(&self.dev, &t)?);
        }
        let (bw, bh) = (self.bw as f32, self.bh as f32);
        let areas: Vec<Area> = masks
            .chunks_exact(4)
            .map(|m| {
                let (x, y) = ((m[0] * bw) as i32, (m[1] * bh) as i32);
                Area { x, y, w: (m[2] * bw) as i32 - x, h: (m[3] * bh) as i32 - y }
            })
            .filter(|a| a.w >= 1 && a.h >= 1)
            .collect();
        self.blend(self.over.mask.as_ref().unwrap(), &areas);
        Ok(())
    }
}
