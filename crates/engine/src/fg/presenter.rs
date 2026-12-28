//! Present thread for frame generation (FgPresenter.cs). The capture thread makes pictures ahead of time into ring slots
//! and queues them here with the exact time each must appear; this thread only waits (pacer) and presents, so a model run
//! never delays a present and the output cadence stays even. Images are ring numbers (see render::RING): a slot is busy
//! until its present is done.

use crate::lat_log::{self, Row};
use crate::pacer::{self, Cadence, Jitter};
use crate::render::RING;
use crate::util::{boost_thread, lock, pct, tick64};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// What presents: the renderer, or the simulated screen of the self-test
pub trait Screen: Send {
    /// Draw the image into the back buffer (ahead of time). seq: number of the frame, shown by the latency marker.
    fn prepare(&mut self, image: usize, seq: i64);
    /// Present it (at the exact time)
    fn flip(&mut self);
    /// Waitable swap chain: blocks until Windows can take a frame, returns ms waited
    fn wait_frame(&mut self) -> f64 {
        0.0
    }
    fn present_count(&self) -> u32 {
        0
    }
    /// Driver report of the last displayed present: (count, ms)
    fn shown(&self) -> Option<(u32, f64)> {
        None
    }
}

/// How long before its time an image is drawn
const PREPARE_MS: f64 = 1.5;

/// A picture to show at a moment. src, t, gen_start and gen_ready only feed the latency log.
#[derive(Clone)]
pub struct Item {
    pub at: f64,
    pub image: usize,
    pub max_late: f64,
    pub src: i64,
    pub t: f32,
    pub gen_start: f64,
    pub gen_ready: f64,
}

struct Queued {
    id: u64,
    item: Item,
    after_gap: bool,
}

#[derive(Clone, Debug)]
pub struct Stats {
    pub presented: i32,
    /// more than 1 ms after plan
    pub overdue: i32,
    pub dropped: i32,
    pub jitter: Jitter,
    /// from the driver's report, if there is one
    pub display: Option<Jitter>,
}

struct State {
    q: VecDeque<Queued>,
    busy: [u32; RING * 2],
    next_id: u64,
    gap: bool,
    last_at: f64,
    /// present count -> (planned time, Present returned)
    by_count: HashMap<u32, (f64, f64)>,
    /// Present call -> on screen, per displayed present (driver report): ~1 ms with independent flip (FreeSync works),
    /// ~9 ms when the desktop compositor takes the frame (measured with PresentMon on the user's PC). Last 60.
    latency: VecDeque<f64>,
    last_shown: u32,
    calls: Cadence,
    display: Cadence,
    presented: i32,
    overdue: i32,
    dropped: i32,
}

struct Shared {
    st: Mutex<State>,
    cv: Condvar,
    running: AtomicBool,
}

