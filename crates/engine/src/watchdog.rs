//! ReadSample blocks for ever when the card hands out nothing, which happened live after a quick close and reopen (the
//! HD60 S was still being released): the preview stayed black with no message (CaptureWatchdog.cs). If no sample comes for
//! 3 s, the card's audio is closed and then the source is shut down from here; ReadSample then fails and the capture loop
//! reopens the device.
//! Its long-lived thread also keeps the screen on while there is a picture to look at: the controller talks to the
//! console, not the PC, so Windows saw no input and turned the display off mid-game after its idle time.

use crate::engine::Shared;
use crate::util::{Sendable, lock, sleep_ms, tick64};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex};
use windows::Win32::Media::MediaFoundation::IMFMediaSource;
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

/// No sample for this long: the card is stuck
const STUCK_MS: i64 = 3000;
/// The screen stays on this long after the last frame, so a reopened card or a loading console does not turn it off
const AWAKE_MS: i64 = 60_000;

static SOURCE: Mutex<Option<Sendable<IMFMediaSource>>> = Mutex::new(None);
/// tick64 of the last ReadSample that returned, and of the last one with a frame (0 = none yet)
static LAST: AtomicI64 = AtomicI64::new(0);
static FRAME: AtomicI64 = AtomicI64::new(0);
static PAUSED: AtomicI32 = AtomicI32::new(0);
static FIRED: AtomicBool = AtomicBool::new(false);

/// Watches the source while the returned guard lives. Dropping the guard lets go of the source: a reference kept here
/// would hold the card open and make the next opening fail as busy.
pub struct Watch;
impl Drop for Watch {
    fn drop(&mut self) {
        *lock(&SOURCE) = None;
    }
}

pub fn opened(source: &IMFMediaSource) -> Watch {
    LAST.store(tick64(), Release);
    *lock(&SOURCE) = Some(Sendable(source.clone()));
    Watch
}

/// ReadSample returned, with a frame or without
pub fn sample(frame: bool) {
    let now = tick64();
    LAST.store(now, Release);
    if frame {
        FRAME.store(now, Release);
    }
}

/// A new try at opening the card begins
pub fn clear() {
    FIRED.store(false, Release);
}

/// Whether the source was shut down from here in this try
pub fn fired() -> bool {
    FIRED.load(Acquire)
}

/// The capture thread is busy with something long (loading the model), so nobody reads samples: that is not the card's
/// fault. Counts again from the moment this is dropped.
pub struct Pause;
impl Drop for Pause {
    fn drop(&mut self) {
        LAST.store(tick64(), Release);
        PAUSED.fetch_sub(1, AcqRel);
    }
}

pub fn pause() -> Pause {
    PAUSED.fetch_add(1, AcqRel);
    Pause
}

fn stuck(now: i64) -> bool {
    PAUSED.load(Acquire) == 0 && now - LAST.load(Acquire) >= STUCK_MS
}

/// Frames came lately and there is a window to see them in
fn awake(now: i64, last_frame: i64, visible: bool) -> bool {
    visible && last_frame != 0 && now - last_frame < AWAKE_MS
}

/// The watching thread, for the whole run of the program
pub fn start(sh: Arc<Shared>) -> std::io::Result<()> {
    let run = move || {
        let mut on = false;
        while sh.running() {
            sleep_ms(500);
            {
                // held over the closing of the audio: the capture thread does not go on to reopen the card meanwhile
                let mut s = lock(&SOURCE);
                if s.is_some() && stuck(tick64()) {
                    sh.audio.video_down();
                    if stuck(tick64()) {
                        // still nothing after that second
                        FIRED.store(true, Release);
                        let _ = unsafe { s.take().unwrap().into().Shutdown() };
                    }
                }
            }
            let want = awake(tick64(), FRAME.load(Acquire), sh.visible());
            if want != on {
                on = want;
                let keep = if on { ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { Default::default() };
                unsafe { SetThreadExecutionState(ES_CONTINUOUS | keep) };
            }
        }
    };
    std::thread::Builder::new().name("capture watchdog".into()).spawn(run).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_stays_on_only_with_a_picture() {
        assert!(!awake(1_000_000, 0, true), "never a frame");
        assert!(awake(1_000_000, 999_990, true));
        assert!(!awake(1_000_000, 999_990, false), "minimized");
        assert!(!awake(1_000_000, 900_000, true), "no signal for over a minute");
    }

    #[test]
    fn a_pause_is_not_a_stuck_card() {
        let now = tick64();
        LAST.store(now - 5000, Release);
        assert!(stuck(now));
        let p = pause();
        assert!(!stuck(now));
        drop(p);
        assert!(!stuck(tick64()));
    }
}
