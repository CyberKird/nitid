//! Latency options of the swap chain (RendererLatency.cs): the waitable chain (A/B against the plain one) and the frame
//! marker for the 240 fps camera method. Both are off by default and then change nothing.

use super::*;
use windows::Win32::System::Threading::WaitForSingleObjectEx;

/// Waitable swap chain, maximum frame latency 1: the present thread waits on the handle before it draws a frame, so the
/// CPU never runs ahead of what Windows can take. The flag cannot be added to a chain that exists; a driver that refuses
/// it gets the plain chain.
pub unsafe fn create_swap_chain(
    factory: &IDXGIFactory6, dev: &ID3D11Device, hwnd: HWND, w: i32, h: i32, waitable: bool,
) -> Result<(IDXGISwapChain1, DXGI_SWAP_CHAIN_FLAG)> {
    let make = |flags: DXGI_SWAP_CHAIN_FLAG| {
        let d = DXGI_SWAP_CHAIN_DESC1 {
            Width: w as u32,
            Height: h as u32,
            Format: RGB_FORMAT,
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: flags.0 as u32,
            ..Default::default()
        };
        unsafe { factory.CreateSwapChainForHwnd(dev, hwnd, &d, None, None) }.map(|sc| (sc, flags))
    };
    let plain = DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING;
    if waitable && let Ok(r) = make(plain | DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT) {
        return Ok(r);
    }
    make(plain)
}

pub unsafe fn init_waitable(sc: &IDXGISwapChain1, flags: DXGI_SWAP_CHAIN_FLAG) -> (Option<IDXGISwapChain2>, HANDLE) {
    if flags == DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING {
        return (None, HANDLE::default());
    }
    let sc2: Option<IDXGISwapChain2> = sc.cast().ok();
    let ready = sc2.as_ref().filter(|s| unsafe { s.SetMaximumFrameLatency(1) }.is_ok());
    let h = ready.map(|s| unsafe { s.GetFrameLatencyWaitableObject() }).unwrap_or_default();
    (sc2, h)
}

pub fn wait_frame(h: HANDLE, ms: u32) -> f64 {
    if h.is_invalid() {
        return 0.0;
    }
    let t0 = pacer::now();
    unsafe { WaitForSingleObjectEx(h, ms, false) };
    pacer::now() - t0
}

impl Core {
    /// 16 squares in the top-left corner with the number of the frame being presented in binary (bit 15 first, white = 1),
    /// so a camera filming the screen can tie a picture to its row in latency.csv. Drawn last, over the stats text.
    pub fn draw_marker(&self, seq: i64) {
        let (Some(ctx), Some(rtv)) = (&self.ctx1, &self.rtv) else { return };
        if !lat_log::marker() {
            return;
        }
        for (ones, color) in [(true, [1.0; 4]), (false, BLACK)] {
            let r: Vec<RECT> = lat_log::marker_rects(seq, self.bw, self.bh, ones)
                .into_iter()
                .map(|(x, y, w, h)| RECT { left: x, top: y, right: x + w, bottom: y + h })
                .collect();
            if !r.is_empty() {
                unsafe { ctx.ClearView(rtv, &color, Some(&r)) };
            }
        }
    }
}
