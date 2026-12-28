//! When the capture card's audio may be open. The card's driver serves video and audio from the same device and has
//! blue-screened the PC when both changed state together, so:
//!   it opens only after 6 s of video without a break, never while the video opens, fails or stands still;
//!   whoever is about to close the video (the capture loop, the watchdog, the exit) calls video_down first: the audio is
//!   closed there and gets half a second to settle before the video stream is touched.
//! Everything that touches the card's audio endpoint, listing the devices included, happens under one lock, so
//! video_down also waits for an opening that is under way.

use crate::util::{lock, sleep_ms, tick64};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering::*};

/// How long the video must have been arriving before anything touches the card's audio
const STEADY_MS: i64 = 6000;
/// A pause longer than this starts the count again
const GAP_MS: i64 = 500;
/// Between closing the audio and touching the video
const SETTLE_MS: i64 = 500;
/// The first wait after the audio failed to open or stopped by itself; it doubles up to the second
const RETRY_MS: (i64, i64) = (10_000, 320_000);

/// The video frames that arrive, as times of tick64
#[derive(Default)]
pub struct Flow {
    since: AtomicI64,
    last: AtomicI64,
}

impl Flow {
    pub fn frame(&self, now: i64) {
        if now - self.last.swap(now, AcqRel) > GAP_MS || self.since.load(Acquire) == 0 {
            self.since.store(now, Release);
        }
    }
    fn stop(&self) {
        self.since.store(0, Release);
    }
    /// A frame came within the last second
    pub fn live(&self, now: i64) -> bool {
        self.since.load(Acquire) != 0 && now - self.last.load(Acquire) < 1000
    }
    pub fn steady(&self, now: i64) -> bool {
        let since = self.since.load(Acquire);
        since != 0 && now - since > STEADY_MS && now - self.last.load(Acquire) <= GAP_MS
    }
}

/// The open audio stream of the card with its output (audio.rs, or a stand-in in the tests)
pub trait Bridge {
    /// Looks after the output, which may be reopened at any time. An error: the card's own stream has ended.
    fn tend(&mut self, output: &str) -> anyhow::Result<()>;
}

/// (input, output) of the settings
pub type Key = (String, String);

struct State<B> {
    bridge: Option<B>,
    key: Option<Key>,
    closed_at: i64,
    retry_at: i64,
    wait: i64,
    over: bool,
    note: String,
}

pub struct CardAudio<B> {
    pub flow: Flow,
    state: Mutex<State<B>>,
}

impl<B: Bridge> CardAudio<B> {
    pub fn new() -> Self {
        let state = State { bridge: None, key: None, closed_at: i64::MIN / 2, retry_at: 0, wait: 0, over: false, note: "audio off".into() };
        Self { flow: Flow::default(), state: Mutex::new(state) }
    }

    /// Called a few times a second. want: None = audio off.
    pub fn step(&self, want: Option<Key>, now: i64, open: impl FnOnce(&Key) -> anyhow::Result<B>) {
        let mut s = lock(&self.state);
        if s.over {
            return;
        }
        if s.key != want {
            // another output is the bridge's own business (tend): the card's stream stays open
            let same_input = s.key.as_ref().zip(want.as_ref()).is_some_and(|(a, b)| a.0 == b.0);
            if !same_input {
                s.close();
            }
            s.note = if want.is_some() { "audio: waiting for steady video" } else { "audio off" }.into();
            (s.key, s.retry_at, s.wait) = (want, 0, 0);
        }
        let Some(key) = s.key.clone() else { return };
        if let Some(b) = &mut s.bridge {
            if let Err(e) = b.tend(&key.1) {
                s.close();
                s.failed(now, e);
            }
        } else if now >= s.retry_at && self.flow.steady(now) {
            match open(&key) {
                Ok(b) => (s.bridge, s.wait) = (Some(b), 0),
                Err(e) => s.failed(now, e),
            }
        }
    }

    /// Before the video stream is closed or reopened, from any thread. Returns once the card's audio is closed and settled.
    pub fn video_down(&self) {
        self.flow.stop();
        let mut s = lock(&self.state);
        if s.close() {
            s.note = "audio: waiting for steady video".into();
        }
        (s.retry_at, s.wait) = (0, 0);
        let left = s.closed_at + SETTLE_MS - tick64();
        drop(s);
        if left > 0 {
            sleep_ms(left as u64);
        }
    }

    /// The same for good: the program closes
    pub fn shutdown(&self) {
        lock(&self.state).over = true;
        self.video_down();
    }

