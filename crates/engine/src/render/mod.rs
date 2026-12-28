//! Direct3D 11 renderer (Renderer*.cs): the captured frame in, scaled and presented in the video window.
//!
//! `Renderer` is what the threads share. The immediate context is used by the capture thread and by the frame generation
//! present thread, so everything that touches it lives in `Core`, behind `Renderer::lock` (the C# app's Gate). Settings
//! are written into `Controls` by the window thread at any time and read by the next frame.
//!
//! A reset of the graphics driver takes the device away with everything made on it. `Renderer::lost` says so, and the
//! capture thread, once nothing else draws, makes a new `Core` on the same window (`Renderer::rebuild`).

mod cnn;
mod denoise;
mod fsr;
mod latency;
mod look;
mod overlay;
mod score;
mod share;
mod tests_gpu;

use crate::fg::link::FgLink;
use crate::gdi::{Button, overlay_card};
use crate::util::{AtomicF32, lock};
use crate::{gpu_info, lat_log, looks, pacer};
use anyhow::{Context as _, anyhow};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCSTR, Result};

pub use tests_gpu::{Time, Which};

/// Full-size RGB frames, in-between frames, the FSR intermediate and the swap chain: 10 bits per channel, so the YUV to RGB
/// conversion, the warp and the upscale keep their in-between values instead of rounding to 8 bits (less banding in skies
/// and shadows on a 10 bpc desktop)
pub const RGB_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R10G10B10A2_UNORM;
/// The model's picture size: half of 1080p, 1080 rows padded to 1088
pub const HALF_W: u32 = 960;
pub const HALF_H: u32 = 544;
/// Rings, so a present queued for later still has its picture while the next frames are made: real frames (RGB, full size)
/// and in-between frames. Image numbers for draw_image: 0..RING-1 = real frame slot, RING.. = in-between slot.
pub const RING: usize = 3;

const VIDEO_HLSL: &str = include_str!("../shaders/video.hlsl");
const FG_HLSL: &str = include_str!("../shaders/framegen.hlsl");
const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

type Srv = ID3D11ShaderResourceView;
type Rtv = ID3D11RenderTargetView;
type Ps = ID3D11PixelShader;

/// A captured frame in memory: packed YUY2, or NV12 (Y plane, then interleaved UV)
#[derive(Clone, Copy)]
pub struct Frame {
    pub data: *const u8,
    pub pitch: usize,
    pub w: i32,
    pub h: i32,
    pub yuy2: bool,
}

impl Frame {
    /// A packed YUY2 picture without padding (the self-tests' files)
    pub fn packed(bytes: &[u8], w: i32, h: i32) -> Frame {
        assert!(bytes.len() >= (w * h * 2) as usize);
        Frame { data: bytes.as_ptr(), pitch: w as usize * 2, w, h, yuy2: true }
    }
}

/// A rectangle of the target, in pixels
#[derive(Clone, Copy)]
struct Area {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
impl Area {
    fn full(w: i32, h: i32) -> Self {
        Self { x: 0, y: 0, w, h }
    }
    /// The largest w:h picture centred in a tw x th target
    fn fit(w: i32, h: i32, tw: i32, th: i32) -> Self {
        let s = (tw as f32 / w as f32).min(th as f32 / h as f32);
        let (dw, dh) = ((w as f32 * s) as i32, (h as f32 * s) as i32);
        Self { x: (tw - dw) / 2, y: (th - dh) / 2, w: dw, h: dh }
    }
}

/// What the window thread sets while frames are drawn
pub struct Controls {
    pub vsync: AtomicBool,
    /// 0 = bicubic, 1 = pixel-exact, 2 = bilinear, 3 = AMD FSR 1, 4 = learned 2x
    pub scaler: AtomicI32,
    /// RCAS strength in stops: 0 = AMD's maximum, each stop halves it
    pub sharpness: AtomicF32,
    /// Light RCAS after the learned 2x, strength = sharpness
    pub cnn_sharpen: AtomicBool,
    /// 4:2:2 chroma to full width with Catmull-Rom (Microsoft's rule) instead of bilinear: sharper colour edges
    pub chroma_cubic: AtomicBool,
    pub denoise: AtomicBool,
    pub look: AtomicI32,
    pub look_amount: AtomicF32,
    /// Shown as it comes from the card while the compare key is held: no look, no sharpening, plain bicubic. The settings
    /// above stay as they are.
    pub original: AtomicBool,
    /// Exclusive fullscreen, switched on the capture thread (the driver's frame generation, AFMF on RX 6000, only hooks
    /// exclusive fullscreen)
    pub exclusive: AtomicBool,
    /// Frame generation masks as fractions of the picture, 4 floats each (x0, y0, x1, y1)
    pub masks: Mutex<Vec<f32>>,
    /// Masks shown while editing, empty = not editing
    pub mask_edit: Mutex<Vec<f32>>,
    overlay: Mutex<overlay::Overlay>,
    target: (AtomicI32, AtomicI32),
    /// The picture should be drawn again although no new frame came: its text, its settings or its size changed
    pub redraw: AtomicBool,
    /// The device is gone, or something failed badly enough to start over
    lost: AtomicBool,
    /// Number of the last frame drawn directly (latency marker)
    pub marker_seq: AtomicI64,
}

pub struct Renderer {
    pub ctl: Arc<Controls>,
    /// None only while there is no working device
    core: Mutex<Option<Core>>,
    /// what is also used without the lock on core
    parts: Mutex<Option<Parts>>,
    hwnd: HWND,
    waitable: bool,
    lut: Mutex<Option<PathBuf>>,
}

#[derive(Clone)]
struct Parts {
    dev: ID3D11Device,
    sc: IDXGISwapChain1,
    wait: HANDLE,
}

/// Core, held
pub struct Held<'a>(MutexGuard<'a, Option<Core>>);
impl std::ops::Deref for Held<'_> {
    type Target = Core;
    fn deref(&self) -> &Core {
        self.0.as_ref().expect("a graphics device")
    }
}
impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Core {
        self.0.as_mut().expect("a graphics device")
    }
}

