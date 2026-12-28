//! The few Win32 calls GPUI has no API for: physical placement of windows, ownership, monitors, the graphics card's
//! name, the single instance. Calls that move or show a window send messages back into GPUI, so they must run in a
//! spawned task, never inside an App update.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PWSTR, w};

/// Every window is placed far off the screens and never takes the focus (--settingspreview and the self-test)
pub static OFFSCREEN: AtomicBool = AtomicBool::new(false);
/// Height of the made-up monitor those windows think they are on
pub static OFFSCREEN_HEIGHT: AtomicI32 = AtomicI32::new(6000);
pub fn offscreen() -> bool {
    OFFSCREEN.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rc {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rc {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

fn rc(r: RECT) -> Rc {
    Rc { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
}

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

pub fn hwnd_of(window: &gpui::Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

pub struct Monitor {
    pub device: String,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

/// All monitors, in the order Windows lists them
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let out = unsafe { &mut *(out.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
            let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let r = rc(info.monitorInfo.rcMonitor);
            out.push(Monitor { device: String::from_utf16_lossy(&info.szDevice[..end]), w: r.w, h: r.h, primary: info.monitorInfo.dwFlags & 1 != 0 });
        }
        true.into()
    }
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Work area and scale (1 = 96 dpi) of the monitor at a point
pub fn screen_at(x: i32, y: i32) -> (Rc, f32) {
    if offscreen() {
        return (Rc { x: -30000, y: -30000, w: 10000, h: OFFSCREEN_HEIGHT.load(Ordering::Relaxed) }, 1.0);
    }
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut info);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (rc(info.rcWork), dx as f32 / 96.0)
    }
}

pub fn bounds(h: isize) -> Option<Rc> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd(h), &mut r) }.ok()?;
    Some(rc(r))
}

pub fn client_origin(h: isize) -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = ClientToScreen(hwnd(h), &mut p);
    }
    (p.x, p.y)
}

pub fn minimized(h: isize) -> bool {
    unsafe { IsIconic(hwnd(h)) }.as_bool()
}

pub fn visible(h: isize) -> bool {
    unsafe { IsWindowVisible(hwnd(h)) }.as_bool()
}

/// Client size to window size, for the window's own style and monitor
pub fn outer_size(h: isize, w: i32, height: i32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: w, bottom: height };
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd(h), GWL_STYLE) as u32);
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd(h), GWL_EXSTYLE) as u32);
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, ex, GetDpiForWindow(hwnd(h)));
    }
    (r.right - r.left, r.bottom - r.top)
}

pub fn place(h: isize, r: Rc) {
    unsafe {
        let _ = SetWindowPos(hwnd(h), None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub fn move_to(h: isize, x: i32, y: i32) {
    unsafe {
        let _ = SetWindowPos(hwnd(h), None, x, y, 0, 0, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE);
    }
}

pub fn show(h: isize, activate: bool) {
    unsafe {
        let _ = ShowWindow(hwnd(h), if activate && !offscreen() { SW_SHOW } else { SW_SHOWNA });
    }
    if activate {
        focus(h);
    }
}

pub fn focus(h: isize) {
    if h != 0 && !offscreen() {
        unsafe {
            let _ = SetForegroundWindow(hwnd(h));
        }
    }
}

pub fn hide(h: isize) {
    unsafe {
        let _ = ShowWindow(hwnd(h), SW_HIDE);
    }
}

/// How long the pointer rests on a submenu before it opens, as set in Windows
pub fn menu_delay() -> u64 {
    let mut ms = 400u32;
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETMENUSHOWDELAY, 0, Some(&mut ms as *mut u32 as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    ms.min(1000) as u64
}

/// Owner window: stays above it, closes and minimizes with it, and has no taskbar button of its own
pub fn set_owner(h: isize, owner: isize) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd(h), GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd(h), GWL_EXSTYLE, ex & !(WS_EX_APPWINDOW.0 as isize));
        SetWindowLongPtrW(hwnd(h), GWLP_HWNDPARENT, owner);
    }
}

/// A menu or list: no frame, not in Alt+Tab. `passive`: clicks on it leave the focus where it is.
pub fn make_popup(h: isize, passive: bool) {
    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        unsafe { DefSubclassProc(h, msg, w, l) }
    }
    unsafe {
        SetWindowLongPtrW(hwnd(h), GWL_STYLE, (WS_POPUP | WS_CLIPSIBLINGS).0 as isize);
        let ex = if passive { WS_EX_NOACTIVATE.0 } else { 0 };
        let old = GetWindowLongPtrW(hwnd(h), GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd(h), GWL_EXSTYLE, old & !(WS_EX_WINDOWEDGE.0 as isize) | ex as isize);
        let _ = SetWindowPos(hwnd(h), None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        if passive {
            let _ = SetWindowSubclass(hwnd(h), Some(proc), 1, 0);
        }
    }
}

fn dwm(h: isize, attr: DWMWINDOWATTRIBUTE, value: u32) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd(h), attr, &value as *const u32 as *const _, 4);
    }
}

