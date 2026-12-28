//! Custom Direct3D 11 content and blurred backdrops inside a scene.

use std::{collections::HashMap, slice};

use anyhow::{Context, Result};
use gpui::{Bounds, DevicePixels, PaintSurface, ScaledPixels, SurfaceSource, size};
use windows::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};

use crate::directx_renderer::{
    create_blend_state, create_constant_buffer, create_depth_stencil_state, create_fragment_shader,
    create_vertex_shader,
    shader_resources::{ShaderModule, ShaderStage, shader_bytes},
    update_buffer,
};

const PARAMS_REGISTER: u32 = 2;
/// The gaussian reaches this many standard deviations.
const REACH: f32 = 2.5;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Params {
    bounds: [f32; 4],
    clip: [f32; 4],
    uv_origin: [f32; 2],
    uv_scale: [f32; 2],
    uv_max: [f32; 2],
    blur_step: [f32; 2],
    blur_sigma: f32,
    corner: f32,
    _pad: [f32; 2],
}

struct Pass {
    vertex: ID3D11VertexShader,
    fragment: ID3D11PixelShader,
    blend: ID3D11BlendState,
}

struct ColorTarget {
    texture: ID3D11Texture2D,
    target: Option<ID3D11RenderTargetView>,
    source: Option<ID3D11ShaderResourceView>,
}

/// Textures of the blur, as large as the largest blurred region so far.
struct Scratch {
    size: (u32, u32),
    copy: ColorTarget,
    ping: ColorTarget,
    pong: ColorTarget,
}

pub(crate) struct CustomSurfaces {
    surface: Pass,
    blur: Pass,
    composite: Pass,
    params: ID3D11Buffer,
    depth: ID3D11DepthStencilState,
    scratch: Option<Scratch>,
    views: HashMap<usize, ID3D11ShaderResourceView>,
}

/// What a surface is drawn into.
pub(crate) struct Frame<'a> {
    pub device: &'a ID3D11Device,
    pub context: &'a ID3D11DeviceContext,
    pub render_target: &'a ID3D11Texture2D,
    pub render_target_view: &'a Option<ID3D11RenderTargetView>,
    pub depth_view: Option<&'a ID3D11DepthStencilView>,
    /// The scene viewport with the depth range of this batch.
    pub viewport: D3D11_VIEWPORT,
    pub sampler: &'a Option<ID3D11SamplerState>,
}

fn blend(device: &ID3D11Device, premultiplied: bool) -> Result<ID3D11BlendState> {
    if !premultiplied {
        return create_blend_state(device);
    }
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        SrcBlend: D3D11_BLEND_ONE,
        DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D11_BLEND_OP_ADD,
        SrcBlendAlpha: D3D11_BLEND_ONE,
        DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
        BlendOpAlpha: D3D11_BLEND_OP_ADD,
        RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
    };
    let mut state = None;
    unsafe { device.CreateBlendState(&desc, Some(&mut state))? };
    state.context("blend state")
}

fn color_target(device: &ID3D11Device, (width, height): (u32, u32)) -> Result<ColorTarget> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    let (mut texture, mut target, mut source) = (None, None, None);
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture: ID3D11Texture2D = texture.context("blur texture")?;
        device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
        device.CreateShaderResourceView(&texture, None, Some(&mut source))?;
        Ok(ColorTarget {
            texture,
            target,
            source,
        })
    }
}

impl CustomSurfaces {
    pub(crate) fn new(device: &ID3D11Device) -> Result<Self> {
        let pass = |module, premultiplied| -> Result<Pass> {
            Ok(Pass {
                vertex: create_vertex_shader(device, shader_bytes(module, ShaderStage::Vertex)?)?,
                fragment: create_fragment_shader(
                    device,
                    shader_bytes(module, ShaderStage::Fragment)?,
                )?,
                blend: blend(device, premultiplied)?,
            })
        };
        Ok(Self {
            surface: pass(ShaderModule::Surface, true)?,
            // opaque output, so blending replaces the target
            blur: pass(ShaderModule::BackdropBlur, true)?,
            composite: pass(ShaderModule::BackdropComposite, false)?,
            params: create_constant_buffer::<Params>(device)?.context("surface params")?,
            depth: create_depth_stencil_state(device, D3D11_DEPTH_WRITE_MASK_ZERO)?,
            scratch: None,
            views: HashMap::default(),
        })
    }

    /// Lets custom surfaces render into their own textures before the scene is drawn.
    pub(crate) fn paint(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        surfaces: &[PaintSurface],
    ) -> Result<()> {
        self.views.clear();
        for surface in surfaces {
            if let SurfaceSource::D3d11(custom) = &surface.source {
                let pixels = size(
                    DevicePixels(surface.bounds.size.width.0.round().max(1.0) as i32),
                    DevicePixels(surface.bounds.size.height.0.round().max(1.0) as i32),
                );
                let view = custom.painter().paint(device, context, pixels)?;
                self.views.insert(custom.key(), view);
            }
        }
        Ok(())
    }

    pub(crate) fn draw(&mut self, frame: &Frame, surfaces: &[PaintSurface]) -> Result<()> {
        for surface in surfaces {
            match &surface.source {
                SurfaceSource::D3d11(custom) => {
                    let params = Params {
                        bounds: rect(surface.bounds),
                        clip: rect(surface.content_mask.bounds),
                        ..Default::default()
                    };
                    let view = self.views.get(&custom.key()).cloned();
                    self.run(frame, &self.surface, &params, &view, frame.viewport)?;
                }
                SurfaceSource::Backdrop { .. } => self.blur_backdrop(frame, surface)?,
            }
        }
        unsafe { frame.context.PSSetShaderResources(0, Some(&[None])) };
        Ok(())
    }

