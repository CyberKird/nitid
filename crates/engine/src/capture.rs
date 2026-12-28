//! The capture loop (Program.cs, CaptureLoop and RunDevice): ReadSample -> upload -> draw -> present on one thread, no
//! queue, always the newest frame. A device that fails is reopened after a second, then after longer and longer pauses,
//! with the reason drawn in the picture. The card's audio is always closed before the video is (card_audio.rs).

use crate::Fmt;
use crate::engine::Shared;
use crate::fg::framegen::FrameGen;
use crate::fg::live::{self, FgLive};
use crate::pace_auto::PaceAuto;
use crate::pacer::{self, ArrivalClock};
use crate::render::{Frame, Renderer};
use crate::repeat_check::RepeatCheck;
use crate::settings::{PACE_AUTO, SCALER_NAMES, SHARPNESS_NAMES, Settings, data_dir, sharpness_index, valid_rate};
use crate::util::{boost_thread, contains_ci, lock, mta, sleep_ms, tick64};
use crate::{clip_grab, display_clock, display_mode, gpu_info, lat_log, looks, stats_log, watchdog};
use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::*};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, Interface, PWSTR};

/// A capture problem the user can act on: message = "Short title\nThe one next step", detail = the technical part (shown
/// with the stats, I)
#[derive(Debug)]
pub struct CaptureProblem {
    pub message: String,
    pub detail: String,
}

impl std::fmt::Display for CaptureProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for CaptureProblem {}

fn problem(message: &str, detail: impl Into<String>) -> CaptureProblem {
    CaptureProblem { message: message.into(), detail: detail.into() }
}

impl CaptureProblem {
    /// Turns any other error into the same shape, so raw error text is never the only thing on screen
    pub fn from(e: anyhow::Error) -> CaptureProblem {
        let e = match e.downcast::<CaptureProblem>() {
            Ok(p) => return p,
            Err(e) => e,
        };
        let code = e.downcast_ref::<windows::core::Error>().map_or(0, |e| e.code().0 as u32);
        let message = match code {
            0x80070005 => "Windows is blocking the capture card\nTurn on Settings > Privacy & security > Camera > Let desktop apps access your camera.",
            0xC00D3704 | 0xC00D3EA3 | 0x800700AA | 0x80070020 => "The capture card is busy\nClose the other app using it (OBS, Camera, Discord). Nitid keeps trying.",
            0xC00D3EA2 | 0x8007048F => "Capture card disconnected\nReconnecting. If this stays, check the USB cable.",
            _ => "The capture stopped\nNitid keeps trying. If this stays, unplug the card and plug it back in.",
        };
        problem(message, if code == 0 { format!("{e:#}") } else { format!("0x{code:08X}: {e:#}") })
    }
}

/// What the watchdog's stop means: the card is there and open, but sends nothing
fn no_signal(p: CaptureProblem) -> CaptureProblem {
    problem("No signal from the capture card\nTurn on the console and check that its HDMI cable goes into the card's HDMI IN. Nitid keeps trying.", format!("No sample for 3 s. {}", p.detail))
}

/// How long to wait before the next try after so many in a row that opened the card without getting 6 s of steady video.
/// Each one is a transition of the driver, so a console that stays off must not cause one every few seconds.
fn pause_after(tries: u32) -> u64 {
    [1000, 1000, 2000, 4000, 8000, 15000][tries.min(5) as usize]
}

/// Which of the video devices is a capture card (the saved name is "HD60" for the HD60 S; a Cam Link or any other card
/// would never match it). Names are tried in this order; a device with none of these words (a webcam) is never taken.
fn guess_card(names: &[String]) -> Option<usize> {
    const WORDS: [&str; 11] = [
        "cam link", "hd60", "game capture", "live gamer", "capture", "hdmi", "usb3", "usb 3", "video grabber", "avermedia", "magewell",
    ];
    WORDS.iter().find_map(|w| names.iter().position(|n| contains_ci(n, w)))
}

/// "0.##"
fn short(v: f64) -> String {
    format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string()
}

fn subtype_name(g: &GUID) -> String {
    if *g == MFVideoFormat_NV12 {
        return "NV12".into();
    }
    if *g == MFVideoFormat_YUY2 {
        return "YUY2".into();
    }
    let b = g.data1.to_le_bytes();
    if b.iter().all(|c| (32..127).contains(c)) { b.iter().map(|c| *c as char).collect() } else { "RGB".into() }
}

