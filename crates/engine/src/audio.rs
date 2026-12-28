//! Capture card audio -> speakers/headphones through WASAPI shared mode, delayed by the video delay (DelayLine) so sound
//! and picture line up (Audio.cs, AudioNames.cs). Played by this process, so Discord window share can carry it as
//! application audio.
//!
//! The Elgato driver has an audio bug that can blue-screen the PC, so the order here is not free to change: the bridge is
//! only opened once the video has been arriving steadily (engine.rs), and closing stops the output, then the capture,
//! waits 200 ms for the driver's in-flight transfers and only then releases the streams.

use crate::delay_line::DelayLine;
use crate::util::{AtomicF32, Sendable, auto_reset_event, contains_ci, lock, mta, sleep_ms, tick64};
use anyhow::{Context, bail};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::WaitForSingleObject;

/// NAudio's buffer lengths: 20 ms on the capture side, 30 ms on the output side
const CAPTURE_MS: i64 = 20;
const OUTPUT_MS: i64 = 30;

fn name_of(d: &IMMDevice) -> String {
    unsafe {
        let Ok(store) = d.OpenPropertyStore(STGM_READ) else { return "Unknown".into() };
        let key = PKEY_Device_FriendlyName;
        let Ok(mut v) = store.GetValue((&raw const key).cast()) else { return "Unknown".into() };
        let s = v.to_string();
        let _ = PropVariantClear(&mut v);
        s
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    mta();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn endpoints(flow: EDataFlow) -> windows::core::Result<Vec<(IMMDevice, String)>> {
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        (0..all.GetCount()?).map(|i| all.Item(i).map(|d| (d.clone(), name_of(&d)))).collect()
    }
}

/// The audio device names for the settings window: (inputs, outputs). Read once off the UI thread (the enumeration takes
/// long and also touches the capture card's audio endpoint) and kept.
static NAMES: OnceLock<(Vec<String>, Vec<String>)> = OnceLock::new();

pub fn names() -> Option<(Vec<String>, Vec<String>)> {
    NAMES.get().cloned()
}

pub fn read_names() {
    let list = |flow| endpoints(flow).map(|l| l.into_iter().map(|(_, n)| n).collect()).unwrap_or_default();
    let _ = NAMES.set((list(eCapture), list(eRender)));
}

#[derive(Clone)]
struct Stream {
    client: IAudioClient,
    event: HANDLE,
    frames: u32,
    /// how long to wait for the event before looking anyway, ms
    timeout: u32,
}

struct Shared {
    line: Mutex<DelayLine>,
    peak: AtomicF32,
    capturing: AtomicBool,
    playing: AtomicBool,
}

pub struct AudioBridge {
    sh: Arc<Shared>,
    pub label: String,
    capture: Option<JoinHandle<()>>,
    output: Option<JoinHandle<()>>,
    // kept until the 200 ms after both threads were told to stop are over
    streams: Option<Sendable<(Stream, Stream)>>,
}

/// The device's mix format: 32-bit float or 16-bit samples
#[derive(Clone, Copy)]
struct Format {
    channels: usize,
    rate: u32,
    float: bool,
}

unsafe fn read_format(f: *const WAVEFORMATEX) -> anyhow::Result<Format> {
    let w = unsafe { f.read_unaligned() };
    let (tag, bits, channels, rate) = (w.wFormatTag as u32, w.wBitsPerSample, w.nChannels as usize, w.nSamplesPerSec);
    let float = tag == WAVE_FORMAT_IEEE_FLOAT
        || tag == WAVE_FORMAT_EXTENSIBLE
            && unsafe { (&raw const (*f.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat).read_unaligned() } == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    if !(float && bits == 32) && bits != 16 {
        bail!("Unsupported audio format {bits} bit, tag {tag}.");
    }
    Ok(Format { channels, rate, float })
}

unsafe fn open(dev: &IMMDevice, format: Option<*const WAVEFORMATEX>, ms: i64) -> anyhow::Result<(Stream, *mut WAVEFORMATEX)> {
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let done = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, ms * 10_000, 0, format.unwrap_or(mix), None);
        if let Err(e) = done {
            CoTaskMemFree(Some(mix.cast()));
            return Err(e.into());
        }
        let event = auto_reset_event();
        client.SetEventHandle(event)?;
        let frames = client.GetBufferSize()?;
        let rate = (*format.unwrap_or(mix)).nSamplesPerSec;
        let timeout = (3 * 1000 * frames / rate.max(1)).max(30);
        Ok((Stream { client, event, frames, timeout }, mix))
    }
}

