//! The small log files in the data folder, written by a thread of their own: the capture and present threads never wait for
//! the disk. stats.log: one line per second of frame generation stats (Settings::stats_log), so pacing can be checked while
//! the user plays without the stats text. pacing.log: pacing and refresh changes. Each starts over past its size limit.

use crate::{settings::data_dir, util};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

enum Msg {
    Line { file: &'static str, limit: u64, text: String },
    Flush(Sender<()>),
}

fn send(m: Msg) {
    static TX: OnceLock<Mutex<Sender<Msg>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("logs".into()).spawn(move || {
            for m in rx {
                match m {
                    Msg::Line { file, limit, text } => {
                        let path = data_dir().join(file);
                        if std::fs::metadata(&path).is_ok_and(|m| m.len() > limit) {
                            let _ = std::fs::remove_file(&path);
                        }
                        util::append(&path, &text);
                    }
                    Msg::Flush(done) => drop(done.send(())),
                }
            }
        });
        Mutex::new(tx)
    });
    let _ = util::lock(tx).send(m);
}

pub fn stats(line: &str) {
    send(Msg::Line { file: "stats.log", limit: 2_000_000, text: format!("{}  {line}\r\n", util::time()) });
}

pub fn pacing(line: &str) {
    send(Msg::Line { file: "pacing.log", limit: 500_000, text: format!("{}  {line}\r\n", util::date_time()) });
}

/// Before the program ends: what was sent is on the disk (or half a second is over)
pub fn flush() {
    let (tx, rx) = channel();
    send(Msg::Flush(tx));
    let _ = rx.recv_timeout(Duration::from_millis(500));
}
