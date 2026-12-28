//! ONNX Runtime 1.24 through its C API: only what the model needs. The function tables are arrays of pointers; the slots
//! are the positions in onnxruntime_c_api.h (OrtApi) and dml_provider_factory.h (OrtDmlApi) of 1.24, API version 24.
//! onnxruntime.dll and DirectML.dll are loaded by full path from the program's folder: Windows has its own, older copies
//! in System32.

use crate::util::{shipped, wide};
use anyhow::{Context, bail};
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Resource};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
use windows::core::{Interface, PCWSTR, s};

type Ptr = *mut c_void;
type Status = *mut c_void;
const VERSION: u32 = 24;

struct Api {
    ort: *const Ptr,
    dml: *const Ptr,
    env: Ptr,
}
// the tables are constant and the environment is thread-safe
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

/// Calls slot `n` of a table as `fn(types) -> OrtStatus*` and turns the status into a Result
macro_rules! call {
    ($table:expr, $n:literal, ($($t:ty),*), $($a:expr),*) => {{
        let f: unsafe extern "system" fn($($t),*) -> Status = std::mem::transmute(*$table.add($n));
        check(f($($a),*))
    }};
}
macro_rules! release {
    ($n:literal, $p:expr) => {{
        let f: unsafe extern "system" fn(Ptr) = std::mem::transmute(*api().ort.add($n));
        f($p)
    }};
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn api() -> &'static Api {
    API.get().and_then(|a| a.as_ref().ok()).expect("onnxruntime is loaded")
}

fn check(status: Status) -> anyhow::Result<()> {
    if status.is_null() {
        return Ok(());
    }
    unsafe { bail!("DirectML: {}", take_message(api().ort, status)) }
}

unsafe fn take_message(ort: *const Ptr, status: Status) -> String {
    unsafe {
        let message: unsafe extern "system" fn(Status) -> *const c_char = std::mem::transmute(*ort.add(2)); // GetErrorMessage
        let release: unsafe extern "system" fn(Status) = std::mem::transmute(*ort.add(93)); // ReleaseStatus
        let text = CStr::from_ptr(message(status)).to_string_lossy().into_owned();
        release(status);
        text
    }
}