/// A frame type the card offers
struct Offer {
    label: String,
    ty: IMFMediaType,
    fps: f64,
    score: i32,
}

/// One of the usual rates: the HD60 S lists ~200 types (every fps from 1 to 60), the menu only shows these
fn common(fps: f64) -> bool {
    const RATES: [f64; 17] = [
        23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0, 72.0, 75.0, 90.0, 100.0, 119.88, 120.0, 144.0, 165.0, 240.0,
    ];
    RATES.iter().any(|r| (fps - r).abs() < if *r > 100.0 { 0.2 } else { 0.1 })
}

/// Auto = 1920x1080 @ ~60, NV12 > YUY2 > anything else. A faster mode has to be picked by hand: frame generation only
/// works from a 60 Hz signal (the scheduler counts in those ticks).
fn score(w: i32, h: i32, fps: f64, sub: &GUID) -> i32 {
    let rate = if fps >= FAST { 400 } else if fps > 59.0 { 500 } else { fps as i32 };
    let kind = if *sub == MFVideoFormat_NV12 { 30 } else if *sub == MFVideoFormat_YUY2 { 20 } else { 0 };
    if (w, h) == (1920, 1080) { 1000 + rate + kind } else { rate + kind }
}

/// Capture rates from here on are more than the 60 Hz frame generation works from
const FAST: f64 = 61.0;

impl Offer {
    fn new(ty: IMFMediaType) -> windows::core::Result<Offer> {
        let (size, rate, sub) = unsafe { (ty.GetUINT64(&MF_MT_FRAME_SIZE)?, ty.GetUINT64(&MF_MT_FRAME_RATE)?, ty.GetGUID(&MF_MT_SUBTYPE)?) };
        let (w, h) = ((size >> 32) as i32, size as u32 as i32);
        let fps = (rate >> 32) as f64 / (rate as u32).max(1) as f64;
        Ok(Offer {
            label: format!("{w}x{h}  {} fps  {}", short(fps), subtype_name(&sub)),
            ty,
            fps,
            score: score(w, h, fps, &sub),
        })
    }
}

fn devices() -> anyhow::Result<Vec<(IMFActivate, String)>> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&attrs, &mut list, &mut n)?;
        let found: Vec<IMFActivate> = (0..n as usize).filter_map(|i| list.add(i).read()).collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found
            .into_iter()
            .map(|d| {
                let (mut p, mut len) = (PWSTR::null(), 0);
                let name = match d.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut p, &mut len) {
                    Ok(()) => p.to_string().unwrap_or_default(),
                    Err(_) => String::new(),
                };
                CoTaskMemFree(Some(p.0.cast()));
                (d, name)
            })
            .collect())
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// One second of the numbers in the stats text
#[derive(Default)]
struct Second {
    start: f64,
    /// samples read, frames shown directly
    frames: i32,
    shown: i32,
    /// presents of the frame generation thread in the second before
    made: i32,
    worst_gap: f64,
    /// ReadSample returned -> Present returned
    app_sum: f64,
    app_worst: f64,
    /// driver timestamp -> ReadSample returned (only when the clocks agree)
    age_sum: f64,
    ages: i32,
}

pub struct Capture {
    sh: Arc<Shared>,
    r: Arc<Renderer>,
    /// Frame generation, created the first time it is on
    live: Option<FgLive>,
    fg_failed: bool,
    fg_note: String,
    fg_on: bool,
    test_on: bool,
    auto_on: bool,
    pace: PaceAuto,
    repeat: RepeatCheck,
    clock: ArrivalClock,
    sec: Second,
    size: (i32, i32),
    /// the picked format has more frames a second than frame generation can work from
    fast: bool,
    note: String,
    /// openings of the card in a row that did not become steady video
    tries: u32,
    mend: Mend,
}

/// Mends the picture after a graphics driver reset or another failure of the GPU, without touching the card
struct Mend {
    /// when the last one was, how many without a quiet minute in between, and when the next may be
    last: i64,
    count: u32,
    next: i64,
    /// the model failed to start on a new device: again then (0 = no)
    model_at: i64,
}

impl Mend {
    /// The pause after this one: at once the first time, then longer and longer
    fn begun(&mut self, now: i64) {
        self.count = if now - self.last > 60_000 { 1 } else { self.count + 1 };
        self.last = now;
        self.next = now + (500i64 << self.count.min(5)).min(10_000);
    }
}

