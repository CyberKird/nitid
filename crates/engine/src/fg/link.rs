//! What the renderer needs from frame generation (FgLink in FgShare.cs).

use crate::util::Sendable;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE};

/// NT handles of the shared textures (half0, half1, flow, packed mask) and the fence, which half texture is newest, and
/// the last fence value signalled by either side. Each side waits on the GPU for `value` before touching the shared
/// textures and signals value + 1 when done, so D3D11 and D3D12 use them strictly in turn.
pub struct FgLink {
    handles: Sendable<[HANDLE; 5]>,
    pub id: u64,
    /// the newest half frame: half(cur)
    pub cur: usize,
    pub value: u64,
}

impl FgLink {
    pub fn new(handles: [HANDLE; 5]) -> FgLink {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        FgLink { handles: Sendable(handles), id: NEXT.fetch_add(1, Ordering::Relaxed), cur: 0, value: 0 }
    }
    pub fn half(&self, k: usize) -> HANDLE {
        self.handles.get()[k]
    }
    pub fn flow(&self) -> HANDLE {
        self.handles.get()[2]
    }
    pub fn mask(&self) -> HANDLE {
        self.handles.get()[3]
    }
    pub fn fence(&self) -> HANDLE {
        self.handles.get()[4]
    }
}

impl Drop for FgLink {
    fn drop(&mut self) {
        for h in *self.handles.get() {
            let _ = unsafe { CloseHandle(h) };
        }
    }
}
