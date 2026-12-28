//! --fgsched [name part] (FgHarness.cs): the scheduler with a simulated host, in real time: present spacing, order,
//! timesteps, hitches, fallback. Never opens the capture card, never shows a window. Exit code 0 when every check passes.

use super::Checks;
use crate::fg::presenter::{FgPresenter, Screen};
use crate::fg::scheduler::{FgHost, FgScheduler};
use crate::render::RING;
use crate::util::{Random, lock, pct};
use crate::{display_clock, pacer};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// What the simulated screen showed: (moment, content time, generated)
type Shown = Vec<(f64, f64, bool)>;

/// Content times of the ring pictures, and what was shown
#[derive(Default)]
struct World {
    ring: [f64; RING],
    mid: [f64; RING],
    shown: Shown,
}

struct Sim {
    world: Arc<Mutex<World>>,
    upload_ms: f64,
    gen_ms: f64,
    /// content time of the current sample (the game's own clock)
    content: f64,
    prev: f64,
    truth: f64,
    cur: usize,
    ts: Vec<f32>,
    directs: usize,
    truths: usize,
    score_err: Vec<f64>,
}

impl FgHost for Sim {
    fn upload(&mut self) {
        pacer::wait_until(pacer::now() + self.upload_ms);
        let mut w = lock(&self.world);
        self.prev = w.ring[self.cur];
        self.cur = (self.cur + 1) % RING;
        w.ring[self.cur] = self.content;
    }
    fn is_cut(&mut self) -> bool {
        false
    }
    fn generate(&mut self, t: f32, slot: usize) {
        pacer::wait_until(pacer::now() + self.gen_ms);
        self.ts.push(t);
        let mut w = lock(&self.world);
        w.mid[slot] = self.prev + t as f64 * (w.ring[self.cur] - self.prev);
    }
    fn direct(&mut self) {
        lock(&self.world).shown.push((pacer::now(), self.content, false));
        self.directs += 1;
    }
    fn truth(&mut self) {
        self.truths += 1;
        self.truth = self.content;
    }
    fn score(&mut self, slot: usize, _real: usize) {
        self.score_err.push((lock(&self.world).mid[slot] - self.truth).abs());
    }
    fn read_score(&mut self) -> Option<(f64, f64)> {
        None
    }
    fn cur_real(&self) -> usize {
        self.cur
    }
    fn log(&mut self, _line: &str) {}
}

struct SimScreen {
    world: Arc<Mutex<World>>,
    pending: usize,
}
impl Screen for SimScreen {
    fn prepare(&mut self, image: usize, _seq: i64) {
        self.pending = image;
    }
    fn flip(&mut self) {
        let mut w = lock(&self.world);
        let mid = self.pending >= RING;
        let c = if mid { w.mid[self.pending - RING] } else { w.ring[self.pending] };
        w.shown.push((pacer::now(), c, mid));
    }
}

/// A capture of `seconds` at 60 Hz: ticks(i) = how many capture ticks game frame i stays on screen (2 = steady 30 fps)
struct Scenario {
    name: &'static str,
    rate: i32,
    gen_ms: f64,
    ticks: Box<dyn FnMut(usize) -> i32>,
    test: bool,
    seconds: f64,
    auto: bool,
    /// (from s, to s, ms): in-between frames cost this much then
    spike: Option<(f64, f64, f64)>,
    /// the spike comes back every so many seconds (0 = once)
    every: f64,
    jitter_ms: f64,
    low_lag: bool,
    /// monitor matched to the capture (120 Hz), its vblanks wandering by up to 3 ms the way FreeSync moves them
    matched: bool,
}

fn scenario(name: &'static str, rate: i32, ticks: impl FnMut(usize) -> i32 + 'static) -> Scenario {
    Scenario { name, rate, gen_ms: 5.0, ticks: Box::new(ticks), test: false, seconds: 4.0, auto: false, spike: None, every: 0.0, jitter_ms: 0.0, low_lag: false, matched: false }
}

