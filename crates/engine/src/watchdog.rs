//! ReadSample blocks for ever when the card hands out nothing, which happened live after a quick close and reopen (the
//! HD60 S was still being released): the preview stayed black with no message (CaptureWatchdog.cs). If no sample comes for
//! 3 s, the source is shut down from here; ReadSample then fails and the capture loop reopens the device.
//! Its long-lived thread also keeps the screen on: the controller talks to the console, not the PC, so Windows saw no
//! input and turned the display off mid-game after its idle time.

use crate::util::{Sendable, lock, sleep_ms, tick64};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, Once};
use windows::Win32::Media::MediaFoundation::IMFMediaSource;
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

static SOURCE: Mutex<Option<Sendable<IMFMediaSource>>> = Mutex::new(None);
static LAST: AtomicI64 = AtomicI64::new(0);

/// Watches the source while the returned guard lives. Dropping the guard lets go of the source: a reference kept here
/// would hold the card open and make the next opening fail as busy.
pub struct Watch;
impl Drop for Watch {
    fn drop(&mut self) {
        *lock(&SOURCE) = None;
    }
}

pub fn opened(source: &IMFMediaSource) -> Watch {
    static START: Once = Once::new();
    sample();
    *lock(&SOURCE) = Some(Sendable(source.clone()));
    START.call_once(|| {
        let _ = std::thread::Builder::new().name("capture watchdog".into()).spawn(|| {
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
            loop {
                sleep_ms(500);
                let mut s = lock(&SOURCE);
                if s.is_some() && tick64() - LAST.load(Ordering::Acquire) >= 3000 {
                    let src = s.take().unwrap().into();
                    let _ = unsafe { src.Shutdown() };
                }
            }
        });
    });
    Watch
}

pub fn sample() {
    LAST.store(tick64(), Ordering::Release);
}
