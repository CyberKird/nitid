// Offline checks of frame generation (never opens the capture card, never shows a window).
//   --fgsched                  scheduler with a simulated host, in real time: present spacing, order, timesteps, hitches, fallback
//   --fgquality <dir>          real model on the GPU: in-between frames at 1/3 2/3 and 1/4 1/2 3/4 vs a 90/120 fps pan, timing
//   --fgtestmode <dir>         real FgLive (model, renderer, present thread) fed from files: test mode score + live pacing
// Returns exit code 0 when every check passes. Test data for the GPU runs: see FgHarnessGpu.cs.
static partial class FgHarness
{
    public static int Run(string[] a)
    {
        try
        {
            return a[0] switch
            {
                "--fgsched" => Sched(a.Length > 1 ? a[1] : null),
                "--fgquality" when a.Length > 1 => Quality(a[1]),
                "--fghalo" when a.Length > 1 => Halo(a[1]),
                "--fgextra" when a.Length > 1 => Extra(a[1], a.Length > 2 ? a[2] : null),
                "--fgtestmode" when a.Length > 1 => TestMode(a[1]),
                _ => Usage(),
            };
        }
        catch (Exception ex) { Console.WriteLine("FAILED: " + ex); return 2; }
    }

    static int Usage() { Console.WriteLine("usage: --fgsched | --fgquality <dir> | --fgtestmode <dir>"); return 2; }

    static int fails;
    static void Check(bool ok, string what) { Console.WriteLine($"  [{(ok ? "ok" : "FAIL")}] {what}"); if (!ok) fails++; }

    // ---------- simulated host ----------
    sealed class Sim : IFgHost
    {
        public double UploadMs = 2, GenMs = 5;
        public double Content;                 // content time of the current sample (the game's own clock)
        public readonly double[] ringT = new double[Renderer.Ring], midT = new double[Renderer.Ring];
        public readonly List<float> ts = new();
        public readonly List<(double at, double content, bool mid)> shown = new();
        public int cur, directs, truths, scores, pending;
        double prevT, truthC = double.NaN;
        public readonly List<double> scoreErr = new();

        public void Upload() { Pacer.WaitUntil(Pacer.Now + UploadMs); prevT = ringT[cur]; cur = (cur + 1) % Renderer.Ring; ringT[cur] = Content; }
        public bool IsCut() => false;
        public int CurReal => cur;
        public void Generate(float t, int slot) { Pacer.WaitUntil(Pacer.Now + GenMs); ts.Add(t); midT[slot] = prevT + t * (ringT[cur] - prevT); }
        public void Direct() { lock (shown) shown.Add((Pacer.Now, Content, false)); directs++; }
        public void Truth() { truths++; truthC = Content; }
        public void Score(int slot, int real) { scores++; scoreErr.Add(Math.Abs(midT[slot] - truthC)); }
        public (double gen, double rep)? ReadScore(bool wait) => null;
        public void Log(string line) { }
        public void Present(int img) { double c = img < Renderer.Ring ? ringT[img] : midT[img - Renderer.Ring]; lock (shown) shown.Add((Pacer.Now, c, img >= Renderer.Ring)); }
    }

    // A capture of `seconds` at 60 Hz: ticksPer(i) = how many capture ticks game frame i stays on screen (2 = steady 30 fps)
    record Scenario(string Name, int Rate, double GenMs, Func<int, int> TicksPer, bool Test = false, double Seconds = 4, bool Auto = false, Func<double, double>? GenAt = null, double ArrJitMs = 0, bool LowLag = false);