    /// Runs f while the video is steady and stays open; None when it is not steady
    pub fn while_steady<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let s = lock(&self.state);
        (!s.over && self.flow.steady(tick64())).then(f)
    }

    /// The bridge, else what to say about it. Never waits: None while it opens or closes.
    pub fn peek<R>(&self, f: impl FnOnce(Result<&B, &str>) -> R) -> Option<R> {
        let s = self.state.try_lock().ok()?;
        Some(f(s.bridge.as_ref().ok_or(&s.note)))
    }
}

impl<B> State<B> {
    /// Whether it was open
    fn close(&mut self) -> bool {
        let was = self.bridge.take().is_some(); // see AudioBridge::drop
        if was {
            self.closed_at = tick64();
        }
        was
    }

    fn failed(&mut self, now: i64, e: anyhow::Error) {
        self.wait = (self.wait * 2).clamp(RETRY_MS.0, RETRY_MS.1);
        self.retry_at = now + self.wait;
        self.note = format!("audio: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    type Log = Arc<Mutex<Vec<&'static str>>>;
    struct Fake(Log, bool);
    impl Bridge for Fake {
        fn tend(&mut self, output: &str) -> anyhow::Result<()> {
            lock(&self.0).push(if output == "b" { "output b" } else { "tend" });
            anyhow::ensure!(!self.1, "gone");
            Ok(())
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            lock(&self.0).push("audio closed");
        }
    }

    fn key(out: &str) -> Option<Key> {
        Some(("card".into(), out.into()))
    }

    /// 60 frames a second from t for ms, ending now-ish: returns the end
    fn frames(f: &Flow, t: i64, ms: i64) -> i64 {
        (0..=ms).step_by(16).for_each(|i| f.frame(t + i));
        t + ms
    }

    #[test]
    fn steady_means_without_a_break() {
        let f = Flow::default();
        assert!(!f.steady(100_000));
        let t = frames(&f, 100_000, 5000);
        assert!(!f.steady(t));
        let t = frames(&f, t + 700, 5000); // a stall of 0.7 s: from the start
        assert!(!f.steady(t));
        let t = frames(&f, t, 1100);
        assert!(f.steady(t));
        assert!(f.live(t) && !f.live(t + 1000) && !f.steady(t + 1000)); // nothing for a second
        f.stop();
        f.frame(t + 10);
        assert!(!f.steady(t + 10));
    }

    #[test]
    fn audio_closes_before_the_video_and_waits_for_it() {
        let log = Log::default();
        let a = CardAudio::new();
        let open = |bad| {
            let l = log.clone();
            move |_: &Key| {
                lock(&l).push("audio opened");
                Ok(Fake(l.clone(), bad))
            }
        };
        let now = tick64();
        a.step(key(""), now, open(false));
        assert!(lock(&log).is_empty(), "no video, no audio");
        let t = frames(&a.flow, now, 6100);
        a.step(key(""), t, open(false));
        a.step(key("b"), t, open(false)); // another output: the card's stream stays
        assert_eq!(*lock(&log), ["audio opened", "output b"]);

        let before = tick64();
        a.video_down();
        lock(&log).push("video closed");
        assert!(tick64() - before >= SETTLE_MS - 20);
        a.step(key("b"), t + 10, open(false));
        let t = frames(&a.flow, t + 1000, 5900);
        a.step(key("b"), t, open(false));
        assert_eq!(lock(&log)[2..], ["audio closed", "video closed"], "not before 6 s of the new video");
        let t = frames(&a.flow, t, 200);
        a.step(key("b"), t, open(true));
        assert_eq!(lock(&log)[4..], ["audio opened"]);

        // the card's stream ends by itself: closed, and tried again only after a wait
        a.step(key("b"), t, open(false));
        assert_eq!(lock(&log)[5..], ["output b", "audio closed"]);
        let t = frames(&a.flow, t, 9000);
        a.step(key("b"), t, open(false));
        assert_eq!(lock(&log).len(), 7);
        let t = frames(&a.flow, t, 1100);
        a.step(key("b"), t, open(false));
        assert_eq!(lock(&log)[7..], ["audio opened"]);

        a.shutdown();
        a.step(key("b"), t, open(false));
        assert_eq!(lock(&log)[8..], ["audio closed"], "nothing opens after the exit began");
    }

    #[test]
    fn closing_waits_for_an_opening_under_way() {
        let log = Log::default();
        let a = Arc::new(CardAudio::new());
        let t = frames(&a.flow, tick64(), 6100);
        let (a2, l) = (a.clone(), log.clone());
        let opening = std::thread::spawn(move || {
            a2.step(key(""), t, |_| {
                sleep_ms(300);
                lock(&l).push("audio opened");
                Ok(Fake(l.clone(), false))
            })
        });
        sleep_ms(100);
        a.video_down();
        lock(&log).push("video closed");
        opening.join().unwrap();
        assert_eq!(*lock(&log), ["audio opened", "audio closed", "video closed"]);
    }
}
