using System.Diagnostics;
using System.Runtime.InteropServices;

// --fgtest <dir> <name>: reads <name>_0.yuv, <name>_1.yuv, <name>_2.yuv (1920x1080 YUY2: A, the true middle, B), runs the
// frame generation path and prints PSNR of the in-between frame against the true middle, next to a 50/50 blend and a repeat
// (what a 30 fps game shows), plus the time per in-between frame. Writes <name>_mid.rgba for a look.
static class FgTest
{
    const int W = 1920, H = 1080;

    public static unsafe void Run(string dir, string name, bool steady)
    {
        using var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
        var r = new Renderer(form.Handle, 320, 180);
        var fg = new FrameGen(r.AdapterIndex());
        byte[] Load(int k) => File.ReadAllBytes(Path.Combine(dir, $"{name}_{k}.yuv"));
        byte[] a = Load(0), t = Load(1), b = Load(2);
        var truth = new byte[W * H * 4]; var ra = new byte[W * H * 4]; var rb = new byte[W * H * 4]; var mid = new byte[W * H * 4];
        void Feed(byte[] f) { fixed (byte* p = f) r.NewFrame((IntPtr)p, W * 2, W, H, true, fg.Next()); }

        Feed(t); r.ReadRgb(1, truth);
        Feed(a); Feed(b);
        r.ReadRgb(0, ra); r.ReadRgb(1, rb);
        fg.Run(); r.Interpolate(fg.Flow, fg.Mask, steady); r.ReadRgb(2, mid);
        var blend = new byte[W * H * 4];
        for (int i = 0; i < blend.Length; i++) blend[i] = (byte)((ra[i] + rb[i] + 1) / 2);
        File.WriteAllBytes(Path.Combine(dir, $"{name}_mid.rgba"), mid);

        // timing: the live path per in-between frame (upload + convert + half readback + model + warp)
        // frame in = NewFrame + IsCut (what the live path does before the model), model = Run, warp = Interpolate + GPU done.
        // cpu = process CPU time per in-between frame (all threads, ORT included); alloc = managed bytes allocated per frame.
        const int N = 240;
        var ts = new List<double>(N); var tf = new List<double>(N); var tm = new List<double>(N); var tw = new List<double>(N);
        static double Ms(long s) => (Stopwatch.GetTimestamp() - s) * 1000.0 / Stopwatch.Frequency;
        for (int i = 0; i < 6; i++) { Feed(i % 2 == 0 ? a : b); fg.IsCut(); fg.Run(); r.Interpolate(fg.Flow, fg.Mask, steady); r.Sync(); }
        var proc = Process.GetCurrentProcess(); proc.Refresh();
        var cpu0 = proc.TotalProcessorTime; long alloc0 = GC.GetAllocatedBytesForCurrentThread();
        for (int i = 0; i < N; i++)
        {
            long s = Stopwatch.GetTimestamp();
            Feed(i % 2 == 0 ? a : b); fg.IsCut(); tf.Add(Ms(s));
            long s1 = Stopwatch.GetTimestamp(); fg.Run(); tm.Add(Ms(s1));
            long s2 = Stopwatch.GetTimestamp(); r.Interpolate(fg.Flow, fg.Mask, steady); r.Sync(); tw.Add(Ms(s2));
            ts.Add(Ms(s));
            Thread.Sleep(16);
        }
        long alloc = (GC.GetAllocatedBytesForCurrentThread() - alloc0) / N;
        proc.Refresh(); double cpu = (proc.TotalProcessorTime - cpu0).TotalMilliseconds / N;
        static string P(List<double> l) { l.Sort(); return $"{l[l.Count / 2]:F2}/{l[l.Count * 9 / 10]:F2}"; }
        string msg = $"{name}: RIFE {Psnr(mid, truth):F2} dB   blend {Psnr(blend, truth):F2} dB   repeat {Psnr(ra, truth):F2} dB   " +
                     $"ms p50/p90: total {P(ts)}  frame in {P(tf)}  model {P(tm)}  warp {P(tw)}   cpu {cpu:F2} ms/frame  alloc {alloc} B/frame";
        Console.WriteLine(msg);
        File.AppendAllText(Path.Combine(dir, "results.txt"), msg + Environment.NewLine);
        fg.Dispose();
        string cap = CaptureCost(r, a, b) + Environment.NewLine + WaitCost();
        Console.WriteLine(cap);
        File.AppendAllText(Path.Combine(dir, "results.txt"), cap + Environment.NewLine);
        r.Dispose();
    }

