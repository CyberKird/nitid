//! "Why is there no picture": turns what went wrong into one cause and one next step for the card on the picture, switches a
//! disabled card on when the user asks for it, and writes the text of "Copy diagnostics".

use crate::pnp::{self, Device, State};
use crate::render::Frame;
use crate::util::{contains_ci, from_wide, lock, sleep_ms, wide};
use std::sync::Mutex;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{PCWSTR, w};

/// A capture problem the user can act on: message = "Short title\nThe one next step", detail = the technical part (shown
/// with the stats, I)
#[derive(Debug, Default)]
pub struct CaptureProblem {
    pub message: String,
    pub detail: String,
    /// Windows' id of the card when all that is wrong is that it is switched off
    pub enable: Option<String>,
}

impl std::fmt::Display for CaptureProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for CaptureProblem {}

pub fn problem(message: &str, detail: impl Into<String>) -> CaptureProblem {
    CaptureProblem { message: message.into(), detail: detail.into(), enable: None }
}

const HDCP: &str = "Settings > System > HDMI > Enable HDCP";

/// The errors whose cause is known, whatever step they come from
fn known(code: u32) -> Option<String> {
    Some(match code {
        0x80070005 => format!("Windows is blocking the capture card\nTurn on Settings > Privacy & security > Camera > {}.", privacy().unwrap_or(DESKTOP_APPS)),
        0xC00D3704 | 0xC00D3EA3 | 0x800700AA | 0x80070020 => "The capture card is busy\nClose the other app using it (OBS, Camera, Discord). Nitid keeps trying.".into(),
        0xC00D3EA2 | 0x8007048F => "Capture card disconnected\nReconnecting. If this stays, check the USB cable.".into(),
        _ => return None,
    })
}

/// Whether an error says by itself what is wrong, so no other explanation should hide it
pub fn is_known(e: &windows::core::Error) -> bool {
    known(e.code().0 as u32).is_some()
}

impl CaptureProblem {
    /// Turns any other error into the same shape, so raw error text is never the only thing on screen
    pub fn from(e: anyhow::Error) -> CaptureProblem {
        let e = match e.downcast::<CaptureProblem>() {
            Ok(p) => return p,
            Err(e) => e,
        };
        let code = e.downcast_ref::<windows::core::Error>().map_or(0, |e| e.code().0 as u32);
        let message = known(code)
            .unwrap_or_else(|| "The capture stopped\nNitid keeps trying. If this stays, unplug the card and plug it back in.".into());
        problem(&message, if code == 0 { format!("{e:#}") } else { format!("0x{code:08X}: {e:#}") })
    }
}

/// What the watchdog's stop means: the card is there and open, but sends nothing
pub fn no_signal(detail: &str) -> CaptureProblem {
    let detail = format!("No sample for 3 s. {detail}");
    blocked(&detail).unwrap_or_else(|| {
        problem(&format!("No signal from the capture card\nTurn on the console and check that its HDMI cable goes into the card's HDMI IN. On a PS5 also turn off {HDCP}."), detail)
    })
}

/// Frames come, and there is nothing in them
pub fn black() -> CaptureProblem {
    let detail = format!("Only black frames for {} s.", BLACK_MS / 1000);
    blocked(&detail).unwrap_or_else(|| {
        problem(&format!("The picture is black\nThe card works, but gets no picture. Wake the console, and on a PS5 turn off {HDCP}. A game that is loading can also be black."), detail)
    })
}

/// With the camera switched off for apps, Windows hands out black frames or none
fn blocked(detail: &str) -> Option<CaptureProblem> {
    privacy().map(|what| problem(&format!("Windows is blocking the capture card\nTurn on Settings > Privacy & security > Camera > {what}."), detail))
}

/// No video device is the capture card. names: the video devices there are; saved: the card of the settings; since: when the
/// card was first seen working like this (it takes a moment after it was plugged in or enabled).
pub fn no_card(names: &[String], saved: &str, since: &mut Option<i64>, now: i64) -> CaptureProblem {
    let card = pnp::find_card(saved);
    let Some(d) = card.as_ref().filter(|d| d.state == State::Working) else {
        *since = None;
        return explain(card.as_ref(), names, saved);
    };
    if now - *since.get_or_insert(now) < 5000 {
        return problem("The capture card is starting\nThis takes a few seconds.", about(d));
    }
    explain(Some(d), names, saved)
}

