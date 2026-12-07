// Frame generation scheduler (capture thread). A 30 fps game on the 60 Hz signal arrives as A A B B; real frames get the time
// they first arrived (capture clock). Output runs on a fixed grid of slots, 60, 90 or 120 per second, and every slot shows the
// picture of the moment slot - D: a real frame when one falls on it, else an in-between frame at t = (moment - A) / (B - A) made
// by the model from the real arrival times (so hitches like A A A B and a PS5 below 30 get time-correct steps, not a fixed 1/2).
//
// Delay D = (33.3 - P) + L, P = slot period, L = time to make the first in-between frame (p90 + 1 ms, 4..15 ms). The hold
// (33.3 - P) is what interpolation needs: B can only be shown after the in-betweens before it. Hold per output rate:
//   60 fps: 16.7 ms + L    90 fps: 22.2 ms + L    120 fps: 25.0 ms + L    (pass-through and FG off: 0)
// The grid is phase-locked to the real frames (at most 0.25 ms correction per slot, so present spacing stays even).
// When in-between frames come late, the rate drops one step (120 -> 90 -> 60) for 10 s; that never changes the saved setting.
// Auto: the rate starts at 60 and climbs to 90 and 120 while the measured cost fits; each fallback doubles the wait before the
// next climb (10, 20, 40 ... 160 s; back to 10 after a minute without one), so a borderline GPU does not flap. Content that
// changes every tick for half a second is shown directly; anything slower or uneven (30 fps, 40-58 fps, hitches) goes on the
// even grid with time-correct in-between frames, which is the smoothest a VRR screen can show it.
interface IFgHost
{
    void Upload();                     // current sample -> newest real frame (ring slot CurReal) + its half copy for the model
    bool IsCut();                      // after Upload: the newest pair is a scene cut (hold instead of blend)
    void Generate(float t, int slot);  // model at t for (previous, newest) + warp into in-between slot `slot`
    void Direct();                     // pass-through: draw and present the current sample now
    void Truth();                      // test mode: current sample is the reference for the next in-between frame
    void Score(int slot, int real);    // test mode: queue PSNR of in-between slot and of real ring slot vs the reference
    (double gen, double rep)? ReadScore(bool wait);
    int CurReal { get; }
    void Log(string line);             // test mode summary every 10 s
}

sealed class FgScheduler
{
    const double Source = 1000.0 / 30;
    const int Ring = Renderer.Ring;
    readonly IFgHost host;
    readonly FgPresenter pres;
    readonly record struct Real(long Id, double T, int Ring, bool Cut);
    readonly List<Real> frames = new();
    readonly List<double> need = new(), genCost = new(), upCost = new();
    long nextId;
    double nextSlot = double.NaN, lastSample = double.NaN, tick = 1000.0 / 60, phaseErr;
    int midNext, active, parity, newRun, lateWin;
    readonly Queue<bool> recent = new();
    readonly Queue<bool> window = new(); // last 2 s of samples: changed or not (content rate for Auto)
    int windowNew;
    bool passThrough;
    double cooldownUntil, retuneAt, truthT = double.NaN, logAt = double.NaN, backoff = 10000, lastFallback = double.NegativeInfinity;
    double lastClimb = double.NegativeInfinity, arrJit = 0.3; // arrJit: mean distance of arrival intervals from the tick
    int quickFalls;
    double pairNeed = double.NaN, genAvg = 8; // pairNeed: the lag the tightest in-between frame of this pair needed