/// --enginetest, for run_clip: 1 = the renderer's device counts as lost, 2 = the model's device is really removed
pub static LOSE: AtomicI32 = AtomicI32::new(0);

/// The capture thread
pub fn run(sh: Arc<Shared>, r: Arc<Renderer>) {
    boost_thread();
    mta();
    let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
    let mut c = Capture::new(&sh, r);
    while sh.running() {
        if c.mended() {
            let _ = c.r.lock().black(); // a device that is lost now is mended at the first frame
        }
        if let Err(e) = c.device() {
            let p = CaptureProblem::from(e);
            let p = if watchdog::fired() { no_signal(p) } else { p };
            let formats: Vec<String> = lock(&sh.formats).iter().map(|f| f.label.clone()).collect();
            let all = if formats.is_empty() { String::new() } else { format!("\nDevice formats: {}", formats.join(" | ")) };
            sh.set_status(&p.message, &format!("{}{all}", p.detail), true);
        }
        let until = tick64() + pause_after(c.tries) as i64;
        while sh.running() && !sh.restart.load(Acquire) && tick64() < until {
            sleep_ms(50);
        }
    }
    c.end();
}

/// The same thread for --enginetest: YUY2 1080p frames from a file at 60 Hz, each for two ticks (a 30 fps game), instead of
/// a card
pub fn run_clip(sh: Arc<Shared>, r: Arc<Renderer>, clip: Vec<Vec<u8>>) {
    boost_thread();
    let mut c = Capture::new(&sh, r);
    c.begin(1920, 1080);
    let (start, mut last) = (pacer::now(), pacer::now());
    for i in 0.. {
        let cap = start + i as f64 * 1000.0 / 60.0;
        pacer::wait_until(cap + 1.5);
        if !sh.running() {
            break;
        }
        let t0 = pacer::now();
        let arrival = c.arrived(t0, t0 - cap);
        match (LOSE.swap(0, AcqRel), &c.live) {
            (1, _) => c.r.give_up(),
            (2, Some(l)) => println!("  model device removed: {:?}", l.host.remove_device()),
            _ => {}
        }
        c.draw(Frame::packed(&clip[i / 2 % clip.len()], 1920, 1080), arrival);
        last = c.took(t0, last);
    }
    c.end();
}

struct AudioFirst<'a>(&'a Shared);
impl Drop for AudioFirst<'_> {
    fn drop(&mut self) {
        self.0.audio.video_down();
    }
}

impl Capture {
    fn new(sh: &Arc<Shared>, r: Arc<Renderer>) -> Capture {
        Capture {
            sh: sh.clone(),
            r,
            live: None,
            fg_failed: false,
            fg_note: String::new(),
            fg_on: false,
            test_on: false,
            auto_on: false,
            pace: PaceAuto::new(),
            repeat: RepeatCheck::default(),
            clock: ArrivalClock::new(),
            sec: Second::default(),
            size: (0, 0),
            fast: false,
            note: String::new(),
            tries: 0,
            mend: Mend { last: i64::MIN / 2, count: 0, next: 0, model_at: 0 },
        }
    }

    /// The present thread stops here; the model, its GPU resources and the renderer are left to the end of the process, as
    /// before: taking them apart while the app closes only adds driver work that can go wrong.
    fn end(mut self) {
        if let Some(l) = self.live.take() {
            l.presenter().stop();
            std::mem::forget(l);
        }
    }

    /// A device was opened: nothing measured before counts any more
    fn begin(&mut self, w: i32, h: i32) {
        self.size = (w, h);
        self.repeat = RepeatCheck::default();
        self.clock = ArrivalClock::new();
        self.sec = Second { start: pacer::now(), ..Default::default() };
        self.fg_on = false; // the first sample resets the scheduler
    }

    /// A sample came at t0, age ms after the driver's timestamp (NaN when the clocks do not agree): when it was captured
    fn arrived(&mut self, t0: f64, age: f64) -> f64 {
        let now = tick64();
        self.sh.audio.flow.frame(now);
        if self.tries != 0 && self.sh.audio.flow.steady(now) {
            self.tries = 0;
        }
        if !age.is_nan() {
            self.sec.age_sum += age;
            self.sec.ages += 1;
        }
        self.sh.set_status("", "", false);
        self.clock.arrival(t0, age)
    }

