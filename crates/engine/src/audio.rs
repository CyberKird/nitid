//! Capture card audio -> speakers/headphones through WASAPI shared mode, delayed by the video delay (DelayLine) so sound
//! and picture line up (Audio.cs, AudioNames.cs). Played by this process, so Discord window share can carry it as
//! application audio.
//!
//! The Elgato driver has an audio bug that can blue-screen the PC, so the order here is not free to change: the bridge is
//! only opened once the video has been arriving steadily and closed before the video is (card_audio.rs), and closing stops
//! the output, then the capture, waits 200 ms for the driver's in-flight transfers and only then releases the streams.
//! The output side has nothing to do with the card: when its device goes away, or Windows gets another default device, only
//! the output is opened again.

use crate::card_audio::Bridge;
use crate::delay_line::DelayLine;
use crate::pnp;
use crate::settings::pick_audio_input;
use crate::util::{AtomicF32, Sendable, auto_reset_event, contains_ci, lock, mta, sleep_ms, tick64};
use anyhow::{Context, bail};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::GUID;

/// NAudio's buffer lengths: 20 ms on the capture side, 30 ms on the output side
const CAPTURE_MS: i64 = 20;
const OUTPUT_MS: i64 = 30;
/// How often the output is looked after
const TEND_MS: i64 = 1000;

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

/// The output to play on ("" = the Windows default): the device, its id and its name. Never touches a capture endpoint.
fn find_output(name: &str) -> anyhow::Result<(IMMDevice, String, String)> {
    let (dev, label) = if name.is_empty() {
        let d = unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)? };
        let n = name_of(&d);
        (d, n)
    } else {
        let mut all = endpoints(eRender)?.into_iter();
        all.find(|(_, n)| contains_ci(n, name)).with_context(|| format!("No audio output matching '{name}'."))?
    };
    let id = id_of(&dev)?;
    Ok((dev, id, label))
}

fn id_of(d: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let p = d.GetId()?;
        let id = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(id)
    }
}

/// The video device in use
#[derive(Clone, Default)]
pub struct Card {
    pub name: String,
    /// the physical card, to find its sound (pnp.rs)
    pub container: Option<GUID>,
}

impl Card {
    /// Whether an audio input is this card's: the same physical thing or, where Windows does not say, the same name.
    /// "Digital Audio Interface (Cam Link 4K)" is the usual form, the part in brackets being the device.
    fn owns(&self, input: &str, container: Option<GUID>) -> bool {
        if let (Some(a), Some(b)) = (self.container, container) {
            return a == b;
        }
        let device = input.rsplit_once('(').map_or("", |(_, d)| d.trim_end_matches(')').trim());
        !self.name.is_empty() && (contains_ci(input, &self.name) || device.len() > 3 && contains_ci(&self.name, device))
    }
}

/// The audio devices for the settings window
#[derive(Clone, PartialEq)]
pub struct Names {
    inputs: Vec<(String, Option<GUID>)>,
    pub outputs: Vec<String>,
}

impl Names {
    pub fn inputs(&self) -> Vec<String> {
        self.inputs.iter().map(|i| i.0.clone()).collect()
    }
    /// The input that belongs to the card
    pub fn own(&self, card: &Card) -> Option<usize> {
        self.inputs.iter().position(|(n, c)| card.owns(n, *c))
    }
}

/// Read off the UI thread, because the enumeration takes long and also touches the capture card's audio endpoint, then kept
/// until the settings window opens again
static NAMES: Mutex<Option<Names>> = Mutex::new(None);

pub fn names() -> Option<Names> {
    lock(&NAMES).clone()
}

fn inputs() -> windows::core::Result<Vec<(IMMDevice, (String, Option<GUID>))>> {
    let with_container = |(d, n): (IMMDevice, String)| {
        let c = id_of(&d).ok().and_then(|id| pnp::container_of_endpoint(&id));
        (d, (n, c))
    };
    Ok(endpoints(eCapture)?.into_iter().map(with_container).collect())
}

/// True when something changed
pub fn read_names() -> bool {
    let new = Names {
        inputs: inputs().unwrap_or_default().into_iter().map(|i| i.1).collect(),
        outputs: endpoints(eRender).unwrap_or_default().into_iter().map(|(_, n)| n).collect(),
    };
    let mut names = lock(&NAMES);
    let changed = names.as_ref() != Some(&new);
    *names = Some(new);
    changed
}

