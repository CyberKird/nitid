//! The real FgHost (FgLive.cs): renderer + model behind the scheduler, plus its present thread. Used by the app and by the
//! offline harness (which feeds frames from files), so both run the same code. Every D3D11 call holds the renderer's lock:
//! the present thread shares the immediate context. The model run itself (DirectML, its own device) runs outside the lock.

use super::framegen::FrameGen;
use super::presenter::{FgPresenter, Screen, p50_p99};
use super::scheduler::{FgHost, FgScheduler};
use crate::pacer;
use crate::render::{Frame, Renderer, Which};
use crate::settings::data_dir;
use crate::util::{Sendable, append, auto_reset_event, lock};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{CloseHandle, HANDLE};

/// F10 diagnostics (only with --dev), set to 1 by the window thread: the next in-between frames of a few pairs plus their two real frames are
/// written as raw RGBA 1920x1080 files into the data folder's clips (gen_<n>_<t>.rgba, real_<n>_a/b.rgba). Slow readbacks: a
/// short hitch while it runs.
pub static DUMP: AtomicI32 = AtomicI32::new(0);

/// Where present time goes: (waiting for the capture thread's GPU work, the Present call itself), ms
type Times = Arc<Mutex<(Vec<f64>, Vec<f64>)>>;

struct LiveScreen {
    r: Arc<Renderer>,
    times: Option<Times>,
}

impl Screen for LiveScreen {
    fn prepare(&mut self, image: usize, seq: i64) {
        let mut c = self.r.lock();
        let _ = c.draw_image(image); // a lost device also fails in the capture thread, which reports it
        c.draw_marker(seq);
    }
    fn flip(&mut self) {
        let t0 = pacer::now();
        let mut c = self.r.lock();
        let t1 = pacer::now();
        c.flip();
        let t2 = pacer::now();
        drop(c);
        if let Some(t) = &self.times {
            let mut t = lock(t);
            t.0.push(t1 - t0);
            t.1.push(t2 - t1);
        }
    }
    fn wait_frame(&mut self) -> f64 {
        self.r.wait_frame(6)
    }
    fn present_count(&self) -> u32 {
        self.r.last_present_count()
    }
    fn shown(&self) -> Option<(u32, f64)> {
        self.r.shown()
    }
}

pub struct LiveHost {
    r: Arc<Renderer>,
    pres: Arc<FgPresenter>,
    fg: FrameGen,
    log: Option<PathBuf>,
    /// The sample the current on_sample call is about (valid only during that call)
    pub sample: Option<Frame>,
    /// keep pixels that did not change between the real frames (steady HUD)
    pub steady: bool,
    /// one model run per real pair (at 1/2), the other moments retimed in the warp shader. At 120 fps that is one run
    /// instead of three per 33 ms; measured live, three runs left ~5 of 120 slots a second unfilled (judder).
    pub reuse_flow: bool,
    ran_pair: i64,
    cur: usize,
    dumped: i32,
    event: Sendable<HANDLE>,
    /// a failed GPU step (device lost, driver reset): the capture loop makes a new device
    pub error: Option<anyhow::Error>,
}

pub type FgLive = FgScheduler<LiveHost>;

/// (p50, p99) of the wait for the lock and of the Present call since the last call
pub fn take_times(t: &Times) -> ((f64, f64), (f64, f64)) {
    let t = std::mem::take(&mut *lock(t));
    (p50_p99(&t.0), p50_p99(&t.1))
}

/// times: collect present timing for the harness
pub fn start(r: Arc<Renderer>, fg: FrameGen, log: Option<PathBuf>, times: Option<Times>) -> FgLive {
    let pres = Arc::new(FgPresenter::new(LiveScreen { r: r.clone(), times }));
    let host = LiveHost {
        r,
        pres: pres.clone(),
        fg,
        log,
        sample: None,
        steady: false,
        reuse_flow: true,
        ran_pair: -1,
        cur: 0,
        dumped: 0,
        event: Sendable(auto_reset_event()),
        error: None,
    };
    FgScheduler::new(host, pres)
}

impl LiveHost {
    fn frame(&self) -> Frame {
        self.sample.expect("a sample")
    }

