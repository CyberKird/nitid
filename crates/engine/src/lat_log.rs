//! Latency measurement (settings: Latency log, Latency marker; LatLog.cs). One CSV row per presented frame in the data
//! folder's latency.csv and a p50/p95/p99 summary in latency-summary.txt when logging stops or Nitid closes. All times are
//! Pacer ms (QPC), so the columns subtract directly. Off by default: nothing is written and no frame pays for it.
//!   arrival_ms     the card delivered the real frame (driver timestamp mapped to QPC, before any smoothing)
//!   fg_start_ms    real row: the scheduler began handling it. generated row: the model/warp run began
//!   gen_ready_ms   generated row only: that run finished on the GPU
//!   plan_ms        the time the scheduler planned the present for
//!   wait_ms        time spent on the waitable swap chain handle before drawing (0 when it is off)
//!   present_ms     Present returned
//!   display_ms     DXGI frame statistics: when that present reached the screen (empty when the driver gave no report)
//! kind: R real frame, G generated, D direct (pass-through or frame generation off). src_id is the newest real frame the
//! row shows. mode: output rate, grid, how Windows presents, waitable on/off.

use crate::settings::data_dir;
use crate::stats_log;
use crate::util::lock;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

static ON: AtomicBool = AtomicBool::new(false);
static MARKER: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    ON.load(Ordering::Acquire)
}
pub fn marker() -> bool {
    MARKER.load(Ordering::Acquire)
}
pub fn set_marker(on: bool) {
    MARKER.store(on, Ordering::Release);
}

/// A presented frame. count = DXGI present count (to join the screen report), src = newest real frame it shows (-1: none)
#[derive(Clone)]
pub struct Row {
    pub seq: i64,
    pub kind: char,
    pub src: i64,
    pub t: f32,
    pub gen_start: f64,
    pub gen_ready: f64,
    pub plan: f64,
    pub wait: f64,
    pub present: f64,
    pub count: u32,
}

struct Pending {
    row: Row,
    mode: String,
    arrival: f64,
    fg_start: f64,
}

/// arrival->present, present->display, arrival->display
type Series = [Vec<f64>; 3];

struct State {
    w: Option<BufWriter<std::fs::File>>,
    /// the self-test points it elsewhere
    dir: Option<PathBuf>,
    mode: String,
    reals: HashMap<i64, (f64, f64)>,
    pending: VecDeque<Pending>,
    stat: Vec<(char, Series)>,
    rows: u64,
    null: u64,
    back: u64,
    jump: u64,
    reject: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Per series: about 80 minutes at 120 fps
const CAP: usize = 600_000;

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut s = lock(&STATE);
    f(s.get_or_insert_with(|| State {
        w: None,
        dir: None,
        mode: String::new(),
        reals: HashMap::new(),
        pending: VecDeque::new(),
        stat: Vec::new(),
        rows: 0,
        null: 0,
        back: 0,
        jump: 0,
        reject: 0,
    }))
}

pub fn set_mode(mode: String) {
    with(|s| s.mode = mode);
}

/// Turn logging on or off (called on every settings change and at shutdown; same state = nothing to do)
pub fn enable(on: bool) {
    with(|s| {
        if on == s.w.is_some() {
            return;
        }
        if !on {
            s.close();
            return;
        }
        let dir = s.dir();
        let _ = std::fs::create_dir_all(&dir);
        let csv = dir.join("latency.csv");
        if csv.exists() {
            let _ = std::fs::copy(&csv, dir.join("latency.prev.csv"));
        }
        let Ok(f) = std::fs::File::create(&csv) else { return };
        let mut w = BufWriter::with_capacity(1 << 16, f);
        let _ = w.write_all(b"seq,kind,src_id,t,mode,arrival_ms,fg_start_ms,gen_ready_ms,plan_ms,wait_ms,present_ms,present_count,display_ms,arrival_to_present,present_to_display,arrival_to_display\n");
        s.w = Some(w);
        (s.rows, s.null, s.back, s.jump, s.reject) = (0, 0, 0, 0, 0);
        s.stat.clear();
        s.reals.clear();
        s.pending.clear();
        ON.store(true, Ordering::Release);
    });
}

/// A real frame was taken in (scheduler): its arrival and the moment the work on it began
pub fn real(id: i64, arrival: f64, start: f64) {
    with(|s| {
        if s.w.is_some() {
            s.reals.insert(id, (arrival, start));
            if s.reals.len() > 64 {
                s.reals.retain(|k, _| k + 32 >= id);
            }
        }
    });
}