    static int Sched(string? only)
    {
        var rnd = new Random(7);
        var list = new List<Scenario>
        {
            new("steady 30 fps, 60 out", 60, 5, _ => 2),
            new("steady 30 fps, 90 out", 90, 5, _ => 2),
            new("steady 30 fps, 120 out", 120, 5, _ => 2),
            new("steady 30 fps, 120 out, arrival jitter 0..6 ms (live clock)", 120, 5, _ => 2, Seconds: 6, ArrJitMs: 6),
            new("hitches A A A B every 7th frame, 120 out", 120, 5, i => i % 7 == 6 ? 3 : 2),
            new("steady 30 fps, 120 out, low lag", 120, 5, _ => 2, LowLag: true),
            new("steady 30 fps, 120 out, low lag, arrival jitter 0..6 ms (live clock)", 120, 5, _ => 2, Seconds: 6, ArrJitMs: 6, LowLag: true),
            new("hitches A A A B every 7th frame, 120 out, low lag", 120, 5, i => i % 7 == 6 ? 3 : 2, LowLag: true),
            new("base PS5 under 30 (random 2/3 ticks), 90 out", 90, 5, _ => rnd.NextDouble() < 0.25 ? 3 : 2),
            new("too slow for 120 (11 ms per frame): fallback", 120, 11, _ => 2, Seconds: 6),
            new("60 fps game: pass-through", 120, 5, _ => 1),
            new("test mode on a 60 fps source, 60 out", 60, 5, _ => 1, Test: true),
            new("test mode on a 60 fps source, 120 out", 120, 5, _ => 1, Test: true),
            new("Auto: steady 30 fps game", 120, 5, _ => 2, Seconds: 9, Auto: true),
            new("Auto: 60 fps game", 120, 5, _ => 1, Auto: true),
            new("Auto: 45 fps game (1,1,2 ticks)", 120, 5, i => i % 3 == 2 ? 2 : 1, Seconds: 9, Auto: true),
            new("Auto: lateness spike (13 ms per frame from 7 to 10 s)", 120, 5, _ => 2, Seconds: 26, Auto: true, GenAt: t => t >= 7 && t < 10 ? 13 : 5),
        };
        foreach (var sc in list) if (only == null || sc.Name.Contains(only)) RunScenario(sc);
        Console.WriteLine(fails == 0 ? "fgsched: all checks passed" : $"fgsched: {fails} check(s) FAILED");
        return fails == 0 ? 0 : 1;
    }