    /// The sample that came at t0 is handled. last: when the one before it was; returns that moment for this one.
    fn took(&mut self, t0: f64, last: f64) -> f64 {
        let now = pacer::now();
        let s = &mut self.sec;
        s.worst_gap = s.worst_gap.max(now - last);
        s.frames += 1;
        s.app_worst = s.app_worst.max(now - t0);
        s.app_sum += now - t0;
        if now - s.start >= 1000.0 {
            self.second(now);
        }
        now
    }

    fn device(&mut self) -> anyhow::Result<()> {
        let sh = self.sh.clone();
        if sh.restart.swap(false, AcqRel) {
            self.tries = 0; // the user changed something
        }
        watchdog::clear();
        let found = devices()?;
        let names: Vec<String> = found.iter().map(|d| d.1.clone()).collect();
        sh.set_devices(names.clone());
        let cfg = sh.settings();
        let mut idx = names.iter().position(|n| contains_ci(n, &cfg.device));
        if idx.is_none() {
            idx = guess_card(&names);
            if let Some(i) = idx {
                // the saved name matches nothing (a new PC, or another card than the HD60 S): take the one that looks like a
                // capture card, and keep it
                sh.change(|s| s.device = names[i].clone());
            }
        }
        let Some(idx) = idx else {
            return Err(if names.is_empty() {
                problem("No capture card found\nPlug it into a USB 3 port. If it is plugged in, install the Elgato driver (Device Manager shows it under Cameras or Sound, video and game controllers). Nitid keeps looking.", "No video capture devices.")
            } else {
                problem("Choose your capture card\nPress F2 and pick it under Capture device.", format!("Saved device: '{}'. Available: {}", cfg.device, names.join(", ")))
            }
            .into());
        };
        self.tries += 1;
        let source: IMFMediaSource = unsafe { found[idx].0.ActivateObject()? };
        drop(found);
        // reopens the device if no sample comes for 3 s. Dropped before `source`, after the reader.
        let _watch = watchdog::opened(&source);
        self.read(&source, &sh.settings())
    }