pub fn presented(row: Row) {
    with(|s| {
        if s.w.is_none() {
            return;
        }
        let a = s.reals.get(&row.src).copied();
        let mut p = Pending { mode: s.mode.clone(), arrival: f64::NAN, fg_start: f64::NAN, row };
        match (p.row.kind, a) {
            ('D', _) => {
                p.arrival = p.row.gen_start; // direct rows pass their capture time in gen_start
            }
            ('R', Some((arrival, start))) => {
                p.arrival = arrival;
                p.fg_start = start;
            }
            (_, a) => {
                p.fg_start = p.row.gen_start;
                p.arrival = a.map_or(f64::NAN, |a| a.0);
            }
        }
        s.pending.push_back(p);
        if s.pending.len() > 128 {
            s.write_first(f64::NAN); // the report never came: write it without a screen time
        }
    });
}

/// A frame shown without the model (pass-through, frame generation off)
pub fn direct(seq: i64, arrival: f64, present: f64, count: u32) {
    let nan = f64::NAN;
    presented(Row { seq, kind: 'D', src: -1, t: f32::NAN, gen_start: arrival, gen_ready: nan, plan: nan, wait: 0.0, present, count });
}

/// DXGI says present #count reached the screen at ms (QPC). Rows up to that count are final (earlier ones were never
/// reported)
pub fn displayed(count: u32, ms: f64) {
    with(|s| {
        if s.w.is_none() || count == 0 {
            return;
        }
        while let Some(c) = s.pending.front().map(|p| p.row.count).filter(|c| *c != 0 && *c <= count) {
            s.write_first(if c == count { ms } else { f64::NAN });
        }
    });
}

/// Why a screen report was not usable (n = none, b = backwards, j = jump, else out of range)
pub fn report_issue(what: char) {
    with(|s| match what {
        'n' => s.null += 1,
        'b' => s.back += 1,
        'j' => s.jump += 1,
        _ => s.reject += 1,
    });
}

pub fn issue_note() -> String {
    with(|s| format!("dxgi stats null {} back {} jump {} reject {}", s.null, s.back, s.jump, s.reject))
}

/// Once a second from the capture loop: push buffered rows to disk
pub fn tick() {
    with(|s| {
        if let Some(w) = &mut s.w {
            let _ = w.flush();
        }
    });
}

fn f3(v: f64) -> String {
    if v.is_nan() { String::new() } else { format!("{v:.3}") }
}

impl State {
    fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(data_dir)
    }

    fn write_first(&mut self, display: f64) {
        let Some(p) = self.pending.pop_front() else { return };
        let Some(w) = &mut self.w else { return };
        let r = &p.row;
        let (a2p, p2d, a2d) = (r.present - p.arrival, display - r.present, display - p.arrival);
        let t = if r.t.is_nan() { String::new() } else { format!("{:.3}", r.t) };
        let _ = writeln!(
            w,
            "{},{},{},{t},{},{},{},{},{},{},{},{},{},{},{},{}",
            r.seq, r.kind, r.src, p.mode, f3(p.arrival), f3(p.fg_start), f3(r.gen_ready), f3(r.plan), f3(r.wait),
            f3(r.present), r.count, f3(display), f3(a2p), f3(p2d), f3(a2d)
        );
        self.rows += 1;
        let i = self.stat.iter().position(|(k, _)| *k == r.kind).unwrap_or_else(|| {
            self.stat.push((r.kind, Default::default()));
            self.stat.len() - 1
        });
        for (l, v) in self.stat[i].1.iter_mut().zip([a2p, p2d, a2d]) {
            if v > -1000.0 && v < 10000.0 && l.len() < CAP {
                l.push(v);
            }
        }
    }

    fn close(&mut self) {
        ON.store(false, Ordering::Release);
        while !self.pending.is_empty() {
            self.write_first(f64::NAN);
        }
        let Some(mut w) = self.w.take() else { return };
        let _ = w.flush();
        let text = self.summary();
        let _ = std::fs::write(self.dir().join("latency-summary.txt"), &text);
        if self.dir.is_none() {
            stats_log::stats(&format!("latency log closed: {}", text.replace('\n', " | ")));
        }
    }

    /// p50 / p95 / p99 of the three intervals per frame kind, plus how trustworthy the screen times were
    fn summary(&self) -> String {
        let mut o = format!("Nitid latency summary, {} frames, file {}\n", self.rows, self.dir().join("latency.csv").display());
        for (kind, label) in [('R', "real"), ('G', "generated"), ('D', "direct")] {
            let Some((_, s)) = self.stat.iter().find(|(k, _)| *k == kind) else { continue };
            for (l, name) in s.iter().zip(["arrival -> present", "present -> screen", "arrival -> screen"]) {
                let p = |q: f64| if l.is_empty() { "NaN".to_string() } else { format!("{:.2}", crate::util::pct(l, q)) };
                let _ = writeln!(o, "{label:<9} {name:<19} n {:>6}  p50 {}  p95 {}  p99 {} ms", l.len(), p(0.5), p(0.95), p(0.99));
            }
        }
        let _ = writeln!(
            o,
            "screen reports: null {}, backwards {}, skipped {}, out of range {}; monitors {}",
            self.null, self.back, self.jump, self.reject, unsafe { GetSystemMetrics(SM_CMONITORS) }
        );
        o.push_str("arrival = the card delivered the frame; screen = DXGI frame statistics (no camera). Photon time needs the marker and a 240 fps camera.\n");
        o
    }
}