    /// --enginetest
    pub fn remove_device(&self) -> anyhow::Result<()> {
        self.fg.remove_device()
    }

    fn keep<T>(&mut self, r: anyhow::Result<T>) -> Option<T> {
        r.map_err(|e| self.error = Some(e)).ok()
    }

    /// The context is held only for short steps, and never just before a queued flip (FgPresenter::clear), so presents stay
    /// on time.
    fn try_generate(&mut self, t: f32, slot: usize) -> anyhow::Result<()> {
        // Returns when the frame is really done on the GPU (the scheduler times lateness from here). interpolate only queues
        // GPU work (~0.1 ms under the lock), so it needs no FgPresenter::clear.
        // t > 1 (low lag, predicted past the newest real frame) always reuses the 1/2 run: the model only knows 0..1
        let reuse = self.reuse_flow || t > 1.0;
        let fresh = !reuse || self.ran_pair != self.fg.pair;
        if fresh {
            self.fg.run(if reuse { 0.5 } else { t })?; // the model's own D3D12 queue: no renderer context needed
            self.ran_pair = if reuse { self.fg.pair } else { -1 };
        }
        let mark = {
            let mut c = self.r.lock();
            c.interpolate(self.fg.link(), self.steady, slot, reuse.then_some((0.5, t)), t)?;
            c.mark()?
        };
        mark.wait(*self.event.get(), 100);
        if DUMP.load(Ordering::Acquire) > 0 && (self.dump(t, slot, fresh).is_err() || fresh && self.dumped % 3 == 0) {
            DUMP.store(0, Ordering::Release); // three pairs are enough
        }
        Ok(())
    }

    fn dump(&mut self, t: f32, slot: usize, fresh: bool) -> anyhow::Result<()> {
        let dir = data_dir().join("clips");
        std::fs::create_dir_all(&dir)?;
        let c = self.r.lock();
        if fresh {
            self.dumped += 1;
            std::fs::write(dir.join(format!("real_{}_a.rgba", self.dumped)), c.read_rgb(Which::Prev)?)?;
            std::fs::write(dir.join(format!("real_{}_b.rgba", self.dumped)), c.read_rgb(Which::Cur)?)?;
        }
        std::fs::write(dir.join(format!("gen_{}_{t:.3}.rgba", self.dumped)), c.read_rgb(Which::Mid(slot))?)?;
        Ok(())
    }
}

impl FgHost for LiveHost {
    /// Upload and model only queue GPU work; is_cut reads the cut sum (a short GPU wait for this frame's half pass)
    fn upload(&mut self) {
        self.pres.clear(1.0);
        let f = self.frame();
        let r = {
            let mut c = self.r.lock();
            let r = c.new_frame(&f, self.fg.next());
            self.cur = c.cur_real();
            r
        };
        self.keep(r);
    }
    fn is_cut(&mut self) -> bool {
        self.pres.clear(1.0);
        let diff = self.r.lock().read_diff();
        self.keep(diff.map_err(Into::into)).is_some_and(|d| self.fg.is_cut(d))
    }
    fn generate(&mut self, t: f32, slot: usize) {
        let r = self.try_generate(t, slot);
        self.keep(r);
    }
    fn direct(&mut self) {
        self.pres.flush();
        let f = self.frame();
        let r = self.r.lock().draw(&f);
        self.keep(r);
    }
    fn truth(&mut self) {
        let f = self.frame();
        let r = self.r.lock().truth(&f);
        self.keep(r);
    }
    fn score(&mut self, slot: usize, real: usize) {
        let r = self.r.lock().score(slot, real);
        self.keep(r);
    }
    fn read_score(&mut self) -> Option<(f64, f64)> {
        self.r.lock().read_score()
    }
    fn cur_real(&self) -> usize {
        self.cur
    }
    fn log(&mut self, line: &str) {
        if let Some(p) = &self.log {
            append(p, &format!("{line}\r\n"));
        }
    }
}

impl Drop for LiveHost {
    fn drop(&mut self) {
        self.pres.stop(); // before the model and the shared textures go away
        let _ = unsafe { CloseHandle(*self.event.get()) };
    }
}