struct Stream {
    client: IAudioClient,
    event: HANDLE,
    frames: u32,
    /// how long to wait for the event before looking anyway, ms
    timeout: u32,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.event) };
    }
}

struct Shared {
    line: Mutex<DelayLine>,
    peak: AtomicF32,
    capturing: AtomicBool,
    /// Settings::gain, written by whoever changes the settings and read by the output thread. The card's side never sees it.
    gain: Arc<AtomicF32>,
}

/// The volume on its way to the wanted one: a jump would click
struct Fade(f32);
impl Fade {
    const FULL_MS: f32 = 20.0;

    fn apply(&mut self, samples: &mut [f32], fmt: Format, to: f32) {
        let step = 1000.0 / (Self::FULL_MS * fmt.rate as f32);
        for frame in samples.chunks_exact_mut(fmt.channels) {
            if self.0 == 1.0 && to == 1.0 {
                return; // full volume leaves the samples as they are
            }
            self.0 += (to - self.0).clamp(-step, step);
            frame.iter_mut().for_each(|v| *v *= self.0);
        }
    }
}

/// The output half: a thread that plays the delay line on one device
struct Output {
    playing: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// opened as the Windows default, and the device it was then
    default: bool,
    id: String,
    label: String,
}

pub struct AudioBridge {
    sh: Arc<Shared>,
    /// the card's mix format, as WASAPI gave it: the output takes it too, Windows converts it
    mix: Vec<u8>,
    format: Format,
    in_label: String,
    capture: Option<JoinHandle<()>>,
    // kept until the 200 ms after its thread was told to stop are over
    stream: Option<Arc<Sendable<Stream>>>,
    output: Option<Output>,
    /// the output of the settings, there or not
    wanted: String,
    /// why there is no output
    note: String,
    tended: i64,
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

/// The format's bytes, extension included, so it can be used after the mix format is freed
unsafe fn format_bytes(f: *const WAVEFORMATEX) -> Vec<u8> {
    unsafe { std::slice::from_raw_parts(f.cast::<u8>(), size_of::<WAVEFORMATEX>() + f.read_unaligned().cbSize as usize) }.to_vec()
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().name(name.into()).spawn(move || {
        mta();
        run();
    })
}

impl Output {
    fn open(name: &str, mix: &[u8], format: Format, sh: &Arc<Shared>) -> anyhow::Result<Output> {
        let (dev, id, label) = find_output(name)?;
        unsafe {
            let (stream, own) = open(&dev, Some(mix.as_ptr().cast()), OUTPUT_MS)?;
            CoTaskMemFree(Some(own.cast()));
            let service: IAudioRenderClient = stream.client.GetService()?;
            let playing = Arc::new(AtomicBool::new(true));
            // WASAPI clients may be used from any thread of the multithreaded apartment
            let (s, on, job) = (sh.clone(), playing.clone(), Sendable((stream, service)));
            let thread = spawn("audio output", move || {
                let (stream, service) = job.into();
                let _ = output_loop(&s, &on, &stream, &service, format, &mut 0); // ends by itself when the device goes away
                let _ = stream.client.Stop();
            })?;
            Ok(Output { playing, thread: Some(thread), default: name.is_empty(), id, label })
        }
    }

    fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Windows has another default device now
    fn elsewhere(&self) -> bool {
        let now = || unsafe { enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia).and_then(|d| id_of(&d)) };
        self.default && now().is_ok_and(|id| id != self.id)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.playing.store(false, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl AudioBridge {
    /// in_name, out_name: from the settings (settings::pick_audio_input; "" output = Windows default)
    pub fn new(card: &Card, in_name: &str, out_name: &str, video_delay_ms: f64, gain: Arc<AtomicF32>) -> anyhow::Result<Self> {
        find_output(out_name)?; // nothing to play on: leave the card alone
        let (mut devices, list): (Vec<_>, Vec<_>) = inputs()?.into_iter().unzip();
        let names = Names { inputs: list, outputs: Vec::new() };
        let mut labels = names.inputs();
        let at = pick_audio_input(&labels, names.own(card), in_name).context("choose the card's sound under Input (F2)")?;
        let (in_dev, in_label) = (devices.swap_remove(at), labels.swap_remove(at));
        unsafe {
            let (stream, mix) = open(&in_dev, None, CAPTURE_MS)?;
            let (format, bytes) = (read_format(mix), format_bytes(mix));
            CoTaskMemFree(Some(mix.cast()));
            let format = format?;
            let mut line = DelayLine::new(format.channels, format.rate);
            line.delay_ms = video_delay_ms.clamp(0.0, 250.0) as f32;
            let sh = Arc::new(Shared { line: Mutex::new(line), peak: AtomicF32::zero(), capturing: AtomicBool::new(true), gain });
            let service: IAudioCaptureClient = stream.client.GetService()?;
            let stream = Arc::new(Sendable(stream));
            let (s, job) = (sh.clone(), Sendable((stream.clone(), service)));
            let capture = spawn("audio capture", move || {
                let (stream, service) = job.into();
                let _ = capture_loop(&s, stream.get(), &service, format);
                let _ = stream.get().client.Stop();
            })?;
            let mut b = Self {
                sh,
                mix: bytes,
                format,
                in_label,
                capture: Some(capture),
                stream: Some(stream),
                output: None,
                wanted: String::new(),
                note: String::new(),
                tended: 0,
            };
            b.open_output(out_name);
            Ok(b)
        }
    }

    fn open_output(&mut self, name: &str) {
        self.wanted = name.into();
        self.output = None; // first: a device in exclusive use by us would refuse the second one
        lock(&self.sh.line).restart();
        match Output::open(name, &self.mix, self.format, &self.sh) {
            Ok(o) => (self.output, self.note) = (Some(o), String::new()),
            Err(e) => self.note = format!("audio: {e:#}"),
        }
    }

    /// Why nothing is heard, or the devices in use
    pub fn note(&self) -> Result<String, &str> {
        self.output.as_ref().map(|o| format!("{} -> {}", self.in_label, o.label)).ok_or(&self.note)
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
        gain: Arc::new(AtomicF32::new(0.5)),
    };
    let playing = AtomicBool::new(true);
    let service: IAudioRenderClient = unsafe { out.client.GetService()? };
    let mut played = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            sleep_ms(1000);
            playing.store(false, Ordering::Release);
        });
        unsafe { output_loop(&sh, &playing, &out, &service, format, &mut played) }
    })?;
    unsafe { out.client.Stop()? };
    Ok(format!(
        "{}: {} channels, {} Hz, float {}, buffer {} frames; {played} frames of silence taken in a second",
        name_of(&dev), format.channels, format.rate, format.float, out.frames
    ))
}

impl Bridge for AudioBridge {
    fn tend(&mut self, output: &str) -> anyhow::Result<()> {
        if self.capture.as_ref().is_none_or(|t| t.is_finished()) {
            bail!("the card's sound stopped");
        }
        if self.wanted == output && tick64() - self.tended < TEND_MS {
            return Ok(());
        }
        self.tended = tick64();
        if self.output.as_ref().is_none_or(|o| self.wanted != output || o.ended() || o.elsewhere()) {
            self.open_output(output);
        }
        Ok(())
    }
}

/// --audiooutput, second half: the output is lost and changed under a bridge whose card is only a thread, with nothing in
/// the delay line, so what plays is silence. Returns what happened, or what went wrong.
pub fn reopen_test() -> anyhow::Result<String> {
    let dev = find_output("")?.0;
    let (stream, mix) = unsafe { open(&dev, None, OUTPUT_MS)? };
    let (format, bytes) = unsafe { (read_format(mix), format_bytes(mix)) };
    unsafe { CoTaskMemFree(Some(mix.cast())) };
    drop(stream);
    let format = format?;
    let line = Mutex::new(DelayLine::new(format.channels, format.rate));
    let sh = Arc::new(Shared { line, peak: AtomicF32::zero(), capturing: AtomicBool::new(true), gain: Arc::new(AtomicF32::new(1.0)) });
    let s = sh.clone();
    let capture = spawn("stand-in for the card", move || {
        while s.capturing.load(Ordering::Acquire) {
            sleep_ms(10);
        }
    })?;
    let mut b = AudioBridge {
        sh,
        mix: bytes,
        format,
        in_label: "stand-in".into(),
        capture: Some(capture),
        stream: None,
        output: None,
        wanted: String::new(),
        note: String::new(),
        tended: 0,
    };
    let runs = |b: &AudioBridge| b.output.as_ref().is_some_and(|o| !o.ended());
    b.tend("")?;
    sleep_ms(200);
    anyhow::ensure!(runs(&b), "did not open: {:?}", b.note());
    b.output.as_ref().unwrap().playing.store(false, Ordering::Release); // the thread ends, as when the device goes away
    sleep_ms(200);
    anyhow::ensure!(!runs(&b), "the output thread goes on");
    b.tended = 0;
    b.tend("")?;
    sleep_ms(200);
    anyhow::ensure!(runs(&b), "not reopened after it was lost");
    b.output.as_mut().unwrap().id = "another default device".into();
    b.tended = 0;
    b.tend("")?;
    anyhow::ensure!(b.output.as_ref().is_some_and(|o| o.id != "another default device"), "does not follow the default device");
    b.tend("no such output")?;
    anyhow::ensure!(b.output.is_none() && b.note().is_err(), "a missing output goes unnoticed");
    b.tend("")?;
    sleep_ms(200);
    anyhow::ensure!(runs(&b), "does not come back from a missing output");
    anyhow::ensure!(b.capture.as_ref().is_some_and(|t| !t.is_finished()), "the card's side was touched");
    Ok(format!("lost, moved, missing and back, the card's side left alone ({})", b.note().unwrap_or_default()))
}