pub fn sched(only: Option<&str>) -> i32 {
    let hitches = |i| if i % 7 == 6 { 3 } else { 2 };
    let mut rnd = Random::new(7);
    // a game between 30 and 60: a second of steady 30, then a run of 4 to 12 frames without a repeat
    let (mut mix, mut left, mut fast) = (Random::new(11), 30, false);
    let mixed = move |_| {
        if left == 0 {
            fast = !fast;
            left = if fast { mix.next(4, 13) } else { mix.next(15, 40) };
        }
        left -= 1;
        if fast { 1 } else { 2 }
    };
    let hiccup = |name, ms| Scenario { seconds: 21.0, spike: Some((3.0, 3.25, ms)), every: 4.0, ..scenario(name, 120, |_| 2) };
    let list = vec![
        scenario("steady 30 fps, 60 out", 60, |_| 2),
        scenario("steady 30 fps, 90 out", 90, |_| 2),
        scenario("steady 30 fps, 120 out", 120, |_| 2),
        Scenario { seconds: 6.0, jitter_ms: 6.0, ..scenario("steady 30 fps, 120 out, arrival jitter 0..6 ms (live clock)", 120, |_| 2) },
        scenario("hitches A A A B every 7th frame, 120 out", 120, hitches),
        Scenario { low_lag: true, ..scenario("steady 30 fps, 120 out, low lag", 120, |_| 2) },
        Scenario { seconds: 6.0, jitter_ms: 6.0, low_lag: true, ..scenario("steady 30 fps, 120 out, low lag, arrival jitter 0..6 ms (live clock)", 120, |_| 2) },
        Scenario { low_lag: true, ..scenario("hitches A A A B every 7th frame, 120 out, low lag", 120, hitches) },
        scenario("base PS5 under 30 (random 2/3 ticks), 90 out", 90, move |_| if rnd.next_double() < 0.25 { 3 } else { 2 }),
        Scenario { seconds: 6.0, gen_ms: 11.0, ..scenario("too slow for 120 (11 ms per frame): fallback", 120, |_| 2) },
        scenario("60 fps game: pass-through", 120, |_| 1),
        Scenario { test: true, ..scenario("test mode on a 60 fps source, 60 out", 60, |_| 1) },
        Scenario { test: true, ..scenario("test mode on a 60 fps source, 120 out", 120, |_| 1) },
        Scenario { seconds: 9.0, auto: true, ..scenario("Auto: steady 30 fps game", 120, |_| 2) },
        Scenario { auto: true, ..scenario("Auto: 60 fps game", 120, |_| 1) },
        Scenario { seconds: 9.0, auto: true, ..scenario("Auto: 45 fps game (1,1,2 ticks)", 120, |i| if i % 3 == 2 { 2 } else { 1 }) },
        Scenario { seconds: 26.0, auto: true, spike: Some((7.0, 10.0, 13.0)), ..scenario("Auto: lateness spike (13 ms per frame from 7 to 10 s)", 120, |_| 2) },
        Scenario { seconds: 20.0, matched: true, ..scenario("mixed 30 and 60 fps, matched monitor, 120 out", 120, mixed) },
        hiccup("hiccups: 13 ms per frame for 250 ms every 4 s, 120 out", 13.0),
        hiccup("hiccups: 30 ms per frame for 250 ms every 4 s, 120 out", 30.0),
        Scenario { seconds: 9.0, spike: Some((3.0, 9.0, 11.0)), ..scenario("overload that stays (11 ms per frame from 3 s on), 120 out", 120, |_| 2) },
    ];
    let mut c = Checks::default();
    for sc in list {
        if only.is_none_or(|o| sc.name.contains(o)) {
            run(sc, &mut c);
        }
    }
    c.result("fgsched")
}