    // settings (written by the owner)
    public int Rate = 60;            // the user's choice: 60, 90 or 120
    public bool TestMode;            // 60 fps source treated as 30, dropped frames scored
    public bool Auto;                // rate (up to Rate) and pass-through decided from the content and the measured cost
    public double LogEveryMs = 10000;
    public string AutoNote { get; private set; } = "starting";
    public double ContentFps => window.Count < 30 ? 0 : windowNew * 1000.0 / (window.Count * tick);
    public double Lag { get; private set; } = 12;
    double lagTarget = 12; // Lag glides here at 0.1 ms per slot, so D never jumps (a jump would bend the motion and the timesteps)
    public static bool Debug = Environment.GetEnvironmentVariable("FGDEBUG") == "1";
    public int ActiveRate => active == 0 ? Rate : active;
    // Display lock: slots sit on the compositor's refreshes, the period a whole number of refreshes nearest the chosen rate
    // (144 Hz: 60 and 90 -> 72 fps, 120 -> 144), so every frame gets the same time on screen even without FreeSync
    public bool DisplayLock;
    const double Lead = 2.0; // present this long before the refresh, so the compositor always picks it up for that one
    bool Locked => DisplayLock && DisplayClock.Ok;
    // The user's rate decides (144 Hz: 60 and 90 -> 72, 120 -> 144); Auto stays at or below 90 when locked (Program), since
    // every refresh (144 fps) was measured live at ~40 presents a second with gaps up to 120 ms on this GPU.
    public bool LockMin2; // automatic locking: at least 2 refreshes per frame on a fast monitor (over ~110 Hz)
    // (a refresh that already equals the rate, e.g. 120 Hz set by Match refresh, keeps one refresh per frame)
    public double Period => Locked ? DisplayClock.Refresh * Math.Max(LockMin2 && DisplayClock.Refresh < 9 && DisplayClock.Refresh < 1000.0 / ActiveRate * 0.95 ? 2 : 1, Math.Round(1000.0 / ActiveRate / DisplayClock.Refresh)) : 1000.0 / ActiveRate;
    public double OutFps => 1000.0 / Period;
    // Locked to the display, the slots do not sit on the real frames, so a slot just after one needs the next one already:
    // the hold is a whole source interval (live, the shorter one left ~12 of 72 slots a second repeated). Free grid: the
    // slots sit on the real frames and one source interval minus a slot is enough.
    public double Delay => Extrapolate ? Lag : Locked ? Source + Lag : Source - Period + Lag + (VblankAlign ? alignShift : 0);
    // Vblank align (monitor at a refresh matched to the capture, DisplayMode): the grid stays on the real frames (1 real + 3
    // made per 33 ms at 120 fps) and the delay is shifted by up to one slot, once per run, so those slots also sit just before a refresh.
    // Locked to the refreshes instead, the slots fell between real frames and all 120 frames a second were made by the model
    // (gen 120 live): soft and odd-looking. The refresh matches the capture clock, so the phase holds.
    public bool VblankAlign;
    double alignShift, settleUntil; bool aligned;
    public double AlignShift => VblankAlign ? alignShift : 0;
    public int Realigns;
    // Capture rate (samples a second, e.g. 59.94), once measured; DisplayMode picks 119.88 or 120 Hz from it
    public static double CaptureHz;
    double capT0 = double.NaN, capSum; int capN;
    // Low lag (X): each real frame is shown as soon as it is uploaded and the slots after it are predicted forward from the
    // last pair's motion (t > 1) instead of waiting for the next real frame. Saves the whole interpolation hold (~25 ms at
    // 120 fps); the price is short artifacts where motion changes suddenly or something comes out from behind an object.
    bool ex;
    public bool Extrapolate { get => ex; set { if (ex != value) { ex = value; Reset(); } } }
    public bool PassThrough => passThrough;

    // stats since the last TakeStats
    public int Generated, Late, Holds, Cuts, Skipped, Fallbacks, EarlyReal;
    long shownId = -1; // the newest real frame already on screen
    double pll = double.NaN; // smoothed sample clock (OnSample)
    readonly Queue<double> realGaps = new();
    public int Int17, Int33, Int50, IntLong; // real frame spacing counts since the last stats log line
    // holds past the newest real frame, for the stats log: how far after it (ms) and whether the source looked steady
    public double HoldMin = double.MaxValue, HoldMax, HoldSum; public int HoldN, HoldSteady;
    void HoldNote(double after, bool steady) { HoldN++; HoldSum += after; HoldMin = Math.Min(HoldMin, after); HoldMax = Math.Max(HoldMax, after); if (steady) HoldSteady++; }
    public string TakeHoldNote() { string r = HoldN == 0 ? "" : $"  holds after real {HoldMin:F1}..{HoldMax:F1} ms (avg {HoldSum / HoldN:F1}, steady {HoldSteady}/{HoldN})"; HoldN = HoldSteady = 0; HoldSum = HoldMax = 0; HoldMin = double.MaxValue; return r; }
    public string FallbackNote = "";
    // test mode score: last 10 s and the whole run
    double sGen, sRep, sMin = double.MaxValue, aGen, aRep; int sN, aN, sLate;