    fn run(
        &self,
        frame: &Frame,
        pass: &Pass,
        params: &Params,
        source: &Option<ID3D11ShaderResourceView>,
        viewport: D3D11_VIEWPORT,
    ) -> Result<()> {
        let context = frame.context;
        update_buffer(context, &self.params, slice::from_ref(params))?;
        let buffers = [Some(self.params.clone())];
        unsafe {
            context.RSSetViewports(Some(&[viewport]));
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            context.VSSetShader(&pass.vertex, None);
            context.PSSetShader(&pass.fragment, None);
            context.VSSetConstantBuffers(PARAMS_REGISTER, Some(&buffers));
            context.PSSetConstantBuffers(PARAMS_REGISTER, Some(&buffers));
            context.PSSetShaderResources(0, Some(slice::from_ref(source)));
            context.PSSetSamplers(0, Some(slice::from_ref(frame.sampler)));
            context.OMSetBlendState(&pass.blend, None, u32::MAX);
            context.OMSetDepthStencilState(&self.depth, 0);
            context.Draw(4, 0);
        }
        Ok(())
    }

    fn blur_backdrop(&mut self, frame: &Frame, surface: &PaintSurface) -> Result<()> {
        let SurfaceSource::Backdrop { radius, corner } = surface.source else {
            return Ok(());
        };
        let clip = surface.bounds.intersect(&surface.content_mask.bounds);
        let sigma = radius.0;
        let (width, height) = (frame.viewport.Width, frame.viewport.Height);
        // only the pixels the blur can reach are copied and filtered
        let reach = (sigma * REACH).ceil() + 4.0;
        let left = (clip.origin.x.0 - reach).clamp(0.0, width).floor();
        let top = (clip.origin.y.0 - reach).clamp(0.0, height).floor();
        let right = (clip.origin.x.0 + clip.size.width.0 + reach).clamp(0.0, width).ceil();
        let bottom = (clip.origin.y.0 + clip.size.height.0 + reach).clamp(0.0, height).ceil();
        if sigma <= 0.0 || right <= left || bottom <= top {
            return Ok(());
        }
        // a wide gaussian has no detail left to lose at a quarter of the size
        let factor = if sigma >= 10.0 { 4.0 } else { 2.0 };
        let region = [right - left, bottom - top];
        let small = [(region[0] / factor).ceil(), (region[1] / factor).ceil()];
        let needed = (region[0] as u32, region[1] as u32);
        let have = self.scratch.as_ref().map_or((0, 0), |scratch| scratch.size);
        if have.0 < needed.0 || have.1 < needed.1 {
            let full = (have.0.max(needed.0), have.1.max(needed.1));
            let half = (full.0.div_ceil(2) + 1, full.1.div_ceil(2) + 1);
            self.scratch = Some(Scratch {
                size: full,
                copy: color_target(frame.device, full)?,
                ping: color_target(frame.device, half)?,
                pong: color_target(frame.device, half)?,
            });
        }
        let scratch = self.scratch.as_ref().context("blur textures")?;
        let context = frame.context;
        let full = [scratch.size.0 as f32, scratch.size.1 as f32];
        let half = [
            scratch.size.0.div_ceil(2) as f32 + 1.0,
            scratch.size.1.div_ceil(2) as f32 + 1.0,
        ];
        let limit = |used: [f32; 2], of: [f32; 2]| [(used[0] - 0.5) / of[0], (used[1] - 0.5) / of[1]];
        let small_viewport = D3D11_VIEWPORT {
            Width: small[0],
            Height: small[1],
            MaxDepth: 1.0,
            ..Default::default()
        };
        let area = D3D11_BOX {
            left: left as u32,
            top: top as u32,
            right: right as u32,
            bottom: bottom as u32,
            front: 0,
            back: 1,
        };
        unsafe {
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
            context.CopySubresourceRegion(
                &scratch.copy.texture,
                0,
                0,
                0,
                0,
                frame.render_target,
                0,
                Some(&area),
            );
        }
        let downsample = Params {
            uv_scale: [factor / full[0], factor / full[1]],
            uv_max: limit(region, full),
            blur_step: [factor / 4.0 / full[0], factor / 4.0 / full[1]],
            ..Default::default()
        };
        let gaussian = |step: [f32; 2]| Params {
            uv_scale: [1.0 / half[0], 1.0 / half[1]],
            uv_max: limit(small, half),
            blur_step: step,
            blur_sigma: sigma / factor,
            ..Default::default()
        };
        for (target, source, params) in [
            (&scratch.ping, &scratch.copy, downsample),
            (&scratch.pong, &scratch.ping, gaussian([1.0 / half[0], 0.0])),
            (&scratch.ping, &scratch.pong, gaussian([0.0, 1.0 / half[1]])),
        ] {
            unsafe {
                context.PSSetShaderResources(0, Some(&[None]));
                context.OMSetRenderTargets(Some(slice::from_ref(&target.target)), None);
            }
            self.run(frame, &self.blur, &params, &source.source, small_viewport)?;
        }
        unsafe {
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(
                Some(slice::from_ref(frame.render_target_view)),
                frame.depth_view,
            );
        }
        let composite = Params {
            bounds: rect(surface.bounds),
            clip: rect(surface.content_mask.bounds),
            uv_origin: [left, top],
            uv_scale: [1.0 / factor / half[0], 1.0 / factor / half[1]],
            uv_max: limit(small, half),
            corner: corner.0,
            ..Default::default()
        };
        self.run(frame, &self.composite, &composite, &scratch.ping.source, frame.viewport)
    }
}

fn rect(bounds: Bounds<ScaledPixels>) -> [f32; 4] {
    [
        bounds.origin.x.0,
        bounds.origin.y.0,
        bounds.size.width.0,
        bounds.size.height.0,
    ]
}