/// Errors that mean the device is gone for good
fn is_gone(code: windows::core::HRESULT) -> bool {
    [DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DRIVER_INTERNAL_ERROR].contains(&code)
}
// ID3D11Device and the swap chain's statistics may be used from any thread; the immediate context is only reached through
// the mutex.
unsafe impl Send for Renderer {}
unsafe impl Sync for Renderer {}
unsafe impl Send for Core {}

#[derive(Default, Clone)]
struct Slot {
    tex: Option<ID3D11Texture2D>,
    srv: Option<Srv>,
    rtv: Option<Rtv>,
}

struct FgPasses {
    half: Ps,
    mid: Ps,
    cubic: Ps,
    point: Ps,
    linear: Ps,
    cb: ID3D11Buffer,
    mask_srv: Srv,
    share: share::Share,
}

/// What repaint shows again when no frame arrives
#[derive(Clone, Copy, PartialEq)]
enum Last {
    Nothing,
    Direct { w: i32, h: i32, yuy2: bool },
    Image(usize),
}

pub struct Core {
    pub ctl: Arc<Controls>,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    ctx1: Option<ID3D11DeviceContext1>,
    sc: IDXGISwapChain1,
    sc2: Option<IDXGISwapChain2>,
    flags: DXGI_SWAP_CHAIN_FLAG,
    wait: HANDLE,
    vs: ID3D11VertexShader,
    ps_nv12: Ps,
    ps_point: Ps,
    /// YUY2 converters with bilinear chroma [0] and Catmull-Rom chroma [1]
    yuy_cubic: [Ps; 2],
    yuy_linear: [Ps; 2],
    point: ID3D11SamplerState,
    linear: ID3D11SamplerState,
    rtv: Option<Rtv>,
    bw: i32,
    bh: i32,
    is_fs: bool,
    y_tex: Option<ID3D11Texture2D>,
    uv_tex: Option<ID3D11Texture2D>,
    srvs: [Option<Srv>; 2],
    video: (i32, i32, bool),
    dn: denoise::Denoise,
    fsr: Option<fsr::Fsr>,
    cnn: cnn::Cnn,
    look: look::Look,
    over: overlay::OverlayGpu,
    score: score::Score,
    test: tests_gpu::Test,
    fg: Option<FgPasses>,
    rgb: [Slot; RING],
    mid: [Slot; RING],
    cur: usize,
    rw: i32,
    rh: i32,
    last: Last,
    last_present: f64,
}

/// Compiles like the C# app did (d3dcompiler_47, no flags), so the shaders are the same bytes
fn compile(source: &str, entry: &str, profile: &str) -> anyhow::Result<Vec<u8>> {
    let (e, p) = (format!("{entry}\0"), format!("{profile}\0"));
    let (mut code, mut errors) = (None, None);
    unsafe {
        let r = D3DCompile(
            source.as_ptr().cast(), source.len(), None, None, None, PCSTR(e.as_ptr()), PCSTR(p.as_ptr()), 0, 0, &mut code,
            Some(&mut errors),
        );
        let bytes = |b: &ID3DBlob| std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec();
        match (r, code) {
            (Ok(()), Some(c)) => Ok(bytes(&c)),
            (r, _) => {
                let why = errors.map_or(format!("{r:?}"), |e| String::from_utf8_lossy(&bytes(&e)).into_owned());
                Err(anyhow!("shader {entry}: {why}"))
            }
        }
    }
}

/// The value a D3D11 creation call leaves behind when it succeeds
fn made<T>(f: impl FnOnce(*mut Option<T>) -> Result<()>) -> Result<T> {
    let mut o = None;
    f(&mut o)?;
    o.ok_or_else(|| E_POINTER.into())
}

fn vs_shader(dev: &ID3D11Device, src: &str, entry: &str) -> anyhow::Result<ID3D11VertexShader> {
    let code = compile(src, entry, "vs_5_0")?;
    Ok(made(|o| unsafe { dev.CreateVertexShader(&code, None, Some(o)) })?)
}

fn ps_shader(dev: &ID3D11Device, src: &str, entry: &str) -> anyhow::Result<Ps> {
    let code = compile(src, entry, "ps_5_0")?;
    Ok(made(|o| unsafe { dev.CreatePixelShader(&code, None, Some(o)) })?)
}