    static void RunScenario(Scenario sc)
    {
        Console.WriteLine($"{sc.Name}:");
        var sim = new Sim { GenMs = sc.GenMs };
        var pres = new FgPresenter(Renderer.Ring * 2, img => sim.pending = img, () => sim.Present(sim.pending));
        var sch = new FgScheduler(sim, pres) { Rate = sc.Rate, TestMode = sc.Test, Auto = sc.Auto, Extrapolate = sc.LowLag };
        sch.Reset();
        var trace = new List<(double t, int rate, bool pass)>();
        var jr = new Random(3);
        double tick = 1000.0 / 60, t0 = Pacer.Now + 50;
        int n = (int)(sc.Seconds * 60), game = 0, left = sc.TicksPer(0);
        double content = 0;
        int fallbacks = 0;
        var rates = new HashSet<int>();
        for (int i = 0; i < n; i++)
        {
            double cap = t0 + i * tick + (jr.NextDouble() - 0.5) * 0.4;            // capture clock, +-0.2 ms
            Pacer.WaitUntil(cap + 1 + jr.NextDouble() * 2);                      // USB delivery 1..3 ms later (or later if busy)
            bool changed = i == 0 || left == 0;
            if (left == 0) { game++; left = sc.TicksPer(game); content = cap - t0; }
            left--;
            sim.Content = content;
            if (sc.GenAt != null) sim.GenMs = sc.GenAt((cap - t0) / 1000);
            sch.OnSample(cap + jr.NextDouble() * sc.ArrJitMs, changed);
            rates.Add(sch.ActiveRate);
            if (trace.Count == 0 || trace[^1].rate != sch.ActiveRate || trace[^1].pass != sch.PassThrough) trace.Add(((cap - t0) / 1000, sch.ActiveRate, sch.PassThrough));
            fallbacks = sch.Fallbacks;
        }
        Pacer.WaitUntil(Pacer.Now + 80);
        var st = sch.TakeStats();
        Console.WriteLine($"  holds {st.holds}, early real {sch.EarlyReal}, skipped {st.skipped}, late {st.late}{sch.TakeHoldNote()}");
        var ps = pres.TakeStats();
        pres.Dispose();

        List<(double at, double content, bool mid)> s;
        lock (sim.shown) s = sim.shown.ToList();
        var jit = ps.jit;
        Console.WriteLine($"  presented {s.Count} ({s.Count(x => x.mid)} generated), active rate now {sch.ActiveRate}, delay {sch.Delay:F1} ms, lag {sch.Lag:F1}, fallbacks {fallbacks}, rates seen {string.Join("/", rates.Order())}");
        Console.WriteLine($"  present jitter (interval vs plan) p50 {jit.p50:F3} p99 {jit.p99:F3} max {jit.max:F3} ms, over 1 ms {ps.overdue}, dropped {ps.dropped}");
        if (sc.Auto) Console.WriteLine($"  Auto: \"{sch.AutoNote}\"   rate trace: {string.Join("  ", trace.Select(x => $"{x.t:F1}s {(x.pass ? "direct" : x.rate.ToString())}"))}");
        if (sc.Name.StartsWith("60 fps game")) { Check(sim.directs > n * 0.9, $"pass-through shows every frame directly ({sim.directs}/{n})"); return; }
        if (sc.Name.StartsWith("Auto: 60"))
        {
            Check(sch.PassThrough && sch.AutoNote.StartsWith("direct"), "Auto shows 60 fps content directly");
            Check(sim.directs > n - 40, $"direct after half a second ({sim.directs}/{n})");
            return;
        }

        // order: content time never goes back
        int back = 0;
        for (int i = 1; i < s.Count; i++) if (s[i].content < s[i - 1].content - 0.01) back++;
        Check(back == 0, $"content order (steps back: {back})");
        // motion is time-correct: present time - content time constant (skip the first second: lag settles)
        // only over the last stretch at one rate (D changes with the rate)
        double segStart = t0 + 1000 * Math.Max(1.2, trace.Count > 0 ? trace[^1].t + 1.2 : 1.2);
        var off = s.Where(x => x.at > segStart).Select(x => x.at - t0 - x.content).ToList();
        if (off.Count > 10)
        {
            off.Sort();
            double spread = off[(int)(off.Count * 0.98)] - off[(int)(off.Count * 0.02)];
            Console.WriteLine($"  display - content offset p2..p98 spread {spread:F2} ms (constant = motion keeps its speed)");
            // steady content lands exactly on slots; after a hitch a real frame may be shown up to 0.15 P off its moment
            double lim = sc.Name.StartsWith("hitches") || sc.Name.StartsWith("base PS5") || sc.Name.Contains("45 fps") ? 2 * 0.15 * 1000.0 / sch.ActiveRate + 1 : sc.ArrJitMs > 0 ? 2.5 : 1.5; // 0..6 ms arrival noise: the smoothed clock leaves ~2 ms
            Check(spread < lim, $"time-correct steps (offset spread < {lim:F1} ms)");
        }
        var steady = s.Where(x => x.at > t0 + 1200).ToList();
        var gaps = new List<double>();
        for (int i = 1; i < steady.Count; i++) gaps.Add(steady[i].at - steady[i - 1].at);
        double p = 1000.0 / sch.ActiveRate;
        if (sc.Name.StartsWith("steady"))
        {
            Check(jit.p99 < 1.0, $"present spacing within 1 ms (p99 {jit.p99:F3})");
            Check(gaps.Count > 0 && gaps.All(g => Math.Abs(g - p) < 1.0), $"every interval {p:F2} +-1 ms (min {gaps.DefaultIfEmpty().Min():F2} max {gaps.DefaultIfEmpty().Max():F2})");
            int k = sc.Rate / 30;
            var want = Enumerable.Range(1, k - 1).Select(j => (sc.LowLag ? 1f : 0f) + (float)j / k).ToArray();
            if (sc.LowLag) Check(sch.Delay < 12, $"low lag: real frames shown {sch.Delay:F1} ms after arrival (interpolation holds ~25 + lag)");
            // low lag measures t against the last real step, so arrival noise counts once more (0.05 = ~1.7 ms at 30 fps)
            float tolT = sc.LowLag && sc.ArrJitMs > 0 ? 0.05f : 0.03f;
            int bad = sim.ts.Skip(sim.ts.Count / 4).Count(t => want.All(w => Math.Abs(t - w) > tolT));
            if (bad > 0) Console.WriteLine("  odd timesteps: " + string.Join(" ", sim.ts.Skip(sim.ts.Count / 4).Where(t => want.All(w => Math.Abs(t - w) > tolT)).Select(t => t.ToString("F3"))));
            Check(bad == 0, $"timesteps are {string.Join(", ", want.Select(w => w.ToString("F3")))} (off: {bad})");
            Check(sch.Fallbacks == 0, "no fallback");
        }
        if (sc.Name.StartsWith("hitches") || sc.Name.StartsWith("base PS5"))
        {
            Check(jit.p99 < 1.5, $"presents that happen stay on the grid (p99 {jit.p99:F3}; a steady source may wait 1 ms by design)");
            Check(gaps.All(g => Math.Abs(g - Math.Round(g / p) * p) < Math.Max(0.12 * p, 2.1)), "gaps are whole slots (holds; a present may be up to 2 ms late by design)");
            var odd = sim.ts.Where(t => Math.Abs(t * (sc.Rate / 30) - Math.Round(t * (sc.Rate / 30))) > 0.05).Count();
            Console.WriteLine($"  timesteps not on 1/{sc.Rate / 30} (from the real gap of a hitch): {odd} of {sim.ts.Count}");
            Check(odd > 0, "uneven gaps get their own timesteps");
        }
        if (sc.Name.Contains("fallback"))
        {
            Check(fallbacks >= 1 && sch.ActiveRate < 120, $"dropped to a lower rate ({sch.ActiveRate}), saved choice still {sch.Rate}");
            Check(sch.Rate == 120, "user's rate untouched");
        }
        if (sc.Name.StartsWith("Auto: steady"))
        {
            Check(sch.ActiveRate == 120 && sch.AutoNote.Contains("steady 30"), "Auto climbs to 120 on a steady 30 fps game");
            Check(trace.Count <= 3 && sch.Fallbacks == 0, $"no flapping ({trace.Count - 1} rate changes, {sch.Fallbacks} fallbacks)");
        }
        if (sc.Name.StartsWith("Auto: 45"))
        {
            Check(!sch.PassThrough && trace.All(x => !x.pass), "uneven 45 fps stays on the even grid (not shown directly)");
            Check(jit.p99 < 1.0, $"even presents (p99 {jit.p99:F3})");
            Check(sch.AutoNote.Contains("uneven 45"), "Auto names it uneven 45 fps");
        }
        if (sc.Name.StartsWith("Auto: lateness"))
        {
            var during = trace.Where(x => x.t > 7 && x.t < 11).ToList();
            Check(during.Any(x => x.rate < 120), "drops below 120 during the spike");
            bool climbEarly = false;
            for (int i = 1; i < trace.Count; i++) if (trace[i].t > 7.5 && trace[i].t < 16 && trace[i].rate > trace[i - 1].rate) climbEarly = true;
            Check(!climbEarly, "no climb back during the spike or within 6 s after it (hysteresis)");
            Check(sch.ActiveRate == 120, $"back at 120 after a stable period (now {sch.ActiveRate})");
            Check(trace.Count <= 7, $"few rate changes ({trace.Count - 1})");
        }
        if (sc.Test)
        {
            Check(sim.truths > n * 0.45, $"every other frame is a reference ({sim.truths})");
            Check(sim.scores > sim.truths * 0.8, $"scored frames {sim.scores} of {sim.truths}");
            Check(sim.scoreErr.Count > 0 && sim.scoreErr.Max() < 2.5, $"scored frame matches its reference in time (max {sim.scoreErr.DefaultIfEmpty().Max():F2} ms)");
        }
    }
}
