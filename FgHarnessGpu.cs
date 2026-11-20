using System.Diagnostics;
using System.Runtime.InteropServices;

// GPU parts of the harness. Test data (1920x1080 YUY2 rawvideo, BT.709 limited), made with ffmpeg from a 3840x2400 photo:
//   pan120.yuv / fast120.yuv: 5 frames of a 120 fps pan (10,3 and 24,6 px per frame): A, 1/4, 1/2, 3/4, B
//   pan90.yuv / fast90.yuv:   4 frames of a 90 fps pan at the same speeds: A, 1/3, 2/3, B
//   pan60.yuv:                90 frames of a 60 fps pan (20,6 px per frame) for test mode and live pacing
//   ffmpeg -loop 1 -framerate 120 -i img14.jpg -vf "scale=3840:-2,crop=1920:1080:x='300+10*n':y='200+3*n',
//          scale=out_color_matrix=bt709:out_range=tv,format=yuyv422" -frames:v 5 -f rawvideo pan120.yuv
static partial class FgHarness
{
    const int W = 1920, H = 1080, Frame = W * H * 2;

    static byte[][] LoadSeq(string path)
    {
        var all = File.ReadAllBytes(path);
        var r = new byte[all.Length / Frame][];
        for (int i = 0; i < r.Length; i++) r[i] = all.AsSpan(i * Frame, Frame).ToArray();
        return r;
    }

    static (Form form, Renderer r, FrameGen fg) Gpu()
    {
        var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
        var r = new Renderer(form.Handle, 320, 180);
        return (form, r, new FrameGen(r.AdapterIndex()));
    }

    static unsafe void Feed(Renderer r, FrameGen fg, byte[] f) { fixed (byte* p = f) r.NewFrame((IntPtr)p, W * 2, W, H, true, fg.Next()); }

    // PSNR over RGB, 16 px border ignored (as FgTest)
    static double Psnr(byte[] x, byte[] y)
    {
        double se = 0; long n = 0;
        for (int row = 16; row < H - 16; row++)
            for (int col = 16; col < W - 16; col++)
            {
                int i = (row * W + col) * 4;
                for (int c = 0; c < 3; c++) { double d = x[i + c] - y[i + c]; se += d * d; }
                n += 3;
            }
        return 10 * Math.Log10(255.0 * 255.0 / Math.Max(se / n, 1e-9));
    }

    static int Quality(string dir)
    {
        var (form, r, fg) = Gpu();
        var rgb = () => new byte[W * H * 4];
        foreach (var name in new[] { "pan90", "fast90", "pan120", "fast120" })
        {
            var seq = LoadSeq(Path.Combine(dir, name + ".yuv"));
            int k = seq.Length - 1; // pair A = 0, B = k, truths in between
            var truths = new List<byte[]>();
            for (int i = 1; i < k; i++) { Feed(r, fg, seq[i]); var t = rgb(); r.ReadRgb(1, t); truths.Add(t); }
            Feed(r, fg, seq[0]); Feed(r, fg, seq[k]);
            byte[] ra = rgb(), rb = rgb(), mid = rgb(), blend = rgb();
            r.ReadRgb(0, ra); r.ReadRgb(1, rb);
            Console.WriteLine($"{name} (A to B moves {(name.StartsWith("fast") ? "96,24" : "40,12")} px):");
            for (int i = 1; i < k; i++)
            {
                float t = (float)i / k;
                fg.Run(t); r.Interpolate(fg.Flow, fg.Mask, false, 0); r.ReadRgb(2, mid);
                for (int j = 0; j < blend.Length; j++) blend[j] = (byte)Math.Round(ra[j] * (1 - t) + rb[j] * t);
                double pr = Psnr(mid, truths[i - 1]), pb = Psnr(blend, truths[i - 1]), pp = Psnr(t < 0.5 ? ra : rb, truths[i - 1]), pa = Psnr(ra, truths[i - 1]);
                fg.Run(0.5f); r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, t); r.ReadRgb(2, mid);
                double pq = Psnr(mid, truths[i - 1]);
                Console.WriteLine($"  t={t:F3}: RIFE {pr:F2} dB   one run retimed {pq:F2}   blend {pb:F2}   nearest real {pp:F2}   repeat (30 fps) {pa:F2}");
                Check(pr > pb + 3 && pr > pp + 3, $"RIFE beats blend and repeat at t={t:F3}");
                if (name == "pan90" && i == 1) File.WriteAllBytes(Path.Combine(dir, "pan90_t033.rgba"), mid);
            }
        }