pub struct FgPresenter {
    sh: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl FgPresenter {
    pub fn new(screen: impl Screen + 'static) -> FgPresenter {
        let sh = Arc::new(Shared {
            st: Mutex::new(State {
                q: VecDeque::new(),
                busy: [0; RING * 2],
                next_id: 0,
                gap: true,
                last_at: f64::NEG_INFINITY,
                by_count: HashMap::new(),
                latency: VecDeque::new(),
                last_shown: 0,
                calls: Cadence::new(),
                display: Cadence::new(),
                presented: 0,
                overdue: 0,
                dropped: 0,
            }),
            cv: Condvar::new(),
            running: AtomicBool::new(true),
        });
        let s = sh.clone();
        let thread = std::thread::Builder::new().name("fg present".into()).spawn(move || s.run(screen)).ok();
        FgPresenter { sh, thread: Mutex::new(thread) }
    }

    pub fn enqueue(&self, item: Item) {
        let mut s = lock(&self.sh.st);
        s.busy[item.image] += 1;
        s.last_at = item.at;
        s.next_id += 1;
        let (id, after_gap) = (s.next_id, std::mem::take(&mut s.gap));
        s.q.push_back(Queued { id, item, after_gap });
        self.sh.cv.notify_all();
    }

    /// A slot with nothing new on purpose (hold): the next interval is not a cadence error
    pub fn gap(&self) {
        lock(&self.sh.st).gap = true;
    }

    /// Plan time of the last queued item
    pub fn last_at(&self) -> f64 {
        lock(&self.sh.st).last_at
    }

    /// Before the capture thread holds the GPU context for `hold_ms`: if the next flip falls inside that, wait until it is
    /// done. The draw before it needs the context too, but it starts PREPARE_MS early, so a short hold only delays it, not
    /// the flip.
    pub fn clear(&self, hold_ms: f64) {
        let until = tick64() + 30;
        let mut s = lock(&self.sh.st);
        while let Some(flip_at) = s.q.front().map(|q| q.item.at)
            && tick64() < until
        {
            let now = pacer::now();
            if flip_at - now > hold_ms + 0.3 || flip_at + 0.5 < now {
                return; // far enough away, or already overdue (do not wait on it)
            }
            s = self.sh.wait(s, 1);
        }
    }

    /// Block until the ring slot is free (its queued present is done); gives up after 100 ms rather than hang
    pub fn wait_free(&self, image: usize) {
        let until = tick64() + 100;
        let mut s = lock(&self.sh.st);
        while s.busy[image] > 0 && tick64() < until {
            s = self.sh.wait(s, 5);
        }
    }

    /// Drop everything queued (mode change, pass-through)
    pub fn flush(&self) {
        let mut s = lock(&self.sh.st);
        s.dropped += s.q.len() as i32;
        s.q.clear();
        s.busy = Default::default();
        s.gap = true;
        s.last_at = f64::NEG_INFINITY;
        self.sh.cv.notify_all();
    }

    /// Median present-to-screen time of the last displayed presents, NaN until there are 20
    pub fn latency(&self) -> f64 {
        let s = lock(&self.sh.st);
        if s.latency.len() < 20 {
            return f64::NAN;
        }
        let mut l: Vec<f64> = s.latency.iter().copied().collect();
        l.sort_by(f64::total_cmp);
        l[l.len() / 2]
    }

    /// Counters since the last call, for the stats
    pub fn take_stats(&self) -> Stats {
        let mut s = lock(&self.sh.st);
        let r = Stats {
            presented: std::mem::take(&mut s.presented),
            overdue: std::mem::take(&mut s.overdue),
            dropped: std::mem::take(&mut s.dropped),
            jitter: s.calls.jitter(),
            display: (s.display.count > 2).then(|| s.display.jitter()),
        };
        s.calls.clear();
        s.display.clear();
        r
    }

    /// Ends the present thread
    pub fn stop(&self) {
        self.sh.running.store(false, Ordering::Release);
        self.sh.cv.notify_all();
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
    }
}

impl Drop for FgPresenter {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn wait<'a>(&self, s: MutexGuard<'a, State>, ms: u64) -> MutexGuard<'a, State> {
        self.cv.wait_timeout(s, Duration::from_millis(ms)).unwrap_or_else(|e| e.into_inner()).0
    }

    fn run(&self, mut screen: impl Screen) {
        boost_thread();
        let mut seq = 0;
        while self.running.load(Ordering::Acquire) {
            let mut s = lock(&self.st);
            while s.q.is_empty() && self.running.load(Ordering::Acquire) {
                s = self.wait(s, 50);
            }
            let Some((id, it, after_gap)) = s.q.front().map(|q| (q.id, q.item.clone(), q.after_gap)) else { return };
            drop(s);
            pacer::wait_until(it.at - PREPARE_MS);
            if lock(&self.st).q.front().is_none_or(|q| q.id != id) {
                continue; // flushed while waiting
            }
            let drop_it = pacer::now() > it.at + it.max_late;
            let mut waited = 0.0;
            if !drop_it {
                waited = screen.wait_frame();
                seq += 1;
                screen.prepare(it.image, seq);
                pacer::wait_until(it.at);
                screen.flip();
            }
            let done = pacer::now();
            let count = if drop_it { 0 } else { screen.present_count() };
            let shown = if drop_it { None } else { screen.shown() };
            if lat_log::on() && !drop_it {
                lat_log::presented(Row {
                    seq,
                    kind: if it.image < RING { 'R' } else { 'G' },
                    src: it.src,
                    t: it.t,
                    gen_start: it.gen_start,
                    gen_ready: it.gen_ready,
                    plan: it.at,
                    wait: waited,
                    present: done,
                    count,
                });
                match shown {
                    Some((c, ms)) => lat_log::displayed(c, ms),
                    None => lat_log::report_issue('n'),
                }
            }
            let mut s = lock(&self.st);
            if s.q.front().is_some_and(|q| q.id == id) {
                s.q.pop_front();
            }
            s.busy[it.image] = s.busy[it.image].saturating_sub(1);
            if drop_it {
                s.dropped += 1;
                s.calls.brk();
                s.display.brk();
            } else {
                s.done(&it, after_gap, done, count, shown);
            }
            self.cv.notify_all();
        }
    }
}

impl State {
    fn done(&mut self, it: &Item, after_gap: bool, done: f64, count: u32, shown: Option<(u32, f64)>) {
        self.presented += 1;
        if done > it.at + 1.0 {
            self.overdue += 1;
        }
        if after_gap {
            self.calls.brk();
            self.display.brk();
        }
        self.calls.add(it.at, done);
        if count != 0 {
            self.by_count.insert(count, (it.at, done));
            if self.by_count.len() > 64 {
                self.by_count.retain(|k, _| k + 32 >= count);
            }
        }
        // the driver reports when present #c reached the screen: compare consecutive ones with their planned spacing
        let Some((c, ms)) = shown.filter(|s| s.0 != self.last_shown) else { return };
        let Some(&(plan, call)) = self.by_count.get(&c) else { return };
        if c != self.last_shown + 1 {
            self.display.brk();
        }
        if lat_log::on() {
            if c < self.last_shown {
                lat_log::report_issue('b');
            } else if c > self.last_shown + 4 {
                lat_log::report_issue('j');
            }
        }
        self.display.add(plan, ms);
        if ms >= call - 1.0 && ms - call < 100.0 {
            if self.latency.len() == 60 {
                self.latency.pop_front();
            }
            self.latency.push_back(ms - call);
        } else if lat_log::on() {
            lat_log::report_issue('r');
        }
        self.last_shown = c;
    }
}

/// (p50, p99)
pub fn p50_p99(l: &[f64]) -> (f64, f64) {
    (pct(l, 0.5), pct(l, 0.99))
}