pub fn explain(card: Option<&Device>, names: &[String], saved: &str) -> CaptureProblem {
    let Some(d) = card else {
        return if names.is_empty() {
            problem("No capture card found\nPlug it into a USB 3 port. If it is plugged in, install its driver (Device Manager shows it under Cameras or Sound, video and game controllers). Nitid keeps looking.", "No video capture devices.")
        } else {
            problem("Choose your capture card\nPress F2 and pick it under Capture device.", format!("Saved device: '{saved}'. Available: {}", names.join(", ")))
        };
    };
    let name = if d.name.is_empty() { "the card" } else { &d.name };
    let message = match d.state {
        State::Disabled => "The capture card is disabled in Windows\nIt may have been switched off on purpose, for example by a program that prevents crashes. If not, enable it here. Windows asks for your permission first.".into(),
        State::NoDriver if d.is_elgato() => format!("The capture card has no driver\nInstall the driver for {name} from elgato.com/downloads, then plug the card in again."),
        State::NoDriver => format!("The capture card has no driver\nInstall the driver for {name} from its maker, then plug the card in again."),
        State::NeedsRestart => "The capture card needs a restart of the PC\nWindows has its driver, but starts it only after a restart.".into(),
        State::Failed(c) => format!("Windows cannot start the capture card\nUnplug it, wait a few seconds and plug it in again. If this stays, reinstall its driver. Device Manager gives code {c}."),
        State::Unplugged => format!("The capture card is not connected\nPlug {name} into a USB 3 port. Nitid finds it by itself."),
        State::Working => blocked("").map_or_else(
            || format!("The capture card offers no video\nWindows sees {name}, but not its picture. Unplug it and plug it in again. If this stays, reinstall its driver."),
            |p| p.message,
        ),
    };
    CaptureProblem { message, detail: about(d), enable: (d.state == State::Disabled).then(|| d.id.clone()) }
}

/// One line about the card, without its serial number
fn about(d: &Device) -> String {
    let state = match d.state {
        State::Working => "working".into(),
        State::Disabled => "disabled (code 22)".into(),
        State::NoDriver => "no driver (code 28)".into(),
        State::NeedsRestart => "needs a restart (code 14)".into(),
        State::Failed(c) => format!("problem code {c}"),
        State::Unplugged => "not connected".into(),
    };
    let model = d.id.rsplit_once('\\').map_or("", |(m, _)| m);
    let driver = if d.driver.is_empty() { "none" } else { &d.driver };
    format!("{}: {state}, driver {driver}, {model}", d.name)
}

// ---------------- camera privacy ----------------

const DESKTOP_APPS: &str = "Let desktop apps access your camera";

fn registry(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (key, value, mut b) = (wide(key), wide(value), [0u16; 256]);
    let mut size = size_of_val(&b) as u32;
    let r = unsafe {
        RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR(value.as_ptr()), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut size))
    };
    (r == ERROR_SUCCESS).then(|| from_wide(&b))
}

/// The switch in Windows' settings that keeps desktop apps from the camera, if one does
fn privacy() -> Option<&'static str> {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam";
    let denied = |root, key: &str| registry(root, key, "Value").is_some_and(|v| v.eq_ignore_ascii_case("deny"));
    [
        (HKEY_LOCAL_MACHINE, KEY.to_string(), "Camera access"),
        (HKEY_CURRENT_USER, KEY.to_string(), "Let apps access your camera"),
        (HKEY_CURRENT_USER, format!(r"{KEY}\NonPackaged"), DESKTOP_APPS),
    ]
    .into_iter()
    .find_map(|(root, key, what)| denied(root, &key).then_some(what))
}

// ---------------- black picture ----------------

/// A loading screen is over by then
const BLACK_MS: i64 = 12_000;
/// How often a picture that is not black is looked at
const LOOK_MS: i64 = 250;

