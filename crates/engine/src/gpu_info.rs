//! Finds the graphics card at start-up, whatever its maker (GpuInfo.cs): the renderer (D3D11) and frame generation
//! (DirectML) both run on it. Nothing to set up. --gpu <part of the name> picks another one on a PC with several.

use crate::util::{contains_ci, from_wide, lock};
use std::sync::Mutex;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Unknown,
    Nvidia,
    Amd,
    Intel,
}

/// One graphics adapter as DXGI reports it
#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub index: u32,
    pub name: String,
    pub vendor: GpuVendor,
    pub vram_bytes: u64,
    pub software: bool,
    pub luid: LUID,
}

impl GpuInfo {
    pub fn vendor_name(&self) -> &'static str {
        match self.vendor {
            GpuVendor::Nvidia => "NVIDIA",
            GpuVendor::Amd => "AMD",
            GpuVendor::Intel => "Intel",
            GpuVendor::Unknown => "unknown vendor",
        }
    }
    pub fn label(&self) -> String {
        if self.vram_bytes == 0 {
            return self.name.clone();
        }
        let gb = format!("{:.1}", self.vram_bytes as f64 / 1073741824.0);
        format!("{} ({} GB)", self.name, gb.trim_end_matches('0').trim_end_matches('.'))
    }
    /// A real graphics card: not Microsoft's software renderer and not a virtual display adapter without video memory
    pub fn usable(&self) -> bool {
        !self.software && self.vram_bytes >= 256 * 1024 * 1024
    }
}

static WANTED: Mutex<String> = Mutex::new(String::new());
static CURRENT: Mutex<Option<GpuInfo>> = Mutex::new(None);

pub fn set_wanted(name: &str) {
    *lock(&WANTED) = name.to_string();
}

/// The adapter the renderer runs on, once it exists
pub fn current() -> Option<GpuInfo> {
    lock(&CURRENT).clone()
}

pub fn list() -> windows::core::Result<Vec<GpuInfo>> {
    unsafe { list_of(&CreateDXGIFactory1::<IDXGIFactory1>()?) }
}

fn list_of(f: &IDXGIFactory1) -> windows::core::Result<Vec<GpuInfo>> {
    let mut all = Vec::new();
    unsafe {
        for i in 0.. {
            let Ok(a) = f.EnumAdapters1(i) else { break };
            let d = a.GetDesc1()?;
            all.push(GpuInfo {
                index: i,
                name: from_wide(&d.Description).trim_end().to_string(),
                vendor: match d.VendorId {
                    0x10DE => GpuVendor::Nvidia,
                    0x1002 | 0x1022 => GpuVendor::Amd,
                    0x8086 | 0x8087 => GpuVendor::Intel,
                    _ => GpuVendor::Unknown,
                },
                vram_bytes: d.DedicatedVideoMemory as u64,
                software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
                luid: d.AdapterLuid,
            });
        }
    }
    Ok(all)
}

/// The adapter to render on: the one asked for with --gpu, else the one Windows calls high performance (the discrete card
/// on a laptop that also has an integrated one), unless that is a software or virtual adapter; then the real card with
/// most video memory.
pub fn open(factory: &IDXGIFactory6) -> anyhow::Result<IDXGIAdapter1> {
    use windows::core::Interface;
    let all = list_of(&factory.cast()?)?;
    let wanted = lock(&WANTED).clone();
    let mut pick = None;
    if !wanted.is_empty() {
        pick = all.iter().find(|g| g.usable() && contains_ci(&g.name, &wanted));
    }
    if pick.is_none()
        && let Ok(pref) = unsafe { factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) }
    {
        let luid = unsafe { pref.GetDesc1()?.AdapterLuid };
        pick = all.iter().find(|g| g.usable() && g.luid == luid);
    }
    let pick = pick
        .or_else(|| all.iter().filter(|g| g.usable()).rev().max_by_key(|g| g.vram_bytes)) // rev: the first of equals
        .or(all.first())
        .ok_or_else(|| anyhow::anyhow!("No graphics adapter found."))?;
    *lock(&CURRENT) = Some(pick.clone());
    Ok(unsafe { factory.EnumAdapters1(pick.index)? })
}