    // The per-frame CPU work outside frame generation: repeat detection (the old full-copy IsNew next to RepeatCheck, same
    // decisions asserted) on a noisy repeat, a new frame and a frame that changes only in its last rows; and the direct path
    // (upload + draw + present, frame generation off). Microseconds per call, p50.
    static unsafe string CaptureCost(Renderer r, byte[] a, byte[] b)
    {
        var rnd = new Random(7);
        var noisy = (byte[])a.Clone();
        for (int i = 0; i < noisy.Length; i++) if (rnd.Next(3) == 0) noisy[i] = (byte)Math.Clamp(noisy[i] + rnd.Next(-2, 3), 0, 255);
        var late = (byte[])a.Clone();
        for (int i = late.Length * 95 / 100; i < late.Length; i++) late[i] = (byte)(255 - late[i]);
        byte[]? prev = null;
        bool Old(ReadOnlySpan<byte> cur)
        {
            if (prev != null && prev.Length == cur.Length)
            {
                bool same = true;
                for (int i = 0; i < cur.Length && same; i += 5) same = Math.Abs(cur[i] - prev[i]) <= 6;
                if (same) return false;
            }
            else prev = new byte[cur.Length];
            cur.CopyTo(prev);
            return true;
        }
        var rc = new RepeatCheck();
        string Case(byte[] first, byte[] second)
        {
            var to = new List<double>(); var tn = new List<double>();
            for (int k = 0; k < 200; k++)
            {
                Old(first); rc.IsNew(first); // reference = first
                long s0 = Stopwatch.GetTimestamp(); bool o = Old(second); to.Add(Stopwatch.GetElapsedTime(s0).TotalMicroseconds);
                long s1 = Stopwatch.GetTimestamp(); bool n = rc.IsNew(second); tn.Add(Stopwatch.GetElapsedTime(s1).TotalMicroseconds);
                if (o != n) throw new InvalidOperationException("RepeatCheck disagrees with the old IsNew");
                Old(first); rc.IsNew(first); Old(first); rc.IsNew(first);
            }
            to.Sort(); tn.Sort();
            return $"{to[100]:F0}->{tn[100]:F0}";
        }
        string rep = Case(a, noisy), nw = Case(a, b), lt = Case(a, late);
        // edges of the tolerance: one byte anywhere moved by -9..9 (sampled or not), plus a short last frame
        for (int k = 0; k < 4000; k++)
        {
            var f = k % 2 == 0 ? a : noisy;
            int at = k < 3990 ? rnd.Next(f.Length) : f.Length - 1 - (k - 3990);
            byte keep = f[at];
            f[at] = (byte)Math.Clamp(keep + rnd.Next(-9, 10), 0, 255);
            Old(a); rc.IsNew(a);
            if (Old(f) != rc.IsNew(f)) throw new InvalidOperationException($"RepeatCheck disagrees at byte {at}");
            f[at] = keep;
        }
        var odd = new byte[1003]; Old(odd); rc.IsNew(odd); odd[1000] = 9;
        if (Old(odd) != rc.IsNew(odd)) throw new InvalidOperationException("RepeatCheck disagrees on a short frame");
        var proc = Process.GetCurrentProcess();
        var td = new List<double>(120);
        r.SetTarget(320, 180);
        proc.Refresh(); var cpu0 = proc.TotalProcessorTime; long al0 = GC.GetAllocatedBytesForCurrentThread();
        for (int k = 0; k < 120; k++)
        {
            long s = Stopwatch.GetTimestamp();
            fixed (byte* p = k % 2 == 0 ? a : b) r.Draw((IntPtr)p, W * 2, W, H, true);
            td.Add(Stopwatch.GetElapsedTime(s).TotalMicroseconds);
            Thread.Sleep(16);
        }
        long al = (GC.GetAllocatedBytesForCurrentThread() - al0) / 120;
        proc.Refresh(); double cpu = (proc.TotalProcessorTime - cpu0).TotalMilliseconds / 120;
        td.Sort();
        return $"capture us p50 old->new: repeat {rep}  new {nw}  late change {lt}   direct path: draw {td[60]:F0} us  cpu {cpu:F2} ms/frame  alloc {al} B/frame";
    }

    // The scheduler's wait before a present (Program.Wait: Sleep(1) above 1.5 ms, then spin) next to PreciseWait, for the
    // waits it sees (about 1.5 ms before a generated frame, about 8 ms before the real one): lateness p50/p95/max in us and CPU
    // time of this thread per wait.
    [DllImport("kernel32.dll")] static extern bool GetThreadTimes(IntPtr t, out long c, out long e, out long k, out long u);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentThread();
    static string WaitCost()
    {
        static void Old(long until)
        {
            while (true)
            {
                double left = (until - Stopwatch.GetTimestamp()) * 1000.0 / Stopwatch.Frequency;
                if (left <= 0) return;
                if (left > 1.5) Thread.Sleep(1); else Thread.SpinWait(50);
            }
        }
        static double Cpu() { GetThreadTimes(GetCurrentThread(), out _, out _, out long k, out long u); return (k + u) / 10_000.0; }
        string One(Action<long> wait, double ms)
        {
            var late = new List<double>(100);
            for (int i = 0; i < 5; i++) wait(Stopwatch.GetTimestamp() + Stopwatch.Frequency / 500); // JIT, timer creation
            double c0 = Cpu();
            for (int i = 0; i < 100; i++)
            {
                long until = Stopwatch.GetTimestamp() + (long)(ms * Stopwatch.Frequency / 1000);
                wait(until);
                late.Add((Stopwatch.GetTimestamp() - until) * 1e6 / Stopwatch.Frequency);
                Thread.Sleep(3);
            }
            double cpu = (Cpu() - c0 - 0) / 100;
            late.Sort();
            return $"late {late[50]:F0}/{late[95]:F0}/{late[99]:F0} us cpu {cpu:F2} ms";
        }
        Program.BoostThread(); // as the capture thread
        var sb = new System.Text.StringBuilder("wait old -> new:");
        foreach (double ms in new[] { 1.5, 8.0 }) sb.Append($"  {ms} ms: [{One(Old, ms)}] -> [{One(PreciseWait.Until, ms)}]");
        return sb.ToString();
    }

    // PSNR over RGB, ignoring a 16 px border (clamped edges of the pan are not motion)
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
}