fn colorref(rgb: u32) -> u32 {
    (rgb >> 16) & 0xff | rgb & 0xff00 | (rgb & 0xff) << 16
}

/// Title bar in the window's own colours (Windows 11; older builds ignore it)
pub fn title_bar(h: isize, back: u32, text: u32, border: u32) {
    dwm(h, DWMWA_USE_IMMERSIVE_DARK_MODE, 0);
    dwm(h, DWMWA_CAPTION_COLOR, colorref(back));
    dwm(h, DWMWA_TEXT_COLOR, colorref(text));
    dwm(h, DWMWA_BORDER_COLOR, colorref(border));
}

/// Popups have square corners, like the fields of the settings window
pub fn popup_corners(h: isize, border: u32) {
    dwm(h, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32);
    dwm(h, DWMWA_BORDER_COLOR, colorref(border));
}

/// Whole-window opacity, for the short fade when the settings window opens; None ends it
pub fn opacity(h: isize, alpha: Option<f32>) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd(h), GWL_EXSTYLE);
        match alpha {
            Some(a) => {
                SetWindowLongPtrW(hwnd(h), GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
                let _ = SetLayeredWindowAttributes(hwnd(h), COLORREF(0), (a.clamp(0.0, 1.0) * 255.0) as u8, LWA_ALPHA);
            }
            None => {
                SetWindowLongPtrW(hwnd(h), GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as isize));
            }
        }
    }
}

/// The process runs at high priority with a 1 ms timer, like the C# app: this is a live picture
pub fn realtime_process() {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        windows::Win32::Media::timeBeginPeriod(1);
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(p);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(path.rsplit('\\').next()?.to_lowercase())
    }
}

/// One preview at a time: a second copy cannot open the capture card. The mutex name is the one the C# app uses, so the
/// two never run together. A second start brings the running window to the front.
pub fn claim_single_instance() -> bool {
    unsafe {
        // the handle is kept open on purpose until the process ends
        let made = CreateMutexW(None, true, w!(r"Local\Nitid.SingleInstance"));
        if made.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        unsafe extern "system" fn each(h: HWND, me: LPARAM) -> BOOL {
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
                if pid != me.0 as u32 && !owned && IsWindowVisible(h).as_bool() && process_name(pid) == process_name(me.0 as u32) {
                    let _ = ShowWindow(h, SW_RESTORE);
                    let _ = SetForegroundWindow(h);
                    return false.into(); // one main window is enough
                }
            }
            true.into()
        }
        let _ = EnumWindows(Some(each), LPARAM(GetCurrentProcessId() as isize));
        false
    }
}

pub fn error_box(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("Nitid"), MB_OK | MB_ICONERROR);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    pub label: String,
    pub vendor: &'static str,
}

