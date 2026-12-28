//! GPU plumbing between the renderer (D3D11) and the model (DirectML on ONNX Runtime's D3D12 queue), FgShare.cs. Nothing
//! goes through the CPU. The model's tensors are D3D12 buffers wrapped as DirectML allocations. The renderer cannot open
//! shared buffers (the driver refuses, both ways) and only opens shared RGBA textures, so the hand-off goes through shared
//! textures and two command lists recorded once and replayed on ORT's queue: half frame textures -> input tensors before
//! the model, flow + mask tensors -> textures after it. Byte-exact copies: the uint8 tensor is the RGBA8 texture's bytes,
//! flow is one fp16 RGBA texel per pixel, and the fp16 mask is packed 4 values per RGBA16F texel (480x272, rows stay
//! 256-byte aligned), unpacked by the renderer. One shared fence orders the two APIs on the GPU (FgLink::value).

use super::link::FgLink;
use super::ort::{Allocation, Kind, Value};
use crate::render::{HALF_H, HALF_W};
use crate::util::auto_reset_event;
use anyhow::Context;
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{Interface, PCWSTR};

const W: u32 = HALF_W;
const H: u32 = HALF_H;

struct Tensor {
    bytes: u32,
    shape: [i64; 4],
    kind: Kind,
    format: DXGI_FORMAT,
    tex: (u32, u32),
}

/// in0, in1, flow, mask
const TENSORS: [Tensor; 4] = {
    const fn t(bytes: u32, last: i64, kind: Kind, format: DXGI_FORMAT, tex: (u32, u32)) -> Tensor {
        Tensor { bytes, shape: [1, H as i64, W as i64, last], kind, format, tex }
    }
    [
        t(W * H * 4, 4, Kind::U8, DXGI_FORMAT_R8G8B8A8_UNORM, (W, H)),
        t(W * H * 4, 4, Kind::U8, DXGI_FORMAT_R8G8B8A8_UNORM, (W, H)),
        t(W * H * 8, 4, Kind::F16, DXGI_FORMAT_R16G16B16A16_FLOAT, (W, H)),
        t(W * H * 2, 1, Kind::F16, DXGI_FORMAT_R16G16B16A16_FLOAT, (W / 2, H / 2)),
    ]
};

pub struct FgShare {
    // the order matters when this goes away: tensors, then their allocations, then the buffers
    pub values: Vec<Value>,
    _allocations: Vec<Allocation>,
    _buffers: Vec<ID3D12Resource>,
    _textures: Vec<ID3D12Resource>,
    to_model: ID3D12CommandList,
    from_model: ID3D12CommandList,
    _alloc: ID3D12CommandAllocator,
    fence: ID3D12Fence,
    queue: ID3D12CommandQueue,
    pub link: FgLink,
}

fn resource(dev: &ID3D12Device, heap: D3D12_HEAP_FLAGS, d: D3D12_RESOURCE_DESC) -> anyhow::Result<ID3D12Resource> {
    let place = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, CreationNodeMask: 1, VisibleNodeMask: 1, ..Default::default() };
    let mut r = None;
    unsafe { dev.CreateCommittedResource(&place, heap, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut r)? };
    r.context("no resource")
}

fn barrier(l: &ID3D12GraphicsCommandList, r: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) {
    let b = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: borrowed(r),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    unsafe { l.ResourceBarrier(&[b]) };
}

/// The same pointer without a reference of its own: these structs are only read during the call
fn borrowed(r: &ID3D12Resource) -> ManuallyDrop<Option<ID3D12Resource>> {
    unsafe { std::mem::transmute_copy(r) }
}

fn copy(l: &ID3D12GraphicsCommandList, t: &Tensor, buf: &ID3D12Resource, tex: &ID3D12Resource, to_model: bool) {
    let state = if to_model { D3D12_RESOURCE_STATE_COPY_SOURCE } else { D3D12_RESOURCE_STATE_COPY_DEST };
    let footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: t.format, Width: t.tex.0, Height: t.tex.1, Depth: 1, RowPitch: t.bytes / t.tex.1 };
    let in_buf = D3D12_TEXTURE_COPY_LOCATION {
        pResource: borrowed(buf),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: 0, Footprint: footprint } },
    };
    let in_tex = D3D12_TEXTURE_COPY_LOCATION {
        pResource: borrowed(tex),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    barrier(l, tex, D3D12_RESOURCE_STATE_COMMON, state);
    let (dst, src) = if to_model { (&in_buf, &in_tex) } else { (&in_tex, &in_buf) };
    unsafe { l.CopyTextureRegion(dst, 0, 0, 0, src, None) };
    barrier(l, tex, state, D3D12_RESOURCE_STATE_COMMON); // the renderer expects COMMON
}