    public FgScheduler(IFgHost host, FgPresenter pres) { this.host = host; this.pres = pres; }

    public void Reset()
    {
        frames.Clear(); nextSlot = double.NaN; phaseErr = 0; newRun = 0; recent.Clear(); passThrough = false; truthT = double.NaN;
        pll = double.NaN; realGaps.Clear(); settleUntil = Pacer.Now + 3000;
        window.Clear(); windowNew = 0;
        active = Auto ? 60 : 0; // Auto climbs from 60 once the cost is known
        if (Auto) cooldownUntil = Pacer.Now + 2000;
        pres.Flush();
    }

    // One captured sample. arrival = capture time in Pacer ms (driver timestamp mapped to QPC), changed = differs from the last one
    public void OnSample(double arrival, bool changed)
    {
        double rawArrival = arrival; // latency log: before the smoothing below
        // The card delivers a sample every tick; the measured arrival carries one-sided delay noise (USB, this thread busy
        // making in-between frames: up to ~6 ms live). Follow the tick grid instead: drop quickly toward an earlier arrival,
        // drift slowly toward a later one, restart after a missing sample. Offline, 0..6 ms of noise gave 14 holds a second
        // and wobbling timesteps without this.
        // capture rate: samples over the first 30 s of raw arrivals, measured once (the smoothed tick wandered 59.90..60.00,
        // and DisplayMode switched the monitor between 119 and 120 Hz on every wobble, live, ending in a driver crash)
        // only intervals of one tick count (a startup stall or a dropped sample measured 57.21 Hz live)
        if (CaptureHz == 0) { if (!double.IsNaN(capT0) && arrival - capT0 > 12 && arrival - capT0 < 21) { capSum += arrival - capT0; if (++capN >= 1800) CaptureHz = capN * 1000.0 / capSum; } capT0 = arrival; }
        if (double.IsNaN(pll) || Math.Abs(arrival - (pll + tick)) > tick * 0.5) pll = arrival;
        else { double pred = pll + tick, e = arrival - pred; pll = pred + (e < 0 ? e * 0.5 : e * 0.03); }
        arrival = pll;
        if (!double.IsNaN(lastSample))
        {
            double dt = arrival - lastSample;
            if (dt > 10 && dt < 25) { tick = tick * 0.95 + dt * 0.05; arrJit = arrJit * 0.95 + Math.Abs(dt - tick) * 0.05; }
        }
        lastSample = arrival;
        if (active != 0 && active >= Rate) active = 0; // the user lowered the rate to (or below) the fallback
        window.Enqueue(changed); if (changed) windowNew++;
        if (window.Count > 120 && window.Dequeue()) windowNew--;
        if (TestMode) TakeScore();
        bool isNew = changed;
        if (TestMode && changed)
        {
            parity ^= 1;
            if (parity == 0) { host.Truth(); truthT = arrival; isNew = false; } // every other frame is the one to guess
        }
        else if (!TestMode)
        {
            // manual: 4 new in a row = pass-through, 2 repeats in the last 4 = back. Auto: half a second of new frames in a row
            // (a 50 fps game with a repeat every few ticks stays on the even grid), 3 repeats in the last 8 = back
            int keep = Auto ? 8 : 4;
            recent.Enqueue(changed); while (recent.Count > keep) recent.Dequeue();
            newRun = changed ? newRun + 1 : 0;
            if (passThrough)
            {
                if (recent.Count(c => !c) >= (Auto ? 3 : 2)) { passThrough = false; frames.Clear(); nextSlot = double.NaN; }
                else { if (changed) host.Direct(); if (Auto) AutoNote = "direct, 60 fps content"; return; }
            }
            else if (newRun >= (Auto ? 30 : 4))
            {
                // content changes every tick (60 fps game, menus): nothing to generate, show it straight away
                passThrough = true; frames.Clear(); nextSlot = double.NaN; pres.Flush();
                host.Direct(); return;
            }
        }
        if (isNew)
        {
            pres.WaitFree((host.CurReal + 1) % Ring); // the slot the upload overwrites must not be waiting to be shown
            double fgStart = Pacer.Now;
            host.Upload();
            bool cut = frames.Count > 0 && host.IsCut();
            if (cut) Cuts++;
            if (frames.Count > 0)
            {
                // real frame spacing, for the stats log: 33 ms = steady 30 fps, 50 = one dropped frame on the console, 67+ = more
                double gapMs = arrival - frames[^1].T;
                if (gapMs < 25) Int17++; else if (gapMs < 42) Int33++; else if (gapMs < 58) Int50++; else IntLong++;
                realGaps.Enqueue(gapMs); while (realGaps.Count > 3) realGaps.Dequeue();
            }
            frames.Add(new Real(nextId++, arrival, host.CurReal, cut));
            if (LatLog.On) LatLog.Real(nextId - 1, rawArrival, fgStart);
            if (frames.Count > Ring) frames.RemoveAt(0);
            upCost.Add(Pacer.Now - arrival);
            if (!double.IsNaN(pairNeed)) need.Add(pairNeed); // one sample per pair: its tightest frame decides the lag
            pairNeed = double.NaN;
            Lock(arrival + Delay);
        }
        Plan();
        Adapt();
    }