/// Notices a picture that stays completely black
#[derive(Default)]
pub struct Black {
    since: Option<i64>,
    next: i64,
    on: bool,
}

impl Black {
    /// Called for every frame; true while it has been black for long
    pub fn check(&mut self, f: &Frame, now: i64) -> bool {
        if !self.on && now < self.next {
            return false;
        }
        self.next = now + LOOK_MS;
        self.since = if is_black(f) { self.since.or(Some(now)) } else { None };
        self.on = self.since.is_some_and(|s| now - s >= BLACK_MS);
        self.on
    }
}

/// Every eighth pixel both ways, up to the first that is not black: next to nothing for a normal picture
fn is_black(f: &Frame) -> bool {
    const BLACK: u8 = 20; // 16, and the noise of the capture
    let (step, across) = if f.yuy2 { (16, f.w as usize * 2) } else { (8, f.w as usize) };
    (0..f.h as usize).step_by(8).all(|y| {
        let row = unsafe { std::slice::from_raw_parts(f.data.add(y * f.pitch), across) };
        row.iter().step_by(step).all(|v| *v <= BLACK)
    })
}

// ---------------- switching the card on ----------------

/// --enginetest: what would have been done instead of touching the PC. None = the real thing.
pub static PRETEND: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn pretended(what: impl FnOnce() -> String) -> bool {
    match &mut *lock(&PRETEND) {
        Some(l) => {
            l.push(what());
            true
        }
        None => false,
    }
}

/// Switches a disabled device on, in Windows' own tool for it (pnputil), which Windows asks the user to allow. Only for a
/// click of the user. Returns when it is done: whether the user allowed it, or why it did not work.
pub fn enable(id: &str, owner: isize) -> Result<bool, String> {
    if pretended(|| format!("enable {id}")) {
        return Ok(true);
    }
    if id.is_empty() || id.contains('"') {
        return Err("unknown device".into());
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let mut dir = [0u16; 260];
        GetSystemDirectoryW(Some(&mut dir));
        let exe = wide(&format!(r"{}\pnputil.exe", from_wide(&dir)));
        let args = wide(&format!("/enable-device \"{id}\""));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: HWND(owner as _),
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if let Err(e) = ShellExecuteExW(&mut info) {
            return if e.code() == ERROR_CANCELLED.to_hresult() { Ok(false) } else { Err(e.message()) };
        }
        let mut code = 0;
        let done = WaitForSingleObject(info.hProcess, 30_000) == WAIT_OBJECT_0;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        match code {
            _ if !done => Err("Windows is still working on it.".into()),
            0 => Ok(true),
            3010 => Err("It works after a restart of the PC.".into()),
            c => Err(format!("Code {c}. Try it in Device Manager.")),
        }
    }
}

// ---------------- diagnostics to copy ----------------

/// What the text is made from, besides what this PC says about itself
pub struct Facts {
    pub saved: String,
    pub devices: Vec<String>,
    pub formats: usize,
    pub status: String,
    pub detail: String,
    pub stats: String,
    pub settings: String,
    /// names the user or Windows gave to things: replaced wherever they appear
    pub private: Vec<String>,
}

/// Text for a bug report: everything about the card and the picture, nothing about the person
pub fn report(f: &Facts) -> String {
    let nt = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let windows = |v| registry(HKEY_LOCAL_MACHINE, nt, v).unwrap_or_default();
    let card = pnp::find_card(&f.saved).map_or("not found".into(), |d| about(&d));
    let or = |s: &str, none: &str| if s.is_empty() { none.to_string() } else { s.replace('\n', "\n  ") };
    let gpu = crate::gpu_info::current().map_or("unknown".into(), |g| g.label());
    let text = format!(
        "Nitid {} diagnostics\nWindows build {} ({})\nGraphics: {gpu}\nCard: {card}\nVideo devices: {}, formats offered: {}\nCamera privacy: {}\nOn the picture: {}\nDetail: {}\nStats: {}\nSettings: {}\n",
        env!("CARGO_PKG_VERSION"), windows("CurrentBuildNumber"), windows("DisplayVersion"), f.devices.len(), f.formats,
        privacy().map_or("allowed".into(), |p| format!("\"{p}\" is off")), or(&f.status, "no message"), or(&f.detail, "none"),
        or(&f.stats, "none yet"), f.settings
    );
    let env = |v| std::env::var(v).unwrap_or_default();
    let mut private = f.private.clone();
    // a webcam or a phone can carry its owner's name; the capture card does not
    private.extend(f.devices.iter().filter(|d| pnp::guess_card(std::slice::from_ref(d)).is_none()).cloned());
    clean(&text, &[env("USERNAME"), env("COMPUTERNAME"), env("USERDOMAIN")], &private)
}