const SAMPLED: u32 = D3D11_BIND_SHADER_RESOURCE.0 as u32;
const TARGET: u32 = D3D11_BIND_RENDER_TARGET.0 as u32;
const UNORDERED: u32 = D3D11_BIND_UNORDERED_ACCESS.0 as u32;

fn tex_desc(format: DXGI_FORMAT, w: i32, h: i32, bind: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: w as u32,
        Height: h as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        ..Default::default()
    }
}

fn texture(dev: &ID3D11Device, d: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    made(|o| unsafe { dev.CreateTexture2D(d, None, Some(o)) })
}
fn staging(dev: &ID3D11Device, format: DXGI_FORMAT, w: i32, h: i32) -> Result<ID3D11Texture2D> {
    let cpu = D3D11_CPU_ACCESS_READ.0 as u32;
    texture(dev, &D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, CPUAccessFlags: cpu, ..tex_desc(format, w, h, 0) })
}
fn view(dev: &ID3D11Device, r: impl windows::core::Param<ID3D11Resource>) -> Result<Srv> {
    made(|o| unsafe { dev.CreateShaderResourceView(r, None, Some(o)) })
}
fn target_view(dev: &ID3D11Device, r: impl windows::core::Param<ID3D11Resource>) -> Result<Rtv> {
    made(|o| unsafe { dev.CreateRenderTargetView(r, None, Some(o)) })
}
/// A texture that is drawn into, then sampled
fn slot(dev: &ID3D11Device, format: DXGI_FORMAT, w: i32, h: i32) -> Result<Slot> {
    let t = texture(dev, &tex_desc(format, w, h, SAMPLED | TARGET))?;
    Ok(Slot { srv: Some(view(dev, &t)?), rtv: Some(target_view(dev, &t)?), tex: Some(t) })
}

fn buffer(dev: &ID3D11Device, d: D3D11_BUFFER_DESC, init: Option<&[u8]>) -> Result<ID3D11Buffer> {
    let data = init.map(|b| D3D11_SUBRESOURCE_DATA { pSysMem: b.as_ptr().cast(), ..Default::default() });
    made(|o| unsafe { dev.CreateBuffer(&d, data.as_ref().map(|d| d as *const _), Some(o)) })
}
fn constants(dev: &ID3D11Device, size: usize) -> Result<ID3D11Buffer> {
    let bind = D3D11_BIND_CONSTANT_BUFFER.0 as u32;
    buffer(dev, D3D11_BUFFER_DESC { ByteWidth: size as u32, BindFlags: bind, ..Default::default() }, None)
}

impl Controls {
    pub fn set_target(&self, w: i32, h: i32) {
        let (w, h) = (w.max(1), h.max(1));
        if (self.target.0.swap(w, AcqRel), self.target.1.swap(h, AcqRel)) != (w, h) {
            self.redraw.store(true, Release);
        }
    }

    /// text "" hides it. dpi_scale: the window's scale (1.5 at 150%) so the text keeps its size. center: a status message
    /// in the middle of the picture, else the top-left corner.
    pub fn set_overlay(&self, text: &str, dpi_scale: f32, center: bool) {
        self.set_card(text, dpi_scale, center, &[]);
    }

    /// The same with buttons below the text. Returns where they are in the window (x, y, w, h).
    pub fn set_card(&self, text: &str, dpi_scale: f32, center: bool, buttons: &[Button]) -> Vec<[i32; 4]> {
        let image = (!text.is_empty()).then(|| overlay_card(text, dpi_scale, center, buttons));
        let places = image.as_ref().map_or(Vec::new(), |i| {
            let a = overlay::place(center, i.w, i.h, self.target.0.load(Acquire), self.target.1.load(Acquire));
            i.buttons.iter().map(|b| [b[0] + a.x, b[1] + a.y, b[2], b[3]]).collect()
        });
        *lock(&self.overlay) = overlay::Overlay { image, center, dirty: true };
        self.redraw.store(true, Release);
        places
    }
}

impl Renderer {
    /// waitable: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, see latency.rs
    pub fn new(hwnd: HWND, w: i32, h: i32, waitable: bool) -> anyhow::Result<Renderer> {
        let (w, h) = (w.max(1), h.max(1));
        let ctl = Arc::new(Controls {
            vsync: AtomicBool::new(false),
            scaler: AtomicI32::new(0),
            sharpness: AtomicF32::new(1.0),
            cnn_sharpen: AtomicBool::new(false),
            chroma_cubic: AtomicBool::new(true),
            denoise: AtomicBool::new(false),
            look: AtomicI32::new(0),
            look_amount: AtomicF32::zero(),
            original: AtomicBool::new(false),
            exclusive: AtomicBool::new(false),
            masks: Mutex::default(),
            mask_edit: Mutex::default(),
            overlay: Mutex::default(),
            target: (AtomicI32::new(w), AtomicI32::new(h)),
            redraw: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            marker_seq: AtomicI64::new(0),
        });
        let core = Core::new(hwnd, w, h, waitable, ctl.clone())?;
        let parts = Mutex::new(Some(core.parts()));
        Ok(Renderer { ctl, core: Mutex::new(Some(core)), parts, hwnd, waitable, lut: Mutex::default() })
    }