    // Phase-lock: the slot nearest to a real frame's display time should be exactly on it
    void Lock(double target)
    {
        double p = Period;
        if (Locked)
        {
            // the grid follows the screen, not the real frames: their content lands between slots and is made at its time
            if (double.IsNaN(nextSlot))
            {
                double first = Math.Max(target, pres.LastAt + p);
                nextSlot = DisplayClock.Nearest(first + Lead) - Lead;
                if (nextSlot < first - 0.5) nextSlot += DisplayClock.Refresh;
                phaseErr = 0; pres.Gap();
                return;
            }
            phaseErr = DisplayClock.Nearest(nextSlot + Lead) - Lead - nextSlot; // within half a refresh
            return;
        }
        if (VblankAlign && DisplayClock.Ok)
        {
            double d = DisplayClock.Nearest(target + Lead) - Lead - target, old = alignShift; // how far from a good present moment
            // set once at the start of a run, never glided: with FreeSync the vblanks follow the presents, so following them
            // chased its own tail (live: the shift slid 1.5 ms a second and wrapped every few seconds, each wrap a jump in
            // the picture's timeline plus late frames)
            if (!aligned || double.IsNaN(nextSlot)) { alignShift = ((alignShift + d) % p + p) % p; aligned = true; Realigns++; }
            target += alignShift - old;
        }
        else aligned = false;
        if (double.IsNaN(nextSlot))
        {
            nextSlot = Math.Max(target, pres.LastAt + p); // first frame of a run: start the grid on it
            phaseErr = 0; pres.Gap();
            return;
        }
        double e = target - nextSlot;
        e -= Math.Round(e / p) * p; // -P/2 .. P/2
        phaseErr = e;
    }

