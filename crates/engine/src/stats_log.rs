//! One line per second of frame generation stats in the data folder's stats.log (StatsLog.cs), so pacing can be checked
//! while the user plays without the stats text. Starts over past 2 MB.

use crate::{settings::data_dir, util};

pub fn write(line: &str) {
    let path = data_dir().join("stats.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 2_000_000) {
        let _ = std::fs::remove_file(&path);
    }
    util::append(&path, &format!("{}  {line}\r\n", util::time()));
}