    /// The immediate context is shared by the capture thread and the frame generation present thread: hold this around
    /// every use. Not while lost().
    pub fn lock(&self) -> Held<'_> {
        Held(lock(&self.core))
    }

    /// None while someone else holds it, or while there is no device
    pub fn try_lock(&self) -> Option<Held<'_>> {
        self.core.try_lock().ok().filter(|c| c.is_some()).map(Held)
    }

    fn parts(&self) -> Option<Parts> {
        lock(&self.parts).clone()
    }

    /// The graphics device went away (a driver reset or update, the card unplugged) and rebuild() is needed
    pub fn lost(&self) -> bool {
        self.ctl.lost.load(Acquire) || self.parts().is_none_or(|p| unsafe { p.dev.GetDeviceRemovedReason() }.is_err())
    }

    /// Drawing failed for another reason: start over as if the device were lost
    pub fn give_up(&self) {
        self.ctl.lost.store(true, Release);
    }

    /// Why Windows took the device away, for the log
    pub fn lost_reason(&self) -> String {
        match self.parts().map(|p| unsafe { p.dev.GetDeviceRemovedReason() }) {
            Some(Err(e)) => format!("0x{:08X}", e.code().0),
            Some(Ok(())) => "drawing failed".into(),
            None => "no device".into(),
        }
    }

    /// A new device and swap chain on the same window, with the settings and the text of the old one. The old one is let go
    /// first, all of it: a window takes only one swap chain. For the capture thread, once the frame generation (its present
    /// thread and its model) is gone. An error leaves no device; try again later (the driver may still be starting).
    pub fn rebuild(&self) -> anyhow::Result<()> {
        let mut core = lock(&self.core);
        let old = lock(&self.parts).take();
        if let Some(c) = core.take() {
            unsafe {
                if c.is_fs {
                    let _ = c.sc.SetFullscreenState(false, None); // a swap chain may not go away in fullscreen
                }
                c.ctx.ClearState();
                c.ctx.Flush(); // the old buffers are let go now, not some time later
            }
        }
        if let Some(p) = old
            && !p.wait.is_invalid()
        {
            let _ = unsafe { CloseHandle(p.wait) };
        }
        let (w, h) = (self.ctl.target.0.load(Acquire), self.ctl.target.1.load(Acquire));
        let new = Core::new(self.hwnd, w, h, self.waitable, self.ctl.clone())?;
        *lock(&self.parts) = Some(new.parts());
        *core = Some(new);
        drop(core);
        lock(&self.ctl.overlay).dirty = true;
        self.ctl.lost.store(false, Release);
        let lut = lock(&self.lut).clone();
        let _ = self.set_lut(lut.as_deref());
        Ok(())
    }

    /// The monitor the window is on (for display_clock); None while DXGI cannot tell
    pub fn output(self: &Arc<Self>) -> Box<dyn Fn() -> Option<IDXGIOutput> + Send> {
        let r = Arc::downgrade(self);
        Box::new(move || unsafe { r.upgrade()?.parts()?.sc.GetContainingOutput().ok() })
    }

    /// DXGI index of the adapter we render on, for DirectML (it counts adapters in EnumAdapters order)
    pub fn adapter_index(&self) -> i32 {
        let find = |p: Parts| -> Result<i32> {
            unsafe {
                let luid = p.dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid;
                Ok(gpu_info::list()?.iter().find(|g| g.luid == luid).map_or(0, |g| g.index as i32))
            }
        };
        self.parts().and_then(|p| find(p).ok()).unwrap_or(0)
    }

    /// Loads a .cube file (None or unreadable = no LUT). Any thread: the texture is made here, swapped in under the lock.
    pub fn set_lut(&self, path: Option<&Path>) -> anyhow::Result<()> {
        *lock(&self.lut) = path.map(Path::to_path_buf); // first: a rebuild that runs meanwhile takes it from there
        let cube = path.map(looks::Cube::load).transpose();
        let Some(p) = self.parts() else { return Ok(()) };
        let lut = match &cube {
            Ok(Some(c)) => Some(look::Lut::new(&p.dev, c)?),
            _ => None,
        };
        if let Some(c) = lock(&self.core).as_mut().filter(|c| c.dev == p.dev) {
            c.look.lut = lut;
        }
        cube.map(|_| ())
    }

    /// Number DXGI gave the last Present call (matches the frame statistics' PresentCount)
    pub fn last_present_count(&self) -> u32 {
        self.parts().and_then(|p| unsafe { p.sc.GetLastPresentCount() }.ok()).unwrap_or(0)
    }

    /// When the last present was really shown (DXGI frame statistics, QPC ms), if the driver reports it (flip model, not
    /// occluded)
    pub fn shown(&self) -> Option<(u32, f64)> {
        let mut st = DXGI_FRAME_STATISTICS::default();
        unsafe { self.parts()?.sc.GetFrameStatistics(&mut st).ok()? };
        (st.SyncQPCTime != 0).then(|| (st.PresentCount, pacer::to_ms(st.SyncQPCTime)))
    }

    fn wait_handle(&self) -> HANDLE {
        self.parts().map_or(HANDLE::default(), |p| p.wait)
    }

    pub fn waitable_on(&self) -> bool {
        !self.wait_handle().is_invalid()
    }

    /// Blocks until Windows can take another frame, at most ms. The time waited (0 when the option is off).
    pub fn wait_frame(&self, ms: u32) -> f64 {
        latency::wait_frame(self.wait_handle(), ms)
    }
}