    // Decide every slot that can be decided now, in time order
    void Plan()
    {
        if (frames.Count == 0 || double.IsNaN(nextSlot)) return;
        while (true)
        {
            double p = Period, s = nextSlot, at = s - Delay, snap = p * 0.15; // a real frame within this of the slot is shown as it is
            int k = frames.Count - 1;
            while (k >= 0 && frames[k].T > at + snap) k--;
            if (k < 0) { Skipped++; Advance(); continue; } // older than anything still held
            var a = frames[k];
            if (Math.Abs(at - a.T) <= snap) { pres.Enqueue(s, a.Ring, p / 2, a.Id); shownId = a.Id; Advance(); continue; } // a real frame
            if (k == frames.Count - 1 && Extrapolate)
            {
                if (a.Id != shownId) { pres.Enqueue(s, a.Ring, p / 2, a.Id); shownId = a.Id; Advance(); continue; } // newest real first
                if (lastSample + tick - Margin + Lag <= s + (Steady(k) ? 1.0 : 0)) return; // the next real may still land here
                double span = k > 0 ? a.T - frames[k - 1].T : 0, ahead = at - a.T;
                // one source interval ahead at most, never across a cut; past that the newest real frame is held
                if (k == 0 || a.Cut || span < 10 || ahead > span * 1.1) { Holds++; HoldNote(ahead, Steady(k)); pres.Gap(); Advance(); continue; }
                MakeMid(s, p, 1 + (float)Math.Min(ahead / span, 1.0), a, a.Id);
                Advance(); continue;
            }
            if (k == frames.Count - 1 && Locked && a.T + Source + genAvg > s + Margin)
            {
                // Display lock: the grid does not follow the real frames, so a slot can fall just after the newest one, before the
                // next can arrive and be made. Show the newest real frame there (its motion is at most one slot early) instead
                // of repeating the previous picture; a repeat is the judder seen live (23 holds per second at 72 fps).
                if (a.Id != shownId) { pres.Enqueue(s, a.Ring, p / 2, a.Id); shownId = a.Id; EarlyReal++; }
                else { Holds++; pres.Gap(); }
                Advance(); continue;
            }
            if (k == frames.Count - 1)
            {
                // past the newest real frame: wait for the next one if it can still arrive in time (the presenter takes a
                // frame a little late, which is far less visible than repeating the previous picture), else hold.
                // Live a strict "by the slot" left ~7 holds a second at 120 fps with a perfectly steady 30 fps game.
                // Steady 30 fps (the last real step was ~33 ms, as the stats log showed live for the whole game): the grid
                // wanders a little (the sample clock is smoothed in OnSample), so wait 1 ms more. Uneven sources keep the strict rule.
                bool steady = Steady(k);
                if (lastSample + tick - Margin + Lag <= s + (steady ? 1.0 : 0)) return;
                // The grid drifts a little against the real frames, so a slot can land just after the newest one (within
                // a third of a slot): show that real frame there if it is not on screen yet, instead of holding the previous picture
                // (live: ~6 holds a second at 120 fps with a steady 30 fps game). Only after a steady 33 ms step; a hitch holds.
                if (at - a.T < p * 0.3 && a.Id != shownId && steady) { pres.Enqueue(s, a.Ring, p / 2, a.Id); shownId = a.Id; EarlyReal++; Advance(); continue; }
                Holds++; HoldNote(at - a.T, steady); pres.Gap(); Advance(); continue;
            }
            var b = frames[k + 1];
            if (b.Cut || k + 1 != frames.Count - 1) { if (b.Cut) Holds++; else Skipped++; pres.Gap(); Advance(); continue; }
            MakeMid(s, p, (float)((at - a.T) / (b.T - a.T)), a, b.Id);
            Advance();
        }
    }