    fn read(&mut self, source: &IMFMediaSource, cfg: &Settings) -> anyhow::Result<()> {
        let sh = self.sh.clone();
        let reader = unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 5)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, (cfg.cap_processing != 1) as u32)?; // default: limited processing, as always
            if cfg.cap_processing == 2 {
                attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            if cfg.cap_no_camera_plugins {
                attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_CAMERA_PLUGINS, 1)?;
            }
            attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;
            MFCreateSourceReaderFromMediaSource(source, &attrs)?
        };
        // dropped first, however this ends: closes the card's audio before the reader lets go of the video
        let _audio_first = AudioFirst(&sh);
        let (native, w, h) = self.choose_format(&reader, cfg)?;
        let yuy2 = native == MFVideoFormat_YUY2; // read packed YUY2 straight in the shader: no converter MFT, one copy less
        if native != MFVideoFormat_NV12 && !yuy2 {
            unsafe {
                let nv12 = MFCreateMediaType()?;
                nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                nv12.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
                reader.SetCurrentMediaType(VIDEO, None, &nv12)?;
            }
        }
        self.begin(w, h);
        sh.set_status("Waiting for a signal\nIf this stays, turn on the console and check that its HDMI cable goes into the card's HDMI IN.", "", true);
        let mut last = pacer::now();
        while sh.running() && !sh.restart.load(Acquire) {
            let (mut flags, mut sample) = (0u32, None);
            unsafe { reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))? };
            watchdog::sample(sample.is_some());
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
                return Err(problem("Capture card disconnected\nReconnecting. If this stays, check the USB cable.", format!("ReadSample flags: {flags}")).into());
            }
            let Some(sample) = sample else { continue };
            let t0 = pacer::now();
            // driver age, only when its clock agrees with ours (0..500 ms)
            let age = unsafe { sample.GetSampleTime() }.map_or(f64::NAN, |t| (unsafe { MFGetSystemTime() } - t) as f64 / 10_000.0);
            let arrival = self.arrived(t0, if age > 0.0 && age < 500.0 { age } else { f64::NAN });
            unsafe {
                let buf = sample.ConvertToContiguousBuffer()?;
                let mut data = std::ptr::null_mut();
                if let Ok(b2d) = buf.cast::<IMF2DBuffer>() {
                    let mut pitch = 0;
                    b2d.Lock2D(&mut data, &mut pitch)?;
                    self.draw(Frame { data, pitch: pitch as usize, w, h, yuy2 }, arrival);
                    let _ = b2d.Unlock2D();
                } else {
                    let mut len = 0;
                    buf.Lock(&mut data, None, Some(&mut len))?;
                    let pitch = if yuy2 { len as usize / h as usize } else { len as usize * 2 / (3 * h as usize) };
                    self.draw(Frame { data, pitch, w, h, yuy2 }, arrival);
                    let _ = buf.Unlock();
                }
            }
            last = self.took(t0, last);
        }
        Ok(())
    }

    /// Lists the card's formats and sets the one from the settings, or the best one: (subtype, width, height)
    fn choose_format(&mut self, reader: &IMFSourceReader, cfg: &Settings) -> anyhow::Result<(GUID, i32, i32)> {
        let all: Vec<Offer> = (0..)
            .map_while(|i| unsafe { reader.GetNativeMediaType(VIDEO, i) }.ok())
            .map(Offer::new)
            .collect::<windows::core::Result<_>>()?;
        if all.is_empty() {
            return Err(problem("The capture card reports no video formats\nUnplug it and plug it back in.", "GetNativeMediaType returned nothing.").into());
        }
        let mut formats: Vec<Fmt> = Vec::new();
        for o in all.iter().filter(|o| common(o.fps)) {
            if formats.iter().all(|f| f.key != o.label) {
                formats.push(Fmt { key: o.label.clone(), label: o.label.clone() });
            }
        }
        self.sh.set_formats(formats);
        let picked = all.iter().find(|o| o.label == cfg.video_format);
        let pick = picked.unwrap_or_else(|| all.iter().rev().max_by_key(|o| o.score).unwrap()); // rev: the first of equals
        self.fast = pick.fps >= FAST;
        self.note = format!(
            "capture {} ({}, {} formats offered)   video processing {}   camera plugins {}   swap chain {}",
            pick.label, if picked.is_some() { "picked in settings" } else { "Auto" }, all.len(),
            ["limited", "off", "advanced"][cfg.cap_processing.clamp(0, 2) as usize],
            if cfg.cap_no_camera_plugins { "off" } else { "default" }, if self.r.waitable_on() { "waitable" } else { "plain" }
        );
        unsafe {
            if let Err(e) = reader.SetCurrentMediaType(VIDEO, None, &pick.ty) {
                let labels: Vec<&str> = all.iter().map(|o| o.label.as_str()).collect();
                return Err(problem(
                    "The capture card refused this video format\nPress F2 and set Video format to Auto.",
                    format!("{}\nformat: {}\nall: {}", e.message(), pick.label, labels.join(" | ")),
                )
                .into());
            }
            let size = pick.ty.GetUINT64(&MF_MT_FRAME_SIZE)?;
            Ok((pick.ty.GetGUID(&MF_MT_SUBTYPE)?, (size >> 32) as i32, size as u32 as i32))
        }
    }

    /// Latency log: a frame drawn straight from the capture (no model)
    fn log_direct(&self, arrival: f64) {
        if !lat_log::on() {
            return;
        }
        lat_log::direct(self.r.ctl.marker_seq.load(Acquire), arrival, pacer::now(), self.r.last_present_count());
        match self.r.shown() {
            Some((count, ms)) => lat_log::displayed(count, ms),
            None => lat_log::report_issue('n'),
        }
    }

    fn shown_directly(&mut self, arrival: f64) {
        self.sec.shown += 1;
        self.sh.presented(pacer::now() - arrival);
        self.log_direct(arrival);
    }

    /// Shows a frame. What goes wrong here is the graphics side, never the card: the card stays open, its frames are
    /// dropped until there is a device again.
    fn draw(&mut self, f: Frame, arrival: f64) {
        if self.mended()
            && let Err(e) = self.show(f, arrival)
        {
            let code = if self.r.lost() { String::new() } else { " (not lost)".into() };
            let why = format!("{e:#}");
            stats_log::pacing(&format!("graphics error{code}: {}", why.lines().next().unwrap_or("")));
            self.r.give_up();
        }
    }

    /// True when there is a graphics device to draw with; makes a new one when it is lost and it is time to try
    fn mended(&mut self) -> bool {
        if !self.r.lost() {
            return true;
        }
        let now = tick64();
        if now < self.mend.next {
            return false;
        }
        let _busy = watchdog::pause();
        self.mend.begun(now);
        let why = self.r.lost_reason();
        // everything on the old device goes first: the present thread, the model, the shared textures
        *lock(&self.sh.presenter) = None;
        self.live = None;
        self.fg_on = false;
        let done = self.r.rebuild();
        let what = match &done {
            Ok(()) => format!("made again in {} ms", tick64() - now),
            Err(e) => format!("not back yet: {e:#}"),
        };
        stats_log::pacing(&format!("graphics device lost ({why}), {what}"));
        // a model that keeps failing must not take the picture with it
        self.fg_failed = self.mend.count > 4;
        if self.fg_failed {
            self.fg_note = "frame generation stopped after repeated graphics errors (restart Nitid to try again)".into();
        }
        self.mend.model_at = 0;
        done.is_ok()
    }

    /// Frame generation: scheduler (timing, see there), live (GPU work), presenter (present thread, exact times).
    /// Arrival = when the frame was captured: the driver timestamp (steady capture clock) when it is steadier than the time
    /// ReadSample returned (USB jitter, and late whenever this thread was busy making in-between frames).
    fn show(&mut self, f: Frame, arrival: f64) -> anyhow::Result<()> {
        let cfg = self.sh.settings();
        let len = f.pitch * f.h as usize;
        let cur = unsafe { std::slice::from_raw_parts(f.data, if f.yuy2 { len } else { len * 3 / 2 }) };
        let want = (cfg.auto || cfg.frame_gen || cfg.fg_test) && (f.w, f.h) == (1920, 1080) && !self.fast;
        if want && self.live.is_none() && !self.fg_failed && tick64() >= self.mend.model_at {
            self.start_model();
        }
        let Some(sch) = self.live.as_mut().filter(|_| want) else {
            if std::mem::take(&mut self.fg_on)
                && let Some(l) = &mut self.live
            {
                l.reset();
            }
            // A game below the capture rate (30 fps on a 60 Hz signal) arrives as repeats with capture noise (+-2 on a third
            // of the bytes, measured on the HD60 S, real changes reach 200): present only new frames so the window follows
            // the game framerate and Lossless Scaling sees the real source rate.
            if !cfg.skip_dupes || self.repeat.is_new(cur) {
                self.r.lock().draw(&f)?;
                self.shown_directly(arrival);
            }
            return Ok(());
        };
        let auto = cfg.auto && !cfg.fg_test;
        sch.host.steady = cfg.steady_hud;
        sch.host.reuse_flow = !cfg.fg_best_quality;
        sch.set_extrapolate(cfg.fg_low_lag && !cfg.fg_test);
        sch.rate = if auto { 120 } else { valid_rate(cfg.output_rate) }; // Auto: up to 120, the fallback finds what fits
        sch.test_mode = cfg.fg_test;
        sch.auto = auto;
        let matched = cfg.pace_mode == PACE_AUTO && display_mode::active();
        let lock_now = self.pace.lock(cfg.pace_mode, sch.presenter().latency()) && !matched;
        sch.vblank_align = matched;
        // locking never uses every refresh: 144 fps was measured too heavy (late frames, ~40 ms delay, felt as lag)
        sch.lock_min2 = true;
        if lock_now != sch.display_lock {
            sch.display_lock = lock_now;
            if self.fg_on {
                sch.reset();
            }
        }
        if !self.fg_on || (self.test_on, self.auto_on) != (cfg.fg_test, auto) {
            sch.reset();
            (self.fg_on, self.test_on, self.auto_on) = (true, cfg.fg_test, auto);
        }
        let is_new = self.repeat.is_new(cur);
        if is_new {
            clip_grab::add(cur); // F9 saves the last second of real frames
        }
        sch.host.sample = Some(f);
        sch.on_sample(arrival, is_new);
        sch.host.sample = None;
        if let Some(e) = sch.host.error.take() {
            return Err(e);
        }
        if is_new && sch.pass_through() {
            self.shown_directly(arrival);
        } else if is_new {
            let delay = sch.delay() + 0.5; // real frames reach the screen D after capture (+ draw and flip)
            self.sh.presented(delay);
        }
        Ok(())
    }

    fn start_model(&mut self) {
        let _busy = watchdog::pause(); // this can take longer than the watchdog's patience on a slow PC
        self.sh.set_status("Starting frame generation\nThis takes a few seconds.", "", false);
        match FrameGen::new(self.r.adapter_index()) {
            Ok(fg) => {
                let gpu = gpu_info::current().map(|g| g.label()).unwrap_or_default();
                self.fg_note = format!("RIFE 4.22 lite on {gpu}");
                let l = live::start(self.r.clone(), fg, Some(data_dir().join("fg-test.log")), None);
                *lock(&self.sh.presenter) = Some(l.presenter_arc());
                self.live = Some(l);
            }
            // the driver may still be starting after a reset: a few more tries before giving up
            Err(e) if tick64() - self.mend.last < 30_000 => {
                self.mend.model_at = tick64() + 5000;
                stats_log::pacing(&format!("frame generation not back yet: {e:#}"));
            }
            Err(e) => {
                self.fg_failed = true;
                let gpu = gpu_info::current().map(|g| g.name).unwrap_or_default();
                let why = format!("{e:#}");
                let why = why.lines().next().unwrap_or("");
                self.fg_note = format!("frame generation failed on {gpu} (update the graphics driver; run Nitid.exe --gpucheck): {why}");
            }
        }
        self.sh.set_status("", "", false);
    }

    /// Once a second: the stats text, the logs, the audio delay
    fn second(&mut self, now: f64) {
        let sh = self.sh.clone();
        let cfg = sh.settings();
        let full = self.size == (1920, 1080);
        let needs = if full { "a 60 Hz signal" } else { "1920x1080" };
        let mut fg = String::new();
        if let Some(sch) = self.live.as_mut().filter(|_| self.fg_on) {
            let s = sch.take_stats();
            let ps = sch.presenter().take_stats();
            self.sec.made = ps.presented;
            let (pace, holds) = (self.pace.note(cfg.pace_mode), sch.take_hold_note());
            if sch.auto {
                let _ = write!(fg, "\nAuto: {}", sch.auto_note);
            }
            if sch.pass_through() {
                let _ = write!(fg, "\nframe gen {}: content changes every frame, shown directly", self.fg_note);
            } else {
                let grid = if sch.display_lock && display_clock::ok() { format!(" on {:.0} Hz refreshes", 1000.0 / display_clock::refresh()) } else { String::new() };
                let fell = if sch.active_rate() != sch.rate { format!(" (fallback from {}: {})", sch.rate, sch.fallback_note) } else { String::new() };
                let disp = ps.display.map_or("display n/a".into(), |d| format!("display p50 {:.2} p99 {:.2}", d.0, d.1));
                let _ = write!(
                    fg,
                    "\nframe gen {}: output {:.0} fps{grid}{fell}   delay {:.1} ms (lag {:.1})\n  generated {}/s   late {}   held {}   early real {}   cuts {}   skipped {}   steady HUD {}\n  {pace}\n  pacing jitter p50 {:.2} p99 {:.2} ms ({disp})   over 1 ms {}   dropped {}   clock {}",
                    self.fg_note, sch.out_fps(), sch.delay(), sch.lag(), s.generated, s.late, s.holds, s.early_real, s.cuts, s.skipped,
                    if cfg.steady_hud { "on" } else { "off" }, ps.jitter.0, ps.jitter.1, ps.overdue, ps.dropped, self.clock.source()
                );
            }
            if sch.test_mode {
                let _ = write!(fg, "\n  test mode: {}", sch.score_text());
            }
            if cfg.stats_log {
                stats_log::stats(&format!(
                    "out {}/s at {:.0}  gen {}  held {}  late {}  skipped {}  cuts {}  real gaps 17:{} 33:{} 50:{} 67+:{}  delay {:.1} (lag {:.1} shift {:.1} realign {} falls {})  {pace}{}{}",
                    ps.presented, sch.out_fps(), s.generated, s.holds, s.late, s.skipped, s.cuts, s.gaps[0], s.gaps[1], s.gaps[2], s.gaps[3],
                    sch.delay(), sch.lag(), sch.align_shift(), sch.realigns, sch.fallbacks, holds,
                    if lat_log::on() { format!("  {}", lat_log::issue_note()) } else { String::new() }
                ));
            }
        } else if cfg.auto && (!full || self.fast) {
            fg = format!("\nAuto: direct, frame generation needs {needs}");
        } else if cfg.frame_gen || cfg.fg_test {
            let what = if self.fg_failed { self.fg_note.clone() } else if full && !self.fast { "starting".into() } else { format!("needs {needs}") };
            fg = format!("\nframe gen: {what}");
        }
        if lat_log::on() {
            let how = if self.pace.composed() { "composed" } else { "direct" };
            let mut mode = match self.live.as_ref().filter(|l| self.fg_on && !l.pass_through()) {
                Some(l) => format!("fg{:.0}-{}-{how}", l.out_fps(), if l.display_lock { "lock" } else { "free" }),
                None => format!("direct-{how}"),
            };
            if self.r.waitable_on() {
                mode += "-waitable";
            }
            lat_log::set_mode(mode);
            lat_log::tick();
        }
        let audio = sh.audio_line(&cfg);
        let s = std::mem::replace(&mut self.sec, Second { start: now, ..Default::default() });
        let secs = (now - s.start) / 1000.0;
        let n = s.frames.max(1) as f64;
        let age = if s.ages > 0 { format!("{:.1} ms", s.age_sum / s.ages as f64) } else { "n/a".into() };
        let sharp = if cfg.scaler == 3 || cfg.scaler == 4 && cfg.cnn_sharpen {
            format!(" ({} sharpening)", SHARPNESS_NAMES[sharpness_index(cfg.fsr_sharpness)])
        } else {
            String::new()
        };
        sh.set_stats(format!(
            "{}x{}   {:.1} fps (capture {:.0})\nworst frame gap {:.1} ms\napp {:.1} ms (worst {:.1})   driver age {age}\n{}\nvsync {}   scaling {}{sharp}   looks {}\n{audio}{fg}",
            self.size.0, self.size.1, (s.shown + s.made) as f64 / secs, s.frames as f64 / secs, s.worst_gap, s.app_sum / n, s.app_worst,
            self.note, if cfg.vsync { "on" } else { "off" }, SCALER_NAMES[cfg.scaler.clamp(0, 4) as usize], looks::label(&cfg)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards() {
        let n = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(guess_card(&n(&["Integrated Webcam", "Cam Link 4K"])), Some(1));
        assert_eq!(guess_card(&n(&["USB Video", "Game Capture HD60 S", "Cam Link"])), Some(2));
        assert_eq!(guess_card(&n(&["Integrated Webcam"])), None);
        assert_eq!(short(59.94005994), "59.94");
        assert_eq!(short(60.0), "60");
        assert_eq!(subtype_name(&MFVideoFormat_YUY2), "YUY2");
    }

    #[test]
    fn mending_backs_off() {
        let mut m = Mend { last: i64::MIN / 2, count: 0, next: 0, model_at: 0 };
        let mut waits = Vec::new();
        let mut now = 1_000_000;
        for _ in 0..7 {
            m.begun(now);
            waits.push(m.next - now);
            now = m.next;
        }
        assert_eq!(waits, [1000, 2000, 4000, 8000, 10_000, 10_000, 10_000]);
        m.begun(now + 61_000);
        assert_eq!((m.count, m.next - now), (1, 62_000));
    }

    #[test]
    fn formats() {
        assert!([59.94, 60.0, 119.88, 120.0, 143.86, 144.0, 240.0].iter().all(|f| common(*f)));
        assert!(!common(57.0) && !common(13.0));
        let s = |fps, sub: &GUID| score(1920, 1080, fps, sub);
        let (nv12, yuy2) = (&MFVideoFormat_NV12, &MFVideoFormat_YUY2);
        assert!(s(59.94, yuy2) > s(120.0, nv12), "Auto stays on 60, where frame generation works");
        assert!(s(120.0, yuy2) > s(50.0, nv12));
        assert!(s(60.0, nv12) > s(60.0, yuy2) && s(24.0, yuy2) > score(3840, 2160, 60.0, nv12));
    }

    #[test]
    fn problems() {
        let e: anyhow::Error = windows::core::Error::from_hresult(windows::core::HRESULT(0x80070005u32 as i32)).into();
        let p = CaptureProblem::from(e);
        assert!(p.message.starts_with("Windows is blocking") && p.detail.starts_with("0x80070005"));
        assert!(CaptureProblem::from(anyhow::anyhow!("x")).message.starts_with("The capture stopped"));
        assert_eq!(CaptureProblem::from(problem("a", "b").into()).detail, "b");
        assert!((0..20).map(pause_after).is_sorted() && pause_after(1) == 1000 && pause_after(99) == 15000);
    }
}