        // cost per source interval: upload of the new real frame + 1, 2 or 3 in-between frames (model + warp), GPU finished
        Console.WriteLine("cost per real frame pair (upload + in-between frames, GPU synced), 60 pairs each:");
        var a = LoadSeq(Path.Combine(dir, "pan120.yuv"));
        foreach (int n in new[] { 1, 2, 3 })
        {
            var tot = new List<double>(); var per = new List<double>(); var first = new List<double>();
            for (int i = 0; i < 70; i++)
            {
                long s0 = Stopwatch.GetTimestamp();
                Feed(r, fg, a[i % 2 == 0 ? 0 : 4]);
                for (int j = 1; j <= n; j++)
                {
                    long s1 = Stopwatch.GetTimestamp();
                    fg.Run((float)j / (n + 1)); r.Interpolate(fg.Flow, fg.Mask, false, j - 1); r.Sync();
                    if (i >= 10) { per.Add(Ms(s1)); if (j == 1) first.Add(Ms(s0)); }
                }
                if (i >= 10) tot.Add(Ms(s0));
                Thread.Sleep(Math.Max(1, 33 - (int)Ms(s0)));
            }
            Console.WriteLine($"  {n} per pair ({(n + 1) * 30} fps): pair total p50 {Pct(tot, .5):F1} p90 {Pct(tot, .9):F1} ms   per in-between frame p50 {Pct(per, .5):F1} p90 {Pct(per, .9):F1}   first ready after arrival p50 {Pct(first, .5):F1} p90 {Pct(first, .9):F1}");
        }
        fg.Dispose(); r.Dispose(); form.Dispose();
        Console.WriteLine(fails == 0 ? "fgquality: all checks passed" : $"fgquality: {fails} check(s) FAILED");
        return fails == 0 ? 0 : 1;
    }

    static double Ms(long s) => (Stopwatch.GetTimestamp() - s) * 1000.0 / Stopwatch.Frequency;
    static double Pct(List<double> l, double p) { var c = l.ToArray(); Array.Sort(c); return c.Length == 0 ? 0 : c[Math.Min(c.Length - 1, (int)(c.Length * p))]; }

    // Real FgLive (model, renderer, present thread) fed from files at a 60 Hz capture cadence
    static int TestMode(string dir)
    {
        var (form, r, fg) = Gpu();
        var seq = LoadSeq(Path.Combine(dir, "pan60.yuv"));
        int[] order = Enumerable.Range(0, seq.Length).Concat(Enumerable.Range(1, seq.Length - 2).Reverse()).ToArray(); // ping-pong, no jump
        var pins = seq.Select(f => GCHandle.Alloc(f, GCHandleType.Pinned)).ToArray();
        string log = Path.Combine(dir, "fg-test.log");
        if (File.Exists(log)) File.Delete(log);
        using var live = new FgLive(r, fg, log);
        var sch = live.Scheduler;
        sch.LogEveryMs = 3000;

        // one run: `ticks` capture ticks; game60 = every tick a new frame, else every frame shown for two ticks (30 fps game)
        (int gen, int late, int presented, (double, double, double) jit, string note) Run(int ticks, bool game60, int rate, bool test, bool auto)
        {
            sch.Rate = rate; sch.TestMode = test; sch.Auto = auto; sch.Reset();
            live.Presenter.TakeStats(); sch.TakeStats(); live.TakePresentTimes();
            double t0 = Pacer.Now + 30, tick = 1000.0 / 60;
            int gen = 0, late = 0, idx = 0;
            for (int i = 0; i < ticks; i++)
            {
                double cap = t0 + i * tick;
                Pacer.WaitUntil(cap + 1.5);
                bool changed = game60 || i % 2 == 0;
                if (changed && i > 0) idx++;
                var f = seq[order[idx % order.Length]];
                live.SetSample(pins[order[idx % order.Length]].AddrOfPinnedObject(), W * 2, W, H, true);
                sch.OnSample(cap, changed);
                if (i % 60 == 59) { var st = sch.TakeStats(); gen += st.gen; late += st.late; }
            }
            Pacer.WaitUntil(Pacer.Now + 60);
            var ps = live.Presenter.TakeStats();
            var pt = live.TakePresentTimes();
            Console.WriteLine($"    present: lock wait p50 {pt.waitP50:F3} p99 {pt.waitP99:F3} ms, Present call p50 {pt.callP50:F3} p99 {pt.callP99:F3} ms");
            return (gen, late, ps.presented, ps.jit, sch.Auto ? sch.AutoNote : "");
        }

        Run(180, false, 60, false, false); // warm-up: DirectML first runs and GPU clocks (not counted)
        Console.WriteLine("test mode (60 fps pan shown as 30 + generated, scored on the GPU):");
        var tm60 = Run(420, true, 60, true, false);
        var s60 = sch.ScoreTotals;
        Console.WriteLine($"  60 out: scored {s60.n}, RIFE {s60.gen:F2} dB vs repeat {s60.rep:F2} dB, generated {tm60.gen}, late {tm60.late}, jitter p50 {tm60.jit.Item1:F3} p99 {tm60.jit.Item2:F3} ms");
        Check(s60.n > 150, "scores arrive (one per generated frame)");
        Check(s60.gen > s60.rep + 5, "RIFE scores well above the repeat a 30 fps game shows");
        var logLines = File.Exists(log) ? File.ReadAllLines(log) : [];
        Console.WriteLine("  log: " + (logLines.Length > 0 ? logLines[^1] : "(none)"));
        Check(logLines.Length >= 2, $"summary appended to the log every interval ({logLines.Length} lines in 7 s at 3 s)");

        Console.WriteLine("live pacing on this GPU (30 fps pan, real model, present thread):");
        foreach (var (rate, auto) in new[] { (60, false), (90, false), (120, false), (120, true) })
        {
            var x = Run(auto ? 600 : 360, false, rate, false, auto);
            Console.WriteLine($"  {(auto ? "Auto" : rate + " out")}: active {sch.ActiveRate}, generated {x.gen}, late {x.late}, presented {x.presented}, jitter p50 {x.jit.Item1:F3} p99 {x.jit.Item2:F3} max {x.jit.Item3:F2} ms, delay {sch.Delay:F1} ms (lag {sch.Lag:F1}), fallbacks {sch.Fallbacks} {sch.FallbackNote}{(auto ? ", \"" + x.note + "\"" : "")}");
        }
        // display lock: slots on the compositor's refreshes (what the app does by default)
        DisplayClock.Start(r.Output); Pacer.WaitUntil(Pacer.Now + 600);
        Console.WriteLine($"display clock: ok {DisplayClock.Ok}, refresh {DisplayClock.Refresh:F3} ms ({1000 / DisplayClock.Refresh:F1} Hz)");
        Check(DisplayClock.Ok, "DwmGetCompositionTimingInfo reads the refresh");
        sch.DisplayLock = true;
        {
            var x = Run(360, false, 60, false, false);
            double k = sch.Period / DisplayClock.Refresh;
            double off = DisplayClock.Nearest(live.Presenter.LastAt + 2.0) - 2.0 - live.Presenter.LastAt;
            Console.WriteLine($"  60 locked: output {sch.OutFps:F1} fps ({k:F3} refreshes per frame), generated {x.gen}, late {x.late}, presented {x.presented}, jitter p50 {x.jit.Item1:F3} p99 {x.jit.Item2:F3} max {x.jit.Item3:F2} ms, last present {off:F2} ms from its refresh slot, delay {sch.Delay:F1} ms");
            Check(Math.Abs(k - Math.Round(k)) < 1e-6, "locked period is a whole number of refreshes");
            Check(Math.Abs(off) < 1.0, "presents sit on the refresh grid");
        }
        sch.DisplayLock = false;
        live.Dispose();
        foreach (var p in pins) p.Free();
        fg.Dispose(); r.Dispose(); form.Dispose();
        Console.WriteLine(fails == 0 ? "fgtestmode: all checks passed" : $"fgtestmode: {fails} check(s) FAILED");
        return fails == 0 ? 0 : 1;
    }
}