    // One generated frame at moment t of the newest pair (t > 1: predicted past the newest real frame), queued for slot s.
    // False when it could not be made in time (the slot is left to the previous picture).
    bool MakeMid(double s, double p, float t, Real a, long newestId)
    {
        double at = s - Delay;
        int slot = midNext; midNext = (midNext + 1) % Ring;
        pres.WaitFree(Ring + slot);
        double g0 = Pacer.Now;
        if (g0 + genAvg > s + p / 2)
        {
            // cannot be ready in time any more: do not spend the GPU on it (that would push every later frame back too)
            Late++; lateWin++; Skipped++; pres.Gap();
            // the estimate only learns from frames that are made: decay it here, or one slow frame (seen live after a
            // restart) stops generation for good ("gen 0, skipped 95" every second)
            genAvg = Math.Max(2, genAvg * 0.85);
            return false;
        }
        host.Generate(t, slot);
        double ready = Pacer.Now;
        if (Debug && ready > s + Margin) Console.WriteLine($"    late {ready - s:F2} ms: slot {s:F1} newest {a.T:F1} last {lastSample:F1} t {t:F3} lag {Lag:F1} D {Delay:F1} gen {ready - g0:F1}");
        genCost.Add(ready - g0);
        genAvg = genAvg * 0.8 + (ready - g0) * 0.2;
        pairNeed = double.IsNaN(pairNeed) ? ready - s + Lag : Math.Max(pairNeed, ready - s + Lag);
        Generated++;
        if (ready > s + Margin) { Late++; lateWin++; }
        if (TestMode && !double.IsNaN(truthT) && Math.Abs(at - truthT) < 3) { host.Score(slot, a.Ring); truthT = double.NaN; }
        if (ready <= s + p / 2) { pres.Enqueue(s, Ring + slot, p / 2, newestId, t, g0, ready); return true; }
        Skipped++; pres.Gap(); return false;
    }

    // The last three real steps up to frame k were all ~33 ms (a steady 30 fps game, not a random 2/3 tick pattern)
    // (from realGaps: the frame list only holds Ring = 3 frames, so it cannot show three steps)
    bool Steady(int k)
    {
        if (realGaps.Count < 3) return false;
        foreach (var g in realGaps) if (Math.Abs(g - Source) >= 8) return false;
        return true;
    }

    // Timing tolerance: a few times the arrival jitter of the capture clock, 0.3..1.5 ms
    double Margin => Math.Clamp(arrJit * 3, 0.3, 1.5);

    void Advance()
    {
        double corr = Math.Clamp(phaseErr * 0.25, -0.25, 0.25);
        phaseErr -= corr;
        nextSlot += Period + corr;
        // Up quickly (late frames), down slowly: live the lag swung 31..44 ms within seconds (a low target, late frames, back
        // up), and every change of the delay speeds the picture up or slows it down a little (felt as rubber banding)
        Lag += Math.Clamp(lagTarget - Lag, Pacer.Now < settleUntil ? -0.1 : -0.01, 0.1); // the first seconds settle quickly
    }

    // Once a second: lag from recent costs; rate fallback when in-between frames come late, step back up when they fit again
    void Adapt()
    {
        double now = Pacer.Now;
        if (now < retuneAt) return;
        bool first = retuneAt == 0;
        retuneAt = now + 1000;
        if (first) return;
        if (need.Count >= 5) { need.Sort(); lagTarget = Math.Clamp(need[(int)(need.Count * 0.9)] + 1, 4, 15); }
        double c = P90(genCost), u = P90(upCost);
        int rate = ActiveRate;
        if (now - lastFallback > 60000) quickFalls = 0; // a quiet minute: forget earlier fallbacks
        // late frames first raise the lag (up to its cap); only late frames at the cap, or a rate that cannot fit, drop the rate
        if (rate > 60 && ((lateWin >= 2 && lagTarget >= 14.9) || (genCost.Count >= 5 && !Fits(rate, u, c))))
        {
            active = rate == 120 ? 90 : 60;
            // hysteresis: falling back soon after a climb is flapping, and each time it waits twice as long before the next
            // climb (10 s, 20, 40 ... 160); a cascade (120 -> 90 -> 60 in one spike) counts once
            if (now - lastClimb < 10000 && now - lastFallback > 3000) quickFalls++;
            backoff = 10000 * Math.Pow(2, Math.Clamp(quickFalls - 1, 0, 4));
            cooldownUntil = now + backoff; lastFallback = now; Fallbacks++;
            FallbackNote = $"{rate} -> {active} (late {lateWin}, lag cap {(lagTarget >= 14.9 ? "hit" : "free")}, upload p90 {u:F1} ms, frame p90 {c:F1} ms)";
            Rebase();
        }
        else if (rate < Rate && now > cooldownUntil && genCost.Count >= 5)
        {
            int up = rate == 60 ? 90 : 120;
            if (Fits(up, u, c, Auto ? 1.5 : 0)) { active = up == Rate ? 0 : up; FallbackNote = ""; lastClimb = now; Rebase(); }
            cooldownUntil = now + (Auto ? 3000 : 10000);
        }
        if (Auto && !passThrough)
        {
            double fps = ContentFps;
            string what = fps > 27 && fps < 33 ? "steady 30 fps game" : fps >= 33 ? $"uneven {fps:F0} fps, evened out" : fps > 0 ? $"{fps:F0} fps game" : "measuring";
            string why = ActiveRate == Rate ? "" : now < lastFallback + backoff ? ", GPU late at " + (ActiveRate == 60 ? 90 : 120) : ", testing headroom";
            AutoNote = $"{ActiveRate} fps, {what}{why}";
        }
        need.Clear(); genCost.Clear(); upCost.Clear(); lateWin = 0;
    }