impl AudioBridge {
    /// name = part of the endpoint's friendly name; "" output = Windows default
    pub fn new(in_name: &str, out_name: &str, video_delay_ms: f64) -> anyhow::Result<Self> {
        let find = |flow, part: &str| endpoints(flow).map(|l| l.into_iter().find(|(_, n)| contains_ci(n, part)));
        let (in_dev, in_label) = find(eCapture, in_name)?.with_context(|| format!("No audio input matching '{in_name}'."))?;
        let (out_dev, out_label) = if out_name.is_empty() {
            let d = unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
            let n = name_of(&d);
            (d, n)
        } else {
            find(eRender, out_name)?.with_context(|| format!("No audio output matching '{out_name}'."))?
        };
        unsafe {
            let (cap, mix) = open(&in_dev, None, CAPTURE_MS)?;
            // the output takes the capture's format, Windows converts it
            let format = read_format(mix);
            let out = format.as_ref().map_err(|e| anyhow::anyhow!("{e}")).and_then(|_| open(&out_dev, Some(mix), OUTPUT_MS));
            CoTaskMemFree(Some(mix.cast()));
            let format = format?;
            let (out, out_mix) = out?;
            CoTaskMemFree(Some(out_mix.cast()));

            let mut line = DelayLine::new(format.channels, format.rate);
            line.delay_ms = video_delay_ms.clamp(0.0, 250.0) as f32;
            let sh = Arc::new(Shared {
                line: Mutex::new(line),
                peak: AtomicF32::zero(),
                capturing: AtomicBool::new(true),
                playing: AtomicBool::new(true),
            });
            let capture_client: IAudioCaptureClient = cap.client.GetService()?;
            let render_client: IAudioRenderClient = out.client.GetService()?;
            let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
                std::thread::Builder::new().name(name.into()).spawn(move || {
                    mta();
                    run();
                })
            };
            // WASAPI clients may be used from any thread of the multithreaded apartment
            let (s, job) = (sh.clone(), Sendable((cap.clone(), capture_client)));
            let capture = spawn("audio capture", Box::new(move || {
                let (stream, service) = job.into();
                let _ = capture_loop(&s, &stream, &service, format);
                let _ = stream.client.Stop();
            }))?;
            let (s, job) = (sh.clone(), Sendable((out.clone(), render_client)));
            let output = spawn("audio output", Box::new(move || {
                let (stream, service) = job.into();
                let _ = output_loop(&s, &stream, &service, format, &mut 0);
                let _ = stream.client.Stop();
            }))?;
            Ok(Self {
                sh,
                label: format!("{in_label} -> {out_label}"),
                capture: Some(capture),
                output: Some(output),
                streams: Some(Sendable((cap, out))),
            })
        }
    }

    /// The measured video delay (ms); DelayLine::follow decides when to move (at most once a second, only over 2 ms)
    pub fn set_video_delay(&self, ms: f64) {
        lock(&self.sh.line).follow(ms, tick64());
    }

    /// (delay heard, cushion, underruns, peak dB) for the stats
    pub fn stats(&self) -> (f64, f64, u32, f32) {
        let peak = self.sh.peak.get();
        let db = if peak <= 0.00001 { -99.0 } else { 20.0 * peak.log10() };
        let l = lock(&self.sh.line);
        (l.current_ms(), l.cushion_ms, l.underruns, db)
    }
}

