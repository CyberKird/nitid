//! --cardsheet <out.png> <scale>: the card the picture shows for every cause of a missing picture, made up, on one page.
//! The second one is drawn as with the stats on and the mouse on its first button.

use super::*;
use crate::diagnose::{self, CaptureProblem};
use crate::pnp::{Device, State};

pub fn run(out: &Path, scale: f32) -> anyhow::Result<i32> {
    let card = |state| {
        let d = Device { id: r"USB\VID_0FD9&PID_0076\0".into(), name: "Game Capture HD60 S".into(), state, driver: "1.1.0.194".into() };
        diagnose::explain(Some(&d), &[], "HD60")
    };
    let error = |code: u32| CaptureProblem::from(windows::core::Error::from_hresult(windows::core::HRESULT(code as i32)).into());
    let problems = vec![
        card(State::Disabled),
        card(State::Disabled),
        card(State::NoDriver),
        card(State::Unplugged),
        card(State::Failed(43)),
        error(0xC00D3EA3),
        error(0x80070005),
        diagnose::no_signal(""),
        diagnose::black(),
        diagnose::explain(None, &[], "HD60"),
    ];
    let cards = engine::cards_for(problems, scale);
    let gap = (24.0 * scale) as i32;
    let cell = cards.iter().map(|c| c.w).max().unwrap_or(0) + gap;
    let rows: Vec<i32> = cards.chunks(2).map(|r| r.iter().map(|c| c.h).max().unwrap_or(0) + gap).collect();
    let (w, h) = (2 * cell + gap, rows.iter().sum::<i32>() + gap);
    let mut page = [0x30u8, 0x28, 0x22, 255].repeat((w * h) as usize);
    let mut y = gap;
    for (row, rh) in cards.chunks(2).zip(rows) {
        for (i, c) in row.iter().enumerate() {
            let x = gap + i as i32 * cell;
            for (k, src) in c.px.chunks_exact(4).enumerate() {
                let (cx, cy) = (x + k as i32 % c.w, y + k as i32 / c.w);
                let at = ((cy * w + cx) * 4) as usize;
                for (d, s) in page[at..at + 3].iter_mut().zip(src) {
                    *d = (*s as u32 + *d as u32 * (255 - src[3] as u32) / 255).min(255) as u8;
                }
            }
        }
        y += rh;
    }
    Ok(!gdi::save_png(w, h, &page, out) as i32)
}