/// Takes out paths, the given names wherever they stand, and the given words where they stand alone
fn clean(text: &str, words: &[String], names: &[String]) -> String {
    let mut s = text.to_string();
    for n in names.iter().filter(|n| !n.is_empty()) {
        s = s.replace(n.as_str(), "<name>");
    }
    s = s.split_inclusive('\n').map(without_paths).collect();
    let mut words: Vec<&String> = words.iter().filter(|w| w.len() > 1).collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.len())); // the PC's name often begins with the user's
    for w in words {
        s = without_word(&s, w);
    }
    s
}

/// A path ends at a quote or at the end of the line: folder names have spaces
fn without_paths(line: &str) -> String {
    let b = line.as_bytes();
    let drive = |i: usize| b[i].is_ascii_alphabetic() && b.get(i + 1) == Some(&b':') && matches!(b.get(i + 2), Some(b'\\' | b'/')) && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
    let share = |i: usize| b[i..].starts_with(br"\\") && b.get(i + 2).is_some_and(|c| c.is_ascii_alphanumeric());
    let Some(at) = (0..b.len()).find(|&i| drive(i) || share(i)) else { return line.into() };
    let rest = &line[at..];
    let end = rest.find(['"', '\'', '\r', '\n']).unwrap_or(rest.len());
    format!("{}<path>{}", &line[..at], without_paths(&rest[end..]))
}

fn without_word(text: &str, word: &str) -> String {
    let (mut out, mut token) = (String::new(), String::new());
    let flush = |token: &mut String, out: &mut String| {
        out.push_str(if token.eq_ignore_ascii_case(word) { "<user>" } else { token });
        token.clear();
    };
    // a word with a dash or a dot in it (a computer name) is looked for as a whole first
    let text = if word.chars().all(char::is_alphanumeric) || !contains_ci(text, word) { text.to_string() } else { text.replace(word, "<user>") };
    for c in text.chars() {
        if c.is_alphanumeric() {
            token.push(c);
        } else {
            flush(&mut token, &mut out);
            out.push(c);
        }
    }
    flush(&mut token, &mut out);
    out
}