fn load() -> anyhow::Result<Api> {
    let dll = |name: &str| unsafe {
        let path = shipped(name).with_context(|| format!("{name} is missing next to the program"))?;
        LoadLibraryExW(PCWSTR(wide(&path.to_string_lossy()).as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH).with_context(|| format!("could not load {name}"))
    };
    dll("DirectML.dll")?; // first: onnxruntime then finds this one by name
    let ort = dll("onnxruntime.dll")?;
    unsafe {
        let base = GetProcAddress(ort, s!("OrtGetApiBase")).context("not an ONNX Runtime")?;
        let base: unsafe extern "system" fn() -> *const Ptr = std::mem::transmute(base);
        let get_api: unsafe extern "system" fn(u32) -> *const Ptr = std::mem::transmute(*base());
        let ort = get_api(VERSION);
        if ort.is_null() {
            bail!("onnxruntime C API {VERSION} missing");
        }
        let ok = |s: Status| if s.is_null() { Ok(()) } else { Err(anyhow::anyhow!("{}", take_message(ort, s))) };
        let mut dml: *const c_void = null();
        let get: unsafe extern "system" fn(*const c_char, u32, *mut *const c_void) -> Status = std::mem::transmute(*ort.add(195)); // GetExecutionProviderApi
        ok(get(c"DML".as_ptr(), VERSION, &mut dml))?;
        let mut env = null_mut();
        let create: unsafe extern "system" fn(i32, *const c_char, *mut Ptr) -> Status = std::mem::transmute(*ort.add(3)); // CreateEnv
        ok(create(2, c"Nitid".as_ptr(), &mut env))?; // 2 = warnings
        Ok(Api { ort, dml: dml.cast(), env })
    }
}

pub struct Options(Ptr);

impl Options {
    /// Sequential, all optimizations, no memory pattern (DirectML asks for both), on the DXGI adapter `adapter`
    pub fn directml(adapter: i32) -> anyhow::Result<Options> {
        API.get_or_init(|| load().map_err(|e| format!("{e:#}"))).as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
        let a = api();
        unsafe {
            let mut o = null_mut();
            call!(a.ort, 10, (*mut Ptr), &mut o)?; // CreateSessionOptions
            let o = Options(o);
            call!(a.ort, 17, (Ptr), o.0)?; // DisableMemPattern
            call!(a.ort, 13, (Ptr, i32), o.0, 0)?; // SetSessionExecutionMode: sequential
            call!(a.ort, 23, (Ptr, i32), o.0, 99)?; // SetSessionGraphOptimizationLevel: all
            call!(a.dml, 0, (Ptr, i32), o.0, adapter)?; // SessionOptionsAppendExecutionProvider_DML
            Ok(o)
        }
    }

    /// ONNX Runtime's own D3D12 queue for these options
    pub fn queue(&self) -> anyhow::Result<ID3D12CommandQueue> {
        unsafe {
            let mut q = null_mut();
            call!(api().dml, 7, (Ptr, *mut Ptr), self.0, &mut q)?; // GetDMLCommandQueue
            // a reference of our own: at worst one is left over at exit, never one too few
            ID3D12CommandQueue::from_raw_borrowed(&q).cloned().context("DirectML gave no command queue")
        }
    }
}
impl Drop for Options {
    fn drop(&mut self) {
        unsafe { release!(100, self.0) }
    }
}

/// A D3D12 buffer wrapped as a DirectML allocation
pub struct Allocation(Ptr);
impl Allocation {
    pub fn new(r: &ID3D12Resource) -> anyhow::Result<Allocation> {
        let mut p = null_mut();
        unsafe { call!(api().dml, 2, (Ptr, *mut Ptr), r.as_raw(), &mut p)? }; // CreateGPUAllocationFromD3DResource
        Ok(Allocation(p))
    }
}
impl Drop for Allocation {
    fn drop(&mut self) {
        let _ = unsafe { call!(api().dml, 3, (Ptr), self.0) }; // FreeGPUAllocation
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    U8 = 2,
    F16 = 10,
}

pub struct Value(Ptr);
impl Value {
    unsafe fn new(memory: Ptr, data: Ptr, bytes: usize, shape: &[i64], kind: Kind) -> anyhow::Result<Value> {
        let mut v = null_mut();
        unsafe {
            // CreateTensorWithDataAsOrtValue
            let r = call!(api().ort, 49, (Ptr, Ptr, usize, *const i64, usize, i32, *mut Ptr), memory, data, bytes, shape.as_ptr(), shape.len(), kind as i32, &mut v);
            release!(94, memory); // MemoryInfo
            r?;
        }
        Ok(Value(v))
    }

    /// A tensor on the GPU. The allocation must outlive it.
    pub fn on_gpu(a: &Allocation, bytes: usize, shape: &[i64], kind: Kind) -> anyhow::Result<Value> {
        unsafe {
            let mut m = null_mut();
            // CreateMemoryInfo("DML", device allocator, device 0, default memory)
            call!(api().ort, 68, (*const c_char, i32, i32, i32, *mut Ptr), c"DML".as_ptr(), 0, 0, 0, &mut m)?;
            Self::new(m, a.0, bytes, shape, kind)
        }
    }

    /// A tensor in ordinary memory. `data` must stay where it is and outlive it.
    pub unsafe fn on_cpu(data: Ptr, bytes: usize, shape: &[i64], kind: Kind) -> anyhow::Result<Value> {
        unsafe {
            let mut m = null_mut();
            call!(api().ort, 69, (i32, i32, *mut Ptr), 0, 0, &mut m)?; // CreateCpuMemoryInfo(device allocator, default)
            Self::new(m, data, bytes, shape, kind)
        }
    }
}
impl Drop for Value {
    fn drop(&mut self) {
        unsafe { release!(96, self.0) }
    }
}

pub struct Binding(Ptr);
impl Binding {
    pub fn input(&self, name: &CStr, v: &Value) -> anyhow::Result<()> {
        unsafe { call!(api().ort, 136, (Ptr, *const c_char, Ptr), self.0, name.as_ptr(), v.0) }
    }
    pub fn output(&self, name: &CStr, v: &Value) -> anyhow::Result<()> {
        unsafe { call!(api().ort, 137, (Ptr, *const c_char, Ptr), self.0, name.as_ptr(), v.0) }
    }
}
impl Drop for Binding {
    fn drop(&mut self) {
        unsafe { release!(135, self.0) }
    }
}

pub struct Session {
    session: Ptr,
    run: Ptr,
}
impl Session {
    pub fn new(model: &Path, o: &Options) -> anyhow::Result<Session> {
        let path = wide(&model.to_string_lossy());
        unsafe {
            let (mut session, mut run) = (null_mut(), null_mut());
            call!(api().ort, 39, (*mut Ptr), &mut run)?; // CreateRunOptions
            let r = call!(api().ort, 7, (Ptr, *const u16, Ptr, *mut Ptr), api().env, path.as_ptr(), o.0, &mut session); // CreateSession
            let s = Session { session, run };
            r.map(|_| s)
        }
    }
    pub fn binding(&self) -> anyhow::Result<Binding> {
        let mut b = null_mut();
        unsafe { call!(api().ort, 134, (Ptr, *mut Ptr), self.session, &mut b)? }; // CreateIoBinding
        Ok(Binding(b))
    }
    pub fn run(&self, b: &Binding) -> anyhow::Result<()> {
        unsafe { call!(api().ort, 133, (Ptr, Ptr, Ptr), self.session, self.run, b.0) } // RunWithBinding
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                release!(95, self.session);
            }
            release!(97, self.run);
        }
    }
}
