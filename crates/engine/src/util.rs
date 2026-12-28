//! Small helpers shared by the modules: lock without poisoning, clocks, log files, .NET-compatible random numbers.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use windows::Win32::Foundation::{HANDLE, SYSTEMTIME};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, CreateEventW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY,
    THREAD_PRIORITY_HIGHEST,
};
use windows::core::w;

/// A panic in one thread must not take the others down with a poisoned lock.
pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Moves a COM pointer or handle to another thread. Every use says why that is sound.
pub struct Sendable<T>(pub T);
unsafe impl<T> Send for Sendable<T> {}
unsafe impl<T> Sync for Sendable<T> {}
impl<T> Sendable<T> {
    /// Taking the value through a method makes a closure capture the wrapper, not the field.
    pub fn get(&self) -> &T {
        &self.0
    }
    pub fn into(self) -> T {
        self.0
    }
}

#[derive(Default)]
pub struct AtomicF32(AtomicU32);
impl AtomicF32 {
    pub const fn zero() -> Self {
        Self(AtomicU32::new(0))
    }
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Acquire))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Release);
    }
}

pub fn tick64() -> i64 {
    unsafe { GetTickCount64() as i64 }
}

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Capture and present threads: highest priority and the multimedia class scheduler's "Games" task.
pub fn boost_thread() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let mut idx = 0u32;
        let _ = AvSetMmThreadCharacteristicsW(w!("Games"), &mut idx);
    }
}

pub fn set_priority(p: THREAD_PRIORITY) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), p);
    }
}

/// Joins this thread to the multithreaded COM apartment (what every worker thread of the C# app was in).
pub fn mta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

pub fn auto_reset_event() -> HANDLE {
    unsafe { CreateEventW(None, false, false, None).unwrap_or_default() }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn from_wide(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

/// OrdinalIgnoreCase Contains
pub fn contains_ci(text: &str, part: &str) -> bool {
    text.to_uppercase().contains(&part.to_uppercase())
}

pub fn local_time() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

/// yyyy-MM-dd HH:mm:ss
pub fn date_time() -> String {
    let t = local_time();
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// HH:mm:ss
pub fn time() -> String {
    let t = local_time();
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

pub fn append(path: &Path, text: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(text.as_bytes());
    }
}

/// The folder of the running program: luts, models and the runtime DLLs sit next to it.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// A file shipped next to the program (or one folder up: cargo puts examples and tests in a subfolder of the profile).
pub fn shipped(name: &str) -> Option<PathBuf> {
    let dir = exe_dir();
    [Some(dir.join(name)), dir.parent().map(|d| d.join(name))].into_iter().flatten().find(|p| p.exists())
}

pub fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let man = bits & 0x7F_FFFF;
    if exp == 0xFF {
        return sign | 0x7C00 | if man != 0 { 0x200 | (man >> 13) as u16 } else { 0 };
    }
    let e = exp - 112;
    if e >= 31 {
        return sign | 0x7C00;
    }
    // round to nearest, ties to even; the carry runs into the exponent on its own
    let round = |v: u32, shift: u32| {
        let (q, rest, mid) = (v >> shift, v & ((1 << shift) - 1), 1 << (shift - 1));
        q + (rest > mid || (rest == mid && q & 1 == 1)) as u32
    };
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        return sign | round(man | 0x80_0000, (14 - e) as u32) as u16;
    }
    sign | round(((e as u32) << 23) | man, 13) as u16
}

/// System.Random with a seed (Knuth's subtractive generator): the self-tests make exactly the same noise as the C# ones.
pub struct Random {
    seed: [i32; 56],
    a: usize,
    b: usize,
}

impl Random {
    pub fn new(seed: i32) -> Self {
        let mut s = [0i32; 56];
        let mut mj = 161803398 - if seed == i32::MIN { i32::MAX } else { seed.abs() };
        s[55] = mj;
        let mut mk = 1;
        let mut ii = 0;
        for _ in 1..55 {
            ii += 21;
            if ii >= 55 {
                ii -= 55;
            }
            s[ii] = mk;
            mk = mj - mk;
            if mk < 0 {
                mk += i32::MAX;
            }
            mj = s[ii];
        }
        for _ in 1..5 {
            for i in 1..56 {
                let mut n = i + 30;
                if n >= 55 {
                    n -= 55;
                }
                s[i] = s[i].wrapping_sub(s[1 + n]);
                if s[i] < 0 {
                    s[i] += i32::MAX;
                }
            }
        }
        Self { seed: s, a: 0, b: 21 }
    }

    fn sample(&mut self) -> i32 {
        self.a = if self.a + 1 >= 56 { 1 } else { self.a + 1 };
        self.b = if self.b + 1 >= 56 { 1 } else { self.b + 1 };
        let mut r = self.seed[self.a].wrapping_sub(self.seed[self.b]);
        if r == i32::MAX {
            r -= 1;
        }
        if r < 0 {
            r += i32::MAX;
        }
        self.seed[self.a] = r;
        r
    }

    pub fn next_double(&mut self) -> f64 {
        self.sample() as f64 * (1.0 / i32::MAX as f64)
    }

    /// min..max, max excluded
    pub fn next(&mut self, min: i32, max: i32) -> i32 {
        (self.next_double() * (max - min) as f64) as i32 + min
    }
}

/// The value at position p of the sorted list, 0 when empty (the percentile every C# self-test uses).
pub fn pct(l: &[f64], p: f64) -> f64 {
    let mut a = l.to_vec();
    a.sort_by(f64::total_cmp);
    if a.is_empty() { 0.0 } else { a[(a.len() - 1).min((a.len() as f64 * p) as usize)] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_is_dotnet() {
        // new Random(7): Next(100) five times, from .NET
        let mut r = Random::new(7);
        let v: Vec<i32> = (0..5).map(|_| r.next(0, 100)).collect();
        assert_eq!(v, DOTNET_7);
    }

    const DOTNET_7: [i32; 5] = [38, 87, 66, 5, 36];

    #[test]
    fn half_floats() {
        for (v, h) in [(1.0, 0x3C00), (0.5, 0x3800), (0.2, 0x3266), (0.0, 0), (65504.0, 0x7BFF), (6e-8, 1), (-2.0, 0xC000), (1e9, 0x7C00)] {
            assert_eq!(half(v), h, "{v}");
        }
    }
}