/// --audiooutput: the output half of the bridge on the default device for a second, with nothing in the delay line, so it
/// plays silence. No capture endpoint is touched. Returns what it opened and how many times the device asked for sound.
pub fn output_test() -> anyhow::Result<String> {
    let dev = unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
    let (out, mix) = unsafe { open(&dev, None, OUTPUT_MS)? };
    let format = unsafe { read_format(mix) };
    unsafe { CoTaskMemFree(Some(mix.cast())) };
    let format = format?;
    let sh = Shared {
        line: Mutex::new(DelayLine::new(format.channels, format.rate)),
        peak: AtomicF32::zero(),
        capturing: AtomicBool::new(false),
        playing: AtomicBool::new(true),
    };
    let service: IAudioRenderClient = unsafe { out.client.GetService()? };
    let mut played = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            sleep_ms(1000);
            sh.playing.store(false, Ordering::Release);
        });
        unsafe { output_loop(&sh, &out, &service, format, &mut played) }
    })?;
    unsafe { out.client.Stop()? };
    Ok(format!(
        "{}: {} channels, {} Hz, float {}, buffer {} frames; {played} frames of silence taken in a second",
        name_of(&dev), format.channels, format.rate, format.float, out.frames
    ))
}

impl Drop for AudioBridge {
    fn drop(&mut self) {
        self.sh.playing.store(false, Ordering::Release);
        if let Some(t) = self.output.take() {
            let _ = t.join();
        }
        self.sh.capturing.store(false, Ordering::Release);
        // give the driver's in-flight audio transfers time to complete before the stream is released
        sleep_ms(200);
        if let Some(t) = self.capture.take() {
            let _ = t.join();
        }
        if let Some(s) = self.streams.take() {
            let (cap, out) = s.into();
            for s in [cap, out] {
                drop(s.client);
                unsafe {
                    let _ = CloseHandle(s.event);
                }
            }
        }
    }
}

unsafe fn capture_loop(sh: &Shared, s: &Stream, service: &IAudioCaptureClient, fmt: Format) -> windows::core::Result<()> {
    let mut tmp: Vec<f32> = Vec::new();
    unsafe {
        s.client.Start()?;
        while sh.capturing.load(Ordering::Acquire) {
            WaitForSingleObject(s.event, s.timeout);
            if !sh.capturing.load(Ordering::Acquire) {
                break;
            }
            tmp.clear();
            while service.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                service.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize * fmt.channels;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    tmp.resize(tmp.len() + n, 0.0);
                } else if fmt.float {
                    tmp.extend((0..n).map(|i| data.cast::<f32>().add(i).read_unaligned()));
                } else {
                    tmp.extend((0..n).map(|i| data.cast::<i16>().add(i).read_unaligned() as f32 / 32768.0));
                }
                service.ReleaseBuffer(frames)?;
            }
            if tmp.is_empty() {
                continue;
            }
            lock(&sh.line).write(&tmp);
            sh.peak.set(tmp.iter().fold(0.0, |m, v| m.max(v.abs())));
        }
    }
    Ok(())
}

/// played: frames given to the device
unsafe fn output_loop(sh: &Shared, s: &Stream, service: &IAudioRenderClient, fmt: Format, played: &mut u64) -> windows::core::Result<()> {
    let mut tmp: Vec<f32> = Vec::new();
    let mut fill = |frames: u32| unsafe {
        let out = service.GetBuffer(frames)?;
        tmp.resize(frames as usize * fmt.channels, 0.0);
        lock(&sh.line).read(&mut tmp);
        if fmt.float {
            std::ptr::copy_nonoverlapping(tmp.as_ptr().cast::<u8>(), out, tmp.len() * 4);
        } else {
            for (i, v) in tmp.iter().enumerate() {
                out.cast::<i16>().add(i).write_unaligned((v * 32768.0).clamp(-32768.0, 32767.0) as i16);
            }
        }
        *played += frames as u64;
        service.ReleaseBuffer(frames, 0)
    };
    unsafe {
        fill(s.frames)?;
        s.client.Start()?;
        while sh.playing.load(Ordering::Acquire) {
            WaitForSingleObject(s.event, s.timeout);
            if !sh.playing.load(Ordering::Acquire) {
                break;
            }
            let free = s.frames - s.client.GetCurrentPadding()?;
            if free > 10 {
                fill(free)?;
            }
        }
    }
    Ok(())
}