    // Can rate r keep up: first in-between ready within the lag cap, and one source interval of work fits in 33.3 ms
    // Only what depends on the rate: the later in-between frames of a pair must not need more lag than the first one (the
    // first one needs u + c at any rate, so a slow first frame is no reason to drop), and one source interval of work must
    // fit in 33.3 ms. margin: extra headroom asked before stepping up (Auto), so a rate is only tried with room to spare.
    static bool Fits(int r, double u, double c, double margin = 0)
    {
        double p = 1000.0 / r; int mids = r / 30 - 1;
        double extra = Math.Max(0, (mids - 1) * (c - p));
        double room = Math.Max(0, 14 - (u + c));
        return extra + margin <= room && u + mids * c <= Source - 2 - margin * mids;
    }

    // New slot period: keep the next slot where it is (the content timeline stays continuous because D changes by exactly the
    // period difference), then phase-lock to the newest real frame on the new grid
    void Rebase() { if (frames.Count > 0) Lock(frames[^1].T + Delay); }

    static double P90(List<double> l) { if (l.Count == 0) return 0; var a = l.ToArray(); Array.Sort(a); return a[(int)(a.Length * 0.9)]; }

    void TakeScore()
    {
        if (host.ReadScore(false) is { } r) AddScore(r.gen, r.rep);
        double now = Pacer.Now;
        if (double.IsNaN(logAt)) logAt = now + LogEveryMs;
        if (now >= logAt)
        {
            logAt = now + LogEveryMs;
            if (sN > 0) host.Log($"{DateTime.Now:yyyy-MM-dd HH:mm:ss}  rate {ActiveRate}/{Rate}  frames {sN}  RIFE {sGen / sN:F2} dB (min {sMin:F2})  repeat {sRep / sN:F2} dB  late {sLate}  run avg RIFE {aGen / aN:F2} dB over {aN}");
            sGen = sRep = 0; sN = 0; sLate = 0; sMin = double.MaxValue;
        }
    }

    public void AddScore(double gen, double rep)
    {
        sGen += gen; sRep += rep; sN++; sMin = Math.Min(sMin, gen);
        aGen += gen; aRep += rep; aN++;
    }

    public string ScoreText => aN == 0 ? "score: waiting (needs a 60 fps source; 90 has no 1/2 step)" : $"score RIFE {aGen / aN:F2} dB vs repeat {aRep / aN:F2} dB ({aN} frames)";
    public (double gen, double rep, int n) ScoreTotals => (aN == 0 ? 0 : aGen / aN, aN == 0 ? 0 : aRep / aN, aN);

    // Per-second counters for the stats line; late also feeds the 10 s test log
    public (int gen, int late, int holds, int cuts, int skipped) TakeStats()
    {
        var r = (Generated, Late, Holds, Cuts, Skipped);
        sLate += Late;
        Generated = Late = Holds = Cuts = Skipped = 0;
        return r;
    }
}