/// The graphics card the engine renders on, by the same rule (GpuInfo.cs): the one asked for with --gpu, else the one
/// Windows calls high performance, else the real card with the most video memory.
pub fn gpu(wanted: Option<&str>) -> Option<Gpu> {
    struct Card {
        name: String,
        vendor: u32,
        vram: u64,
        software: bool,
        luid: (u32, i32),
    }
    let card = |a: &IDXGIAdapter1| unsafe {
        a.GetDesc1().ok().map(|d| Card {
            name: String::from_utf16_lossy(&d.Description).trim_end_matches(['\0', ' ']).to_string(),
            vendor: d.VendorId,
            vram: d.DedicatedVideoMemory as u64,
            software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
            luid: (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart),
        })
    };
    unsafe {
        let f: IDXGIFactory6 = CreateDXGIFactory1().ok()?;
        let all: Vec<Card> = (0..).map_while(|i| f.EnumAdapters1(i).ok()).filter_map(|a| card(&a)).collect();
        let usable = |c: &&Card| !c.software && c.vram >= 256 << 20;
        let by_name = wanted.filter(|w| !w.is_empty()).and_then(|w| all.iter().filter(usable).find(|c| c.name.to_lowercase().contains(&w.to_lowercase())));
        let fast = || {
            let a: IDXGIAdapter1 = f.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok()?;
            let luid = card(&a)?.luid;
            all.iter().filter(usable).find(|c| c.luid == luid)
        };
        let pick = by_name.or_else(fast).or_else(|| all.iter().filter(usable).max_by_key(|c| c.vram)).or(all.first())?;
        let label = if pick.vram > 0 {
            let gb = format!("{:.1}", pick.vram as f64 / (1u64 << 30) as f64);
            format!("{} ({} GB)", pick.name, gb.trim_end_matches(".0"))
        } else {
            pick.name.clone()
        };
        let vendor = match pick.vendor {
            0x10DE => "NVIDIA",
            0x1002 | 0x1022 => "AMD",
            0x8086 | 0x8087 => "Intel",
            _ => "unknown vendor",
        };
        Some(Gpu { label, vendor })
    }
}

/// The window as it looks on screen, also when it is off every screen: (width, height, RGBA)
pub fn snapshot(h: isize) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    let r = bounds(h)?;
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: r.w,
            biHeight: -r.h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(dc, bmp.into());
        let ok = PrintWindow(hwnd(h), dc, PRINT_WINDOW_FLAGS(2)).as_bool(); // PW_RENDERFULLCONTENT
        let _ = GdiFlush();
        let mut px = std::slice::from_raw_parts(bits as *const u8, (r.w * r.h * 4) as usize).to_vec();
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        ok.then_some((r.w as u32, r.h as u32, px))
    }
}

/// Mouse and keyboard messages straight to one of our own windows, so tests never touch the user's pointer
#[cfg(feature = "fake-engine")]
pub mod input {
    use super::*;
    fn post(h: isize, msg: u32, w: usize, l: isize) {
        unsafe {
            let _ = PostMessageW(Some(hwnd(h)), msg, WPARAM(w), LPARAM(l));
        }
    }
    fn at(x: f32, y: f32) -> isize {
        ((y as i32) << 16 | (x as i32 & 0xffff)) as isize
    }
    pub fn point(h: isize, x: f32, y: f32) {
        post(h, WM_MOUSEMOVE, 0, at(x, y));
    }
    pub fn press(h: isize, x: f32, y: f32) {
        post(h, WM_LBUTTONDOWN, 1, at(x, y));
    }
    pub fn drag(h: isize, x: f32, y: f32) {
        post(h, WM_MOUSEMOVE, 1, at(x, y));
    }
    pub fn release(h: isize, x: f32, y: f32) {
        post(h, WM_LBUTTONUP, 0, at(x, y));
    }
    pub fn key(h: isize, vk: usize) {
        post(h, WM_KEYDOWN, vk, 1);
        post(h, WM_KEYUP, vk, 1);
    }
    pub fn wheel(h: isize, notches: i32) {
        post(h, WM_MOUSEWHEEL, ((notches * 120) << 16) as usize, 0);
    }
}