impl Drop for AudioBridge {
    fn drop(&mut self) {
        self.output = None;
        self.sh.capturing.store(false, Ordering::Release);
        // give the driver's in-flight audio transfers time to complete before the stream is released
        sleep_ms(200);
        if let Some(t) = self.capture.take() {
            let _ = t.join();
        }
        self.stream = None;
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
unsafe fn output_loop(
    sh: &Shared, playing: &AtomicBool, s: &Stream, service: &IAudioRenderClient, fmt: Format, played: &mut u64,
) -> windows::core::Result<()> {
    let mut tmp: Vec<f32> = Vec::new();
    let mut fade = Fade(sh.gain.get());
    let mut fill = |frames: u32| unsafe {
        let out = service.GetBuffer(frames)?;
        tmp.resize(frames as usize * fmt.channels, 0.0);
        lock(&sh.line).read(&mut tmp);
        fade.apply(&mut tmp, fmt, sh.gain.get());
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
        while playing.load(Ordering::Acquire) {
            WaitForSingleObject(s.event, s.timeout);
            if !playing.load(Ordering::Acquire) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_of_the_card() {
        let (a, b) = (Some(GUID::from_u128(1)), Some(GUID::from_u128(2)));
        let card = |name: &str, container| Card { name: name.into(), container };
        let link = card("Cam Link 4K", a);
        assert!(link.owns("Digital Audio Interface (USB Audio)", a) && !link.owns("Digital Audio Interface (Cam Link 4K)", b));
        assert!(link.owns("Digital Audio Interface (Cam Link 4K)", None));
        let hd60 = card("Game Capture HD60 S", None);
        assert!(hd60.owns("Game Capture HD60 S Audio (Game Capture HD60 S)", None));
        assert!(!hd60.owns("Microphone (UGREEN Camera)", None) && !hd60.owns("Line In", None) && !Card::default().owns("Line In", None));
    }

    #[test]
    fn volume_fades_and_full_volume_changes_nothing() {
        let fmt = Format { channels: 2, rate: 48000, float: true };
        let sound: Vec<f32> = (0..960 * 2).map(|i| (i as f32 * 0.01).sin() * 0.3).collect();
        let mut fade = Fade(1.0);
        let mut s = sound.clone();
        fade.apply(&mut s, fmt, 1.0);
        assert_eq!(s, sound);

        let mut s = vec![1.0f32; 1200 * 2];
        fade.apply(&mut s, fmt, 0.0);
        let steepest = s.windows(4).map(|w| (w[0] - w[2]).abs()).fold(0.0, f32::max);
        assert!(steepest < 0.0011 && s[0] == s[1], "no click, both channels alike ({steepest})");
        assert!(s[2 * 900] > 0.0 && s[2 * 961..].iter().all(|v| *v == 0.0), "silent after 20 ms");

        let mut s = sound.clone();
        fade.apply(&mut s, fmt, 1.0);
        let mut s = sound.clone();
        fade.apply(&mut s, fmt, 1.0);
        assert_eq!(s, sound, "back to exactly the sound of the card");
    }
}