/// Text to the clipboard
pub fn copy(text: &str, owner: isize) -> bool {
    if pretended(|| text.to_string()) {
        return true;
    }
    let text = wide(&text.replace('\n', "\r\n"));
    unsafe {
        // another program may be looking at it right now
        if !(0..10).any(|i| {
            sleep_ms(if i == 0 { 0 } else { 20 });
            OpenClipboard(Some(HWND(owner as _))).is_ok()
        }) {
            return false;
        }
        let put = || -> windows::core::Result<()> {
            EmptyClipboard()?;
            let h = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
            let p = GlobalLock(h);
            if p.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), p.cast(), text.len());
            let _ = GlobalUnlock(h);
            const CF_UNICODETEXT: u32 = 13;
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0))).map(|_| ())
        };
        let done = put().is_ok();
        let _ = CloseClipboard();
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(code: u32) -> anyhow::Error {
        windows::core::Error::from_hresult(windows::core::HRESULT(code as i32)).into()
    }

    #[test]
    fn problems() {
        let p = CaptureProblem::from(error(0x80070005));
        assert!(p.message.starts_with("Windows is blocking") && p.detail.starts_with("0x80070005"));
        assert!(CaptureProblem::from(error(0xC00D3EA3)).message.starts_with("The capture card is busy"));
        assert!(CaptureProblem::from(anyhow::anyhow!("x")).message.starts_with("The capture stopped"));
        assert_eq!(CaptureProblem::from(problem("a", "b").into()).detail, "b");
    }

    #[test]
    fn names_the_cause() {
        let card = |state| Device { id: r"USB\VID_0FD9&PID_0076\SERIAL".into(), name: "Game Capture HD60 S".into(), state, driver: "1.1".into() };
        let of = |state| explain(Some(&card(state)), &[], "HD60");
        let off = of(State::Disabled);
        assert!(off.message.contains("disabled in Windows") && off.message.contains("on purpose"));
        assert_eq!(off.enable.as_deref(), Some(r"USB\VID_0FD9&PID_0076\SERIAL"));
        assert_eq!(off.detail, r"Game Capture HD60 S: disabled (code 22), driver 1.1, USB\VID_0FD9&PID_0076");
        for (state, says) in [(State::NoDriver, "elgato.com"), (State::Failed(43), "code 43"), (State::Unplugged, "not connected"), (State::NeedsRestart, "restart")] {
            let p = of(state);
            assert!(p.message.contains(says) && p.enable.is_none(), "{state:?}: {}", p.message);
        }
        assert!(explain(None, &[], "HD60").message.starts_with("No capture card found"));
        assert!(explain(None, &["Webcam".into()], "HD60").message.starts_with("Choose your capture card"));
    }

    #[test]
    fn black_only_when_it_stays_black() {
        let frame = |v: u8| [v, 128, v, 128].repeat(64 * 64 / 2);
        let (dark, mut dot) = (frame(17), frame(17));
        dot[8 * 64 * 2 + 16] = 90; // one lit pixel of a loading screen
        let f = |b: &[u8]| Frame { data: b.as_ptr(), pitch: 128, w: 64, h: 64, yuy2: true };
        let mut b = Black::default();
        let shown = |b: &mut Black, bytes: &[u8], from: i64, to: i64| (from..to).step_by(16).filter(|t| b.check(&f(bytes), *t)).count();
        assert_eq!(shown(&mut b, &dark, 1000, 12_000), 0);
        assert!(shown(&mut b, &dark, 12_000, 14_000) > 0);
        assert_eq!(shown(&mut b, &dot, 14_000, 14_100), 0, "gone with the first frame that is not black");
        assert_eq!(shown(&mut b, &dark, 14_100, 26_000), 0);
        let nv12 = vec![16u8; 64 * 64 * 3 / 2];
        assert!(is_black(&Frame { data: nv12.as_ptr(), pitch: 64, w: 64, h: 64, yuy2: false }));
    }

    #[test]
    fn nothing_personal_in_the_text() {
        let words = ["Ana", "ANA-PC"].map(String::from);
        let names = ["Ana's AirPods".to_string()];
        let text = "a C:\\Users\\Ana Pop\\x y.cube' b\nQ:/z\nno output 'Ana's AirPods'\nana banana ANA-PC \\\\server\\share\n\\\\.\\DISPLAY2 16:9";
        let c = clean(text, &words, &names);
        assert_eq!(c, "a <path>' b\n<path>\nno output '<name>'\n<user> banana <user> <path>\n\\\\.\\DISPLAY2 16:9");
    }

    #[test]
    fn report_of_this_pc() {
        let f = Facts {
            saved: "HD60".into(),
            devices: vec!["Somebody's Phone".into(), "Game Capture HD60 S".into()],
            formats: 3,
            status: "Choose your capture card\nPress F2".into(),
            detail: "Available: Somebody's Phone".into(),
            stats: format!("LUT {}\\x.cube", std::env::temp_dir().display()),
            settings: "{}".into(),
            private: vec![],
        };
        let r = report(&f);
        assert!(r.contains("Nitid ") && r.contains("Video devices: 2") && !r.contains("Somebody") && !r.contains(":\\"), "{r}");
        let user = std::env::var("USERNAME").unwrap_or_default();
        assert!(user.is_empty() || !r.split(|c: char| !c.is_alphanumeric()).any(|w| w.eq_ignore_ascii_case(&user)), "{r}");
    }
}