impl Core {
    fn new(hwnd: HWND, w: i32, h: i32, waitable: bool, ctl: Arc<Controls>) -> anyhow::Result<Core> {
        unsafe {
            let factory: IDXGIFactory6 = CreateDXGIFactory1()?;
            // the real graphics card (any maker), not a software or virtual adapter (Meta, Parsec): see gpu_info
            let adapter = gpu_info::open(&factory)?;
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(
                &adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx),
            )?;
            let (dev, ctx) = (dev.context("no device")?, ctx.context("no context")?);
            let dxgi: IDXGIDevice1 = dev.cast()?;
            dxgi.SetMaximumFrameLatency(1)?;
            let _ = dxgi.SetGPUThreadPriority(7);

            let (sc, flags) = latency::create_swap_chain(&factory, &dev, hwnd, w, h, waitable)?;
            let (sc2, wait) = latency::init_waitable(&sc, flags);
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_PRINT_SCREEN)?;

            let chroma = |k: i32| format!("#define CHROMA_CR {k}\n{VIDEO_HLSL}");
            let (c0, c1) = (chroma(0), chroma(1));
            let sampler = |filter| {
                let d = D3D11_SAMPLER_DESC {
                    Filter: filter,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MinLOD: f32::MIN,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                };
                made(|o| dev.CreateSamplerState(&d, Some(o)))
            };
            let mut core = Core {
                ctl,
                vs: vs_shader(&dev, VIDEO_HLSL, "VS")?,
                ps_nv12: ps_shader(&dev, VIDEO_HLSL, "PS")?,
                ps_point: ps_shader(&dev, &c0, "PSYp")?,
                yuy_cubic: [ps_shader(&dev, &c0, "PSYc")?, ps_shader(&dev, &c1, "PSYc")?],
                yuy_linear: [ps_shader(&dev, &c0, "PSYl")?, ps_shader(&dev, &c1, "PSYl")?],
                point: sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?,
                linear: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
                rtv: None,
                bw: w,
                bh: h,
                is_fs: false,
                y_tex: None,
                uv_tex: None,
                srvs: [None, None],
                video: (0, 0, false),
                dn: Default::default(),
                fsr: None,
                cnn: Default::default(),
                look: Default::default(),
                over: Default::default(),
                score: Default::default(),
                test: Default::default(),
                ctx1: ctx.cast().ok(),
                fg: None,
                rgb: Default::default(),
                mid: Default::default(),
                cur: 0,
                rw: 0,
                rh: 0,
                last: Last::Nothing,
                last_present: 0.0,
                sc,
                sc2,
                flags,
                wait,
                dev,
                ctx,
            };
            core.make_rtv()?;
            Ok(core)
        }
    }

    fn parts(&self) -> Parts {
        Parts { dev: self.dev.clone(), sc: self.sc.clone(), wait: self.wait }
    }

    fn make_rtv(&mut self) -> Result<()> {
        unsafe {
            let bb: ID3D11Texture2D = self.sc.GetBuffer(0)?;
            self.rtv = Some(target_view(&self.dev, &bb)?);
        }
        Ok(())
    }

    fn back(&self) -> Rtv {
        self.rtv.clone().expect("back buffer")
    }

    fn textures(&mut self, f: &Frame) -> Result<()> {
        if self.y_tex.is_some() && self.video == (f.w, f.h, f.yuy2) {
            return Ok(());
        }
        self.srvs = [None, None];
        (self.y_tex, self.uv_tex) = (None, None);
        let y = if f.yuy2 {
            // Map + one copy: measured 1.0 -> 0.7 ms per frame vs UpdateSubresource
            let d = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DYNAMIC,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..tex_desc(DXGI_FORMAT_R8G8B8A8_UNORM, f.w / 2, f.h, SAMPLED)
            };
            texture(&self.dev, &d)?
        } else {
            let uv = texture(&self.dev, &tex_desc(DXGI_FORMAT_R8G8_UNORM, f.w / 2, f.h / 2, SAMPLED))?;
            self.srvs[1] = Some(view(&self.dev, &uv)?);
            self.uv_tex = Some(uv);
            texture(&self.dev, &tex_desc(DXGI_FORMAT_R8_UNORM, f.w, f.h, SAMPLED))?
        };
        self.srvs[0] = Some(view(&self.dev, &y)?);
        self.y_tex = Some(y);
        self.video = (f.w, f.h, f.yuy2);
        Ok(())
    }

    /// The frame into y_tex (uv_tex for NV12)
    fn upload(&self, f: &Frame) -> Result<()> {
        let y = self.y_tex.as_ref().expect("textures");
        unsafe {
            if let Some(uv) = &self.uv_tex {
                self.ctx.UpdateSubresource(y, 0, None, f.data.cast(), f.pitch as u32, 0);
                self.ctx.UpdateSubresource(uv, 0, None, f.data.add(f.pitch * f.h as usize).cast(), f.pitch as u32, 0);
                return Ok(());
            }
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(y, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            let (dst, row) = (m.pData.cast::<u8>(), m.RowPitch as usize);
            if row == f.pitch {
                std::ptr::copy_nonoverlapping(f.data, dst, row * f.h as usize);
            } else {
                for i in 0..f.h as usize {
                    std::ptr::copy_nonoverlapping(f.data.add(i * f.pitch), dst.add(i * row), row.min(f.pitch));
                }
            }
            self.ctx.Unmap(y, 0);
        }
        Ok(())
    }

    fn resize(&mut self) -> Result<()> {
        let (tw, th) = (self.ctl.target.0.load(Acquire), self.ctl.target.1.load(Acquire));
        let want_fs = self.ctl.exclusive.load(Acquire);
        if tw == self.bw && th == self.bh && want_fs == self.is_fs {
            return Ok(());
        }
        let r = unsafe {
            self.ctx.ClearState();
            self.rtv = None;
            let mut r = Ok(());
            if want_fs != self.is_fs {
                r = self.sc.SetFullscreenState(want_fs, None);
                if r.is_ok() {
                    self.is_fs = want_fs;
                }
            }
            r.and_then(|_| self.sc.ResizeBuffers(0, tw as u32, th as u32, DXGI_FORMAT_UNKNOWN, self.flags))
        };
        if r.is_ok() {
            (self.bw, self.bh) = (tw, th);
            if let Some(s) = &self.sc2 {
                let _ = unsafe { s.SetMaximumFrameLatency(1) }; // the latency setting is per buffer set, say it again
            }
        } else {
            self.ctl.exclusive.store(self.is_fs, Release); // driver refused: keep the current mode and keep drawing
        }
        self.make_rtv()
    }

    fn present(&self) {
        let vsync = self.ctl.vsync.load(Acquire);
        let (sync, flags) = if vsync { (1, DXGI_PRESENT(0)) } else { (0, DXGI_PRESENT_ALLOW_TEARING) };
        self.presented(unsafe { self.sc.Present(sync, flags) });
    }

    /// A present is where a lost device shows first
    fn presented(&self, r: windows::core::HRESULT) {
        if is_gone(r) {
            self.ctl.lost.store(true, Release);
        }
    }

    fn clear(&self, t: &Rtv) {
        unsafe { self.ctx.ClearRenderTargetView(t, &BLACK) };
    }

    /// No signal: a flip-model window that never presents is invisible, so show black
    pub fn black(&mut self) -> anyhow::Result<()> {
        self.last = Last::Nothing;
        self.last_present = pacer::now();
        self.ctl.redraw.store(false, Release);
        self.resize()?;
        self.clear(&self.back());
        self.draw_overlay()?;
        self.presented(unsafe { self.sc.Present(1, DXGI_PRESENT(0)) });
        Ok(())
    }

    /// The direct path: a captured frame straight to the screen
    pub fn draw(&mut self, f: &Frame) -> anyhow::Result<()> {
        self.last_present = pacer::now();
        self.ctl.redraw.store(false, Release);
        self.textures(f)?;
        self.last = Last::Direct { w: f.w, h: f.h, yuy2: f.yuy2 };
        self.resize()?;
        self.upload(f)?;
        self.denoise_frame(f.w, f.h, f.yuy2)?;
        latency::wait_frame(self.wait, 10);
        self.direct_blit(&self.back(), (self.bw, self.bh), (f.w, f.h), f.yuy2, self.scaler())?;
        self.draw_overlay()?;
        if lat_log::on() || lat_log::marker() {
            self.draw_marker(self.ctl.marker_seq.fetch_add(1, AcqRel) + 1);
        }
        self.present();
        Ok(())
    }

    fn scaler(&self) -> i32 {
        if self.ctl.original.load(Acquire) { 0 } else { self.ctl.scaler.load(Acquire) }
    }

    /// The uploaded frame scaled into the target (of size `to`), letterboxed. FSR, the learned scaler and the looks need
    /// RGB first: convert into the current real frame.
    fn direct_blit(&mut self, target: &Rtv, to: (i32, i32), from: (i32, i32), yuy2: bool, mode: i32) -> anyhow::Result<()> {
        let a = Area::fit(from.0, from.1, to.0, to.1);
        if (a.w, a.h) != to {
            self.clear(target);
        }
        if mode >= 3 || self.look_active() {
            self.fg_resources(from.0, from.1)?;
            self.to_rgb(yuy2);
            let src = self.rgb[self.cur].srv.clone().unwrap();
            return self.rgb_blit(target, a, &src, mode);
        }
        let cubic = self.ctl.chroma_cubic.load(Acquire) as usize;
        let ps = match (yuy2, mode) {
            (false, _) => &self.ps_nv12,
            (_, 1) => &self.ps_point,
            (_, 2) => &self.yuy_linear[cubic],
            _ => &self.yuy_cubic[cubic],
        };
        let luma = if mode == 1 { &self.point } else { &self.linear };
        // chroma is half-res: always filtered
        self.pass(target, a, ps, &self.src(), &[Some(luma.clone()), Some(self.linear.clone())], None);
        Ok(())
    }

    /// The uploaded frame converted to RGB at native size into the current real frame. Catmull-Rom at 1:1 is the identity
    /// for luma and interpolates the 4:2:2 chroma.
    fn to_rgb(&self, yuy2: bool) {
        let target = self.rgb[self.cur].rtv.clone().unwrap();
        self.convert(&target, yuy2, &self.src());
    }

    fn convert(&self, target: &Rtv, yuy2: bool, src: &[Option<Srv>]) {
        let ps = if yuy2 { &self.yuy_cubic[self.ctl.chroma_cubic.load(Acquire) as usize] } else { &self.ps_nv12 };
        self.pass(target, Area::full(self.rw, self.rh), ps, src, &self.linear2(), None);
    }

    fn linear2(&self) -> [Option<ID3D11SamplerState>; 2] {
        [Some(self.linear.clone()), Some(self.linear.clone())]
    }

    fn targets(&self, t: &[Option<Rtv>]) {
        unsafe { self.ctx.OMSetRenderTargets(Some(t), None) };
    }

    /// One full-screen triangle into an area of the target
    fn pass(
        &self, target: &Rtv, a: Area, ps: &Ps, inputs: &[Option<Srv>], samplers: &[Option<ID3D11SamplerState>],
        cb: Option<&ID3D11Buffer>,
    ) {
        self.targets(&[Some(target.clone())]);
        self.triangle(a, ps, inputs, samplers, cb);
    }

    /// The same into the targets already bound; inputs are unbound afterwards so the next pass may render into them
    fn triangle(
        &self, a: Area, ps: &Ps, inputs: &[Option<Srv>], samplers: &[Option<ID3D11SamplerState>], cb: Option<&ID3D11Buffer>,
    ) {
        const NONE: [Option<Srv>; 14] = [const { None }; 14];
        let v = D3D11_VIEWPORT {
            TopLeftX: a.x as f32,
            TopLeftY: a.y as f32,
            Width: a.w as f32,
            Height: a.h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        unsafe {
            self.ctx.RSSetViewports(Some(&[v]));
            self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(ps, None);
            self.ctx.PSSetShaderResources(0, Some(inputs));
            if !samplers.is_empty() {
                self.ctx.PSSetSamplers(0, Some(samplers));
            }
            if let Some(cb) = cb {
                self.ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
            }
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&NONE[..inputs.len()]));
        }
    }

    fn update<T: Copy>(&self, b: &ID3D11Buffer, data: &[T]) {
        unsafe { self.ctx.UpdateSubresource(b, 0, None, data.as_ptr().cast(), 0, 0) };
    }

    // ---------------- frame generation ----------------
    // Real frames are converted to RGB at native size (two textures: previous and current). The model gets both at half
    // size (960x544, 1080 rows padded to 1088) and returns flow + blend mask at that size; the in-between frame is warped
    // and blended here from the full-size frames, so only the motion estimate is half resolution, never the picture.

    /// Ring slot of the newest real frame
    pub fn cur_real(&self) -> usize {
        self.cur
    }
    /// And of the one before it (the pair the model sees)
    fn prev_real(&self) -> usize {
        (self.cur + RING - 1) % RING
    }

    fn fg(&self) -> &FgPasses {
        self.fg.as_ref().expect("frame generation resources")
    }

    fn fg_resources(&mut self, fw: i32, fh: i32) -> anyhow::Result<()> {
        if self.fg.is_none() {
            let d = tex_desc(DXGI_FORMAT_R16_FLOAT, HALF_W as i32, HALF_H as i32, SAMPLED | UNORDERED);
            let mask = texture(&self.dev, &d)?;
            let ps = |e| ps_shader(&self.dev, FG_HLSL, e);
            self.fg = Some(FgPasses {
                half: ps("PSHalf")?,
                mid: ps("PSMid")?,
                cubic: ps("PSSc")?,
                point: ps("PSSp")?,
                linear: ps("PSSl")?,
                cb: constants(&self.dev, 176)?,
                mask_srv: view(&self.dev, &mask)?,
                share: share::Share::new(&self.dev, &self.ctx, &mask)?,
            });
        }
        if self.rgb[0].tex.is_some() && (self.rw, self.rh) == (fw, fh) {
            return Ok(());
        }
        for i in 0..RING {
            self.rgb[i] = slot(&self.dev, RGB_FORMAT, fw, fh)?;
            self.mid[i] = slot(&self.dev, RGB_FORMAT, fw, fh)?;
        }
        (self.rw, self.rh) = (fw, fh);
        Ok(())
    }

    /// A new real frame: becomes "current" (the old current becomes "previous"), and its half-size RGBA copy lands in the
    /// newest of frame generation's input textures on the GPU, with the scene-cut difference against the other one
    pub fn new_frame(&mut self, f: &Frame, l: &mut FgLink) -> anyhow::Result<()> {
        self.textures(f)?;
        self.fg_resources(f.w, f.h)?;
        self.link(l)?;
        self.fg().share.wait(l.value)?; // GPU side: the model is done reading the texture we overwrite
        self.upload(f)?;
        self.denoise_frame(f.w, f.h, f.yuy2)?;
        self.cur = (self.cur + 1) % RING;
        self.to_rgb(f.yuy2);
        let fg = self.fg();
        let half = Area::full(HALF_W as i32, HALF_H as i32);
        let input = [self.rgb[self.cur].srv.clone()];
        self.pass(&fg.share.half_target(l.cur), half, &fg.half, &input, &self.linear2(), Some(&fg.cb));
        self.cut_sum(l.cur);
        l.value += 1;
        fg.share.signal(l.value)?;
        unsafe { self.ctx.Flush() }; // the model's queue waits for this signal
        Ok(())
    }

    /// Builds the in-between frame of (prev_real, cur_real) from the model's flow (fp16 x4) and mask (fp16) into in-between
    /// slot `slot`; the GPU waits for the model.
    /// retime: (the moment the model ran for, the moment wanted), done in the shader; None: the model's own moment.
    /// t: the frame's moment, which decides the nearest real frame for masked areas.
    pub fn interpolate(&mut self, l: &mut FgLink, steady: bool, slot: usize, retime: Option<(f32, f32)>, t: f32) -> Result<()> {
        self.unpack_mask(l.value)?;
        let (tb, tt) = retime.unwrap_or((0.5, 0.5));
        let mut c = [0f32; 44];
        let masks = lock(&self.ctl.masks).clone();
        let n = (masks.len() / 4).min(8);
        c[..8].copy_from_slice(&[
            self.rw as f32, self.rh as f32, steady as i32 as f32, 8.0 / 255.0, tt / tb, (1.0 - tt) / (1.0 - tb), tb, tt,
        ]);
        c[8] = n as f32;
        c[9] = t;
        c[12..12 + n * 4].copy_from_slice(&masks[..n * 4]);
        let fg = self.fg();
        self.update(&fg.cb, &c);
        let (prev, cur) = (self.rgb[self.prev_real()].srv.clone(), self.rgb[self.cur].srv.clone());
        let inputs = [prev, cur, fg.share.flow(), Some(fg.mask_srv.clone())];
        let target = self.mid[slot].rtv.clone().unwrap();
        self.pass(&target, Area::full(self.rw, self.rh), &fg.mid, &inputs, &self.linear2(), Some(&fg.cb));
        l.value += 1;
        fg.share.signal(l.value)?; // the next model run may overwrite flow and mask
        unsafe { self.ctx.Flush() };
        Ok(())
    }

    /// An RGB frame scaled into an area of the target like the direct path
    fn rgb_blit(&mut self, target: &Rtv, a: Area, src: &Srv, mode: i32) -> anyhow::Result<()> {
        // same look on real and generated frames, before any scaler
        let src = if self.look_active() { self.look_pass(src)? } else { src.clone() };
        match mode {
            3 => self.fsr(target, a, &src),
            4 => self.cnn(target, a, &src),
            _ => {
                let fg = self.fg();
                let ps = match mode {
                    1 => &fg.point,
                    2 => &fg.linear,
                    _ => &fg.cubic,
                };
                self.pass(target, a, ps, &[Some(src)], &self.linear2(), Some(&fg.cb));
                Ok(())
            }
        }
    }

    /// Paced presents in two steps: draw into the back buffer a little early (draw_image), then only flip at the exact time
    /// (a short call)
    pub fn flip(&mut self) {
        self.last_present = pacer::now();
        self.present();
    }

    /// Idle presenting: when no frame has been presented for idle_ms (no signal, the card stalled), show the last picture
    /// (or black) again with the current overlay and settings, so the window and its overlay stay alive.
    pub fn repaint(&mut self, idle_ms: f64) -> anyhow::Result<bool> {
        if pacer::now() - self.last_present < idle_ms {
            return Ok(false);
        }
        match self.last {
            Last::Direct { w, h, yuy2 } => {
                self.last_present = pacer::now();
                self.ctl.redraw.store(false, Release);
                self.resize()?;
                self.direct_blit(&self.back(), (self.bw, self.bh), (w, h), yuy2, self.scaler())?;
                self.draw_overlay()?;
                self.present();
            }
            Last::Image(i) => {
                self.draw_image(i)?;
                self.flip();
            }
            Last::Nothing => self.black()?,
        }
        Ok(true)
    }

    /// The idle presenter's turn. changes_only ("Skip repeated frames"): a still picture is presented again only for a
    /// redraw, once.
    pub fn idle(&mut self, changes_only: bool) -> anyhow::Result<bool> {
        Ok((!changes_only || self.ctl.redraw.load(Acquire)) && self.repaint(100.0)?)
    }

    /// Draws a ring image (0..RING-1 real, RING.. in-between) into the back buffer
    pub fn draw_image(&mut self, image: usize) -> anyhow::Result<()> {
        let s = if image < RING { &self.rgb[image] } else { &self.mid[image - RING] };
        let src = s.srv.clone().context("no frame yet")?;
        self.ctl.redraw.store(false, Release);
        self.last = Last::Image(image);
        self.resize()?;
        let a = Area::fit(self.rw, self.rh, self.bw, self.bh);
        let back = self.back();
        if a.w != self.bw || a.h != self.bh {
            self.clear(&back);
        }
        self.rgb_blit(&back, a, &src, self.scaler())?;
        self.draw_overlay()?;
        unsafe { self.ctx.Flush() }; // start the GPU on it now, so it is done by the time of the flip
        Ok(())
    }
}