// ---- marker: 16 squares in the top-left corner, the presented frame's seq in binary (bit 15 first, white = 1) ----
pub fn marker_size(buffer_height: i32) -> i32 {
    (buffer_height / 135).max(8)
}

/// (x, y, w, h) of the squares that are one (or zero)
pub fn marker_rects(seq: i64, buffer_width: i32, buffer_height: i32, ones: bool) -> Vec<(i32, i32, i32, i32)> {
    let sz = marker_size(buffer_height);
    (0..16)
        .filter(|i| (((seq >> (15 - i)) & 1) != 0) == ones && (i + 1) * sz <= buffer_width)
        .map(|i| (i * sz, 0, sz, sz))
        .collect()
}

/// --latsynth <dir>: writes a synthetic session and checks the file
pub fn self_test(dir: &Path) -> i32 {
    let _ = std::fs::create_dir_all(dir);
    with(|s| s.dir = Some(dir.to_path_buf()));
    let mut fails: Vec<String> = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            fails.push(what);
        }
    };

    // synthetic 30 fps source shown at 120 fps: real frame, then 3 generated; known intervals
    enable(true);
    set_mode("fg120-free-dir".into());
    let (mut seq, mut count) = (0i64, 0u32);
    for n in 0..500i64 {
        let arrival = 1000.0 + n as f64 * 33.333;
        real(n, arrival, arrival + 0.5);
        for k in 0..4 {
            let plan = arrival + 40.0 + k as f64 * 8.333;
            let present = plan + 0.2;
            count += 1;
            // real: 41.2 ms from arrival to present; generated: started at plan - 6, ready 3 ms later; screen 4.0 ms after
            let (kind, t) = if k == 0 { ('R', f32::NAN) } else { ('G', k as f32 * 0.25) };
            presented(Row { seq, kind, src: n, t, gen_start: plan - 6.0, gen_ready: plan - 3.0, plan, wait: 0.0, present, count });
            seq += 1;
            if !count.is_multiple_of(7) {
                displayed(count, present + 4.0); // every 7th report missing: that row is written without a screen time
            }
        }
        if n % 100 == 0 {
            count += 1;
            direct(seq, arrival, arrival + 12.0, count); // a few direct rows
            seq += 1;
            displayed(count, arrival + 16.0);
        }
    }
    report_issue('n');
    report_issue('r');
    enable(false);

    let text = std::fs::read_to_string(dir.join("latency.csv")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    check(lines.len() == 1 + 500 * 4 + 5, format!("row count {}", lines.len()));
    check(text.starts_with("seq,kind,src_id,t,mode,arrival_ms"), "header".into());
    let cols: Vec<Vec<&str>> = lines.iter().skip(1).map(|l| l.split(',').collect()).collect();
    let first = cols.first().cloned().unwrap_or_default();
    check(first.len() == 16 && first[1] == "R" && first[4] == "fg120-free-dir", format!("first row shape {first:?}"));
    let made: Vec<_> = cols.iter().filter(|c| c.len() == 16 && c[1] == "G" && !c[12].is_empty()).collect();
    check(made.len() > 1000, format!("generated rows with a screen time {}", made.len()));
    let num = |s: &str| s.parse::<f64>().unwrap_or(f64::NAN);
    check(made.iter().all(|c| (num(c[14]) - 4.0).abs() < 0.01), "present->screen = 4.0".into());
    check(made.first().is_some_and(|c| (num(c[13]) - (40.0 + 8.333 + 0.2)).abs() < 0.01), "arrival->present of the first generated row".into());
    let sum = std::fs::read_to_string(dir.join("latency-summary.txt")).unwrap_or_default();
    check(["real", "generated", "p99", "direct"].iter().all(|w| sum.contains(w)), "summary text".into());
    check(sum.contains("present -> screen") && sum.contains("p50 4.00"), format!("summary p50 4.00:\n{sum}"));

    // marker: 0xA5A5 = 1010 0101 1010 0101
    let (ones, zeros) = (marker_rects(0xA5A5, 3840, 2160, true), marker_rects(0xA5A5, 3840, 2160, false));
    check(ones.len() == 8 && zeros.len() == 8, format!("marker split {}", ones.len()));
    check(ones[0] == (0, 0, 16, 16) && ones[1].0 == 2 * 16, "marker positions (4K squares are 16 px)".into());
    check(marker_size(1080) == 8, "1080p squares 8 px".into());

    println!("{sum}");
    if fails.is_empty() {
        println!("latsynth: PASS (csv + summary + marker)");
        return 0;
    }
    println!("latsynth: FAIL\n  {}", fails.join("\n  "));
    1
}