impl FgShare {
    pub fn new(queue: ID3D12CommandQueue) -> anyhow::Result<FgShare> {
        unsafe {
            let mut dev: Option<ID3D12Device> = None;
            queue.GetDevice(&mut dev)?;
            let dev = dev.context("no D3D12 device")?;
            let desc = |dim, w: u64, h, format, layout, flags| D3D12_RESOURCE_DESC {
                Dimension: dim,
                Width: w,
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: layout,
                Flags: flags,
                ..Default::default()
            };
            let (mut buffers, mut textures, mut allocations, mut values) = (vec![], vec![], vec![], vec![]);
            let mut handles = [HANDLE::default(); 5];
            for (t, h) in TENSORS.iter().zip(&mut handles) {
                let b = resource(&dev, D3D12_HEAP_FLAG_NONE, desc(
                    D3D12_RESOURCE_DIMENSION_BUFFER, t.bytes as u64, 1, DXGI_FORMAT_UNKNOWN, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ))?;
                let a = Allocation::new(&b)?;
                values.push(Value::on_gpu(&a, t.bytes as usize, &t.shape, t.kind)?);
                // shared textures need ALLOW_RENDER_TARGET for the renderer to open them
                let tex = resource(&dev, D3D12_HEAP_FLAG_SHARED, desc(
                    D3D12_RESOURCE_DIMENSION_TEXTURE2D, t.tex.0 as u64, t.tex.1, t.format, D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                ))?;
                *h = dev.CreateSharedHandle(&tex, None, GENERIC_ALL.0, PCWSTR::null())?;
                buffers.push(b);
                allocations.push(a);
                textures.push(tex);
            }
            let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
            handles[4] = dev.CreateSharedHandle(&fence, None, GENERIC_ALL.0, PCWSTR::null())?;

            let kind = queue.GetDesc().Type;
            let alloc: ID3D12CommandAllocator = dev.CreateCommandAllocator(kind)?;
            let list = |range: std::ops::Range<usize>, to_model| -> anyhow::Result<ID3D12CommandList> {
                let l: ID3D12GraphicsCommandList = dev.CreateCommandList(0, kind, &alloc, None)?;
                for i in range {
                    copy(&l, &TENSORS[i], &buffers[i], &textures[i], to_model);
                }
                l.Close()?;
                Ok(l.cast()?)
            };
            Ok(FgShare {
                to_model: list(0..2, true)?,
                from_model: list(2..4, false)?,
                values,
                _allocations: allocations,
                _buffers: buffers,
                _textures: textures,
                _alloc: alloc,
                fence,
                queue,
                link: FgLink::new(handles),
            })
        }
    }

    /// --enginetest: what a driver reset does to the model's device
    pub fn remove_device(&self) -> anyhow::Result<()> {
        let mut dev: Option<ID3D12Device5> = None;
        unsafe {
            self.queue.GetDevice(&mut dev)?;
            dev.context("no D3D12 device")?.RemoveDevice();
        }
        Ok(())
    }

    /// Before each model run, on the model's queue: wait for the renderer, copy both half frames in. Buffers are promoted
    /// from and decay to COMMON implicitly.
    pub fn before_run(&self) -> windows::core::Result<()> {
        unsafe {
            self.queue.Wait(&self.fence, self.link.value)?;
            self.queue.ExecuteCommandLists(&[Some(self.to_model.clone())]);
        }
        Ok(())
    }

    /// Afterwards: copy flow + mask out and signal the renderer
    pub fn after_run(&mut self) -> windows::core::Result<()> {
        self.link.value += 1;
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(self.from_model.clone())]);
            self.queue.Signal(&self.fence, self.link.value)
        }
    }
}

impl Drop for FgShare {
    fn drop(&mut self) {
        // let queued GPU work finish before anything goes away
        let done = auto_reset_event();
        unsafe {
            if self.fence.SetEventOnCompletion(self.link.value, done).is_ok() && WaitForSingleObject(done, 1000) != WAIT_OBJECT_0 {
                // the renderer's device was lost before it signalled: let the model's queue go on, or it never ends
                let _ = self.fence.Signal(self.link.value);
                WaitForSingleObject(done, 1000);
            }
            let _ = CloseHandle(done);
        }
    }
}
