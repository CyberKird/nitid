//! F9 (ClipGrab.cs): saves the last 32 real (new) frames from the card, about one second of a 30 fps game, as raw YUY2
//! 1920x1080 in the data folder's clips\clip_<time>.yuv (frames in order), so frame generation can be tuned on real footage.
//! Only with --dev, like F10 (fg/live.rs): it writes 133 MB, and keeping the frames costs as much memory and a copy of each.

use crate::{settings::data_dir, util};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};

const N: usize = 32;
/// The program was started with --dev
pub static DEV: AtomicBool = AtomicBool::new(false);
static RING: Mutex<VecDeque<Vec<u8>>> = Mutex::new(VecDeque::new());

pub fn add(frame: &[u8]) {
    if !DEV.load(Relaxed) {
        return;
    }
    let mut ring = util::lock(&RING);
    let mut b = if ring.len() == N { ring.pop_front().unwrap() } else { Vec::with_capacity(frame.len()) };
    b.clear();
    b.extend_from_slice(frame);
    ring.push_back(b);
}

pub fn save() {
    let frames: Vec<Vec<u8>> = util::lock(&RING).iter().cloned().collect();
    if frames.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let dir = data_dir().join("clips");
        let _ = std::fs::create_dir_all(&dir);
        let t = util::local_time();
        let name = format!("clip_{:04}{:02}{:02}_{:02}{:02}{:02}.yuv", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
        if let Ok(mut f) = std::fs::File::create(dir.join(name)) {
            for fr in &frames {
                let _ = f.write_all(fr);
            }
        }
    });
}