fn run(mut sc: Scenario, c: &mut Checks) {
    println!("{}:", sc.name);
    let world = Arc::new(Mutex::new(World::default()));
    let host = Sim {
        world: world.clone(),
        upload_ms: 2.0,
        gen_ms: sc.gen_ms,
        content: 0.0,
        prev: 0.0,
        truth: f64::NAN,
        cur: 0,
        ts: Vec::new(),
        directs: 0,
        truths: 0,
        score_err: Vec::new(),
    };
    let pres = Arc::new(FgPresenter::new(SimScreen { world: world.clone(), pending: 0 }));
    let mut sch = FgScheduler::new(host, pres.clone());
    (sch.rate, sch.test_mode, sch.auto) = (sc.rate, sc.test, sc.auto);
    sch.set_extrapolate(sc.low_lag);
    sch.reset();
    let (mut lags, mut switches, mut was) = ((f64::INFINITY, 0f64), 0, false);
    let mut wander = Random::new(5);
    // (seconds, rate, pass-through) at every change
    let mut trace: Vec<(f64, i32, bool)> = Vec::new();
    let mut jr = Random::new(3);
    let (tick, t0) = (1000.0 / 60.0, pacer::now() + 50.0);
    let n = (sc.seconds * 60.0) as usize;
    let (mut game, mut left, mut content) = (0, (sc.ticks)(0), 0.0);
    let mut rates = BTreeSet::new();
    for i in 0..n {
        let cap = t0 + i as f64 * tick + (jr.next_double() - 0.5) * 0.4; // capture clock, +-0.2 ms
        pacer::wait_until(cap + 1.0 + jr.next_double() * 2.0); // USB delivery 1..3 ms later (or later if busy)
        let changed = i == 0 || left == 0;
        if left == 0 {
            game += 1;
            left = (sc.ticks)(game);
            content = cap - t0;
        }
        left -= 1;
        sch.host.content = content;
        let at = (cap - t0) / 1000.0;
        if sc.matched {
            sch.vblank_align = true;
            display_clock::simulate(t0 + 2.0 + (wander.next_double() - 0.5) * 6.0, 1000.0 / 120.0);
        }
        if let Some((from, to, ms)) = sc.spike {
            let at = if sc.every > 0.0 && at > from { from + (at - from) % sc.every } else { at };
            sch.host.gen_ms = if at >= from && at < to { ms } else { sc.gen_ms };
        }
        sch.on_sample(cap + jr.next_double() * sc.jitter_ms, changed);
        if at > 1.2 && !sch.pass_through() {
            lags = (lags.0.min(sch.delay()), lags.1.max(sch.delay()));
        }
        switches += (sch.pass_through() != was) as i32;
        was = sch.pass_through();
        rates.insert(sch.active_rate());
        let now = (sch.active_rate(), sch.pass_through());
        if trace.last().is_none_or(|t| (t.1, t.2) != now) {
            trace.push((at, now.0, now.1));
        }
    }
    pacer::wait_until(pacer::now() + 80.0);
    display_clock::simulate(f64::NAN, f64::NAN);
    let st = sch.take_stats();
    println!("  holds {}, early real {}, skipped {}, late {}{}", st.holds, st.early_real, st.skipped, st.late, sch.take_hold_note());
    let ps = pres.take_stats();
    pres.stop();

    let s: Shown = lock(&world).shown.clone();
    let (sim, rate, falls, jit) = (&sch.host, sch.active_rate(), sch.fallbacks, ps.jitter);
    let seen: Vec<String> = rates.iter().map(i32::to_string).collect();
    println!(
        "  presented {} ({} generated), active rate now {rate}, delay {:.1} ms, lag {:.1}, fallbacks {falls}, rates seen {}",
        s.len(), s.iter().filter(|x| x.2).count(), sch.delay(), sch.lag(), seen.join("/")
    );
    println!("  present jitter (interval vs plan) p50 {:.3} p99 {:.3} max {:.3} ms, over 1 ms {}, dropped {}", jit.0, jit.1, jit.2, ps.overdue, ps.dropped);
    // how much the picture's timeline jumps: content moved on by more or less than the time that passed
    let moved = |over: f64| {
        s.windows(2).filter(|w| w[0].0 > t0 + 1200.0 && w[1].1 > w[0].1 && ((w[1].0 - w[0].0) - (w[1].1 - w[0].1)).abs() > over).count()
    };
    println!(
        "  delay {:.1}..{:.1} ms, realigned {} times, direct/generated switches {switches}, timeline jumps over 3 ms {} over 8 ms {}",
        lags.0, lags.1, sch.realigns, moved(3.0), moved(8.0)
    );
    if sc.auto {
        let t: Vec<String> = trace.iter().map(|x| format!("{:.1}s {}", x.0, if x.2 { "direct".into() } else { x.1.to_string() })).collect();
        println!("  Auto: \"{}\"   rate trace: {}", sch.auto_note, t.join("  "));
    }
    if sc.name.starts_with("60 fps game") {
        c.check(sim.directs > n - 40, format!("pass-through shows every frame directly after half a second ({}/{n})", sim.directs));
        return;
    }
    if sc.name.starts_with("Auto: 60") {
        c.check(sch.pass_through() && sch.auto_note.starts_with("direct"), "Auto shows 60 fps content directly");
        c.check(sim.directs > n - 40, format!("direct after half a second ({}/{n})", sim.directs));
        return;
    }

    // order: content time never goes back
    let back = s.windows(2).filter(|w| w[1].1 < w[0].1 - 0.01).count();
    c.check(back == 0, format!("content order (steps back: {back})"));
    // motion is time-correct: present time - content time constant (skip the first second: lag settles), only over the last
    // stretch at one rate (D changes with the rate)
    let uneven = sc.name.starts_with("hitches") || sc.name.starts_with("base PS5");
    let from = t0 + 1000.0 * trace.last().map_or(0.0, |t| t.0 + 1.2).max(1.2);
    let off: Vec<f64> = s.iter().filter(|x| x.0 > from).map(|x| x.0 - t0 - x.1).collect();
    let p = 1000.0 / rate as f64;
    if off.len() > 10 {
        let spread = pct(&off, 0.98) - pct(&off, 0.02);
        println!("  display - content offset p2..p98 spread {spread:.2} ms (constant = motion keeps its speed)");
        // steady content lands exactly on slots; after a hitch a real frame may be shown up to 0.15 P off its moment;
        // 0..6 ms arrival noise: the smoothed clock leaves ~2 ms
        let lim = if uneven || sc.name.contains("45 fps") { 2.0 * 0.15 * p + 1.0 } else if sc.jitter_ms > 0.0 { 2.5 } else { 1.5 };
        c.check(spread < lim, format!("time-correct steps (offset spread < {lim:.1} ms)"));
    }
    let late: Vec<f64> = s.iter().map(|x| x.0).filter(|t| *t > t0 + 1200.0).collect();
    let gaps: Vec<f64> = late.windows(2).map(|w| w[1] - w[0]).collect();
    if sc.name.starts_with("steady") {
        c.check(jit.1 < 1.0, format!("present spacing within 1 ms (p99 {:.3})", jit.1));
        let (min, max) = gaps.iter().fold((f64::MAX, 0f64), |m, g| (m.0.min(*g), m.1.max(*g)));
        c.check(!gaps.is_empty() && gaps.iter().all(|g| (g - p).abs() < 1.0), format!("every interval {p:.2} +-1 ms (min {min:.2} max {max:.2})"));
        let k = sc.rate / 30;
        let want: Vec<f32> = (1..k).map(|j| if sc.low_lag { 1.0 } else { 0.0 } + j as f32 / k as f32).collect();
        if sc.low_lag {
            c.check(sch.delay() < 12.0, format!("low lag: real frames shown {:.1} ms after arrival (interpolation holds ~25 + lag)", sch.delay()));
        }
        // low lag measures t against the last real step, so arrival noise counts once more (0.05 = ~1.7 ms at 30 fps)
        let tol = if sc.low_lag && sc.jitter_ms > 0.0 { 0.05 } else { 0.03 };
        let odd: Vec<String> = sim.ts.iter().skip(sim.ts.len() / 4).filter(|t| want.iter().all(|w| (*t - w).abs() > tol)).map(|t| format!("{t:.3}")).collect();
        if !odd.is_empty() {
            println!("  odd timesteps: {}", odd.join(" "));
        }
        let want: Vec<String> = want.iter().map(|w| format!("{w:.3}")).collect();
        c.check(odd.is_empty(), format!("timesteps are {} (off: {})", want.join(", "), odd.len()));
        c.check(falls == 0, "no fallback");
    }
    if uneven {
        c.check(jit.1 < 1.5, format!("presents that happen stay on the grid (p99 {:.3}; a steady source may wait 1 ms by design)", jit.1));
        c.check(gaps.iter().all(|g| (g - pacer::round(g / p) * p).abs() < (0.12 * p).max(2.1)), "gaps are whole slots (holds; a present may be up to 2 ms late by design)");
        let k = (sc.rate / 30) as f32;
        let odd = sim.ts.iter().filter(|t| (*t * k - (*t * k).round_ties_even()).abs() > 0.05).count();
        println!("  timesteps not on 1/{k} (from the real gap of a hitch): {odd} of {}", sim.ts.len());
        c.check(odd > 0, "uneven gaps get their own timesteps");
    }
    if sc.name.contains("fallback") {
        c.check(falls >= 1 && rate < 120, format!("dropped to a lower rate ({rate}), saved choice still {}", sch.rate));
        c.check(sch.rate == 120, "user's rate untouched");
    }
    if sc.name.starts_with("mixed") {
        c.check(switches == 0, format!("short runs of 60 fps stay on the grid ({switches} switches)"));
        c.check(sch.realigns == 1, format!("aligned to the monitor once ({})", sch.realigns));
        c.check(lags.1 - lags.0 < 3.0, format!("the delay stays put ({:.1}..{:.1} ms)", lags.0, lags.1));
    }
    if sc.name.starts_with("hiccups") {
        c.check(falls == 0 && rate == 120, format!("a hiccup of 250 ms does not lower the rate ({falls} fallbacks)"));
        c.check(lags.1 - lags.0 < 3.0, format!("nor move the delay ({:.1}..{:.1} ms)", lags.0, lags.1));
    }
    if sc.name.starts_with("overload") {
        let at = trace.iter().find(|x| x.1 < 120).map_or(f64::NAN, |x| x.0);
        c.check((3.45..4.2).contains(&at), format!("overload that stays lowers the rate within about a second (from 3.0 s, at {at:.1} s)"));
    }
    if sc.name.starts_with("Auto: steady") {
        c.check(rate == 120 && sch.auto_note.contains("steady 30"), "Auto climbs to 120 on a steady 30 fps game");
        c.check(trace.len() <= 3 && falls == 0, format!("no flapping ({} rate changes, {falls} fallbacks)", trace.len() - 1));
    }
    if sc.name.starts_with("Auto: 45") {
        c.check(!sch.pass_through() && trace.iter().all(|x| !x.2), "uneven 45 fps stays on the even grid (not shown directly)");
        c.check(jit.1 < 1.0, format!("even presents (p99 {:.3})", jit.1));
        c.check(sch.auto_note.contains("uneven 45"), "Auto names it uneven 45 fps");
    }
    if sc.name.starts_with("Auto: lateness") {
        c.check(trace.iter().any(|x| x.0 > 7.0 && x.0 < 11.0 && x.1 < 120), "drops below 120 during the spike");
        let early = trace.windows(2).any(|w| w[1].0 > 7.5 && w[1].0 < 16.0 && w[1].1 > w[0].1);
        c.check(!early, "no climb back during the spike or within 6 s after it (hysteresis)");
        c.check(rate == 120, format!("back at 120 after a stable period (now {rate})"));
        c.check(trace.len() <= 7, format!("few rate changes ({})", trace.len() - 1));
    }
    if sc.test {
        c.check(sim.truths as f64 > n as f64 * 0.45, format!("every other frame is a reference ({})", sim.truths));
        c.check(sim.score_err.len() as f64 > sim.truths as f64 * 0.8, format!("scored frames {} of {}", sim.score_err.len(), sim.truths));
        let worst = sim.score_err.iter().copied().fold(0.0, f64::max);
        c.check(!sim.score_err.is_empty() && worst < 2.5, format!("scored frame matches its reference in time (max {worst:.2} ms)"));
    }
}
