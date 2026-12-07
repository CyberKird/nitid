using System.Globalization;
using System.Text;

// Latency measurement (settings: Latency log, Latency marker). One CSV row per presented frame in %APPDATA%\Nitid\latency.csv
// and a p50/p95/p99 summary in latency-summary.txt when logging stops or Nitid closes. All times are Pacer ms (QPC), so the
// columns subtract directly. Off by default: nothing is written and no frame pays for it (one volatile read).
//   arrival_ms     the card delivered the real frame (driver timestamp mapped to QPC, before any smoothing)
//   fg_start_ms    real row: the scheduler began handling it (upload, cut check). generated row: the model/warp run began
//   gen_ready_ms   generated row only: that run finished on the GPU
//   plan_ms        the time the scheduler planned the present for
//   wait_ms        time spent on the waitable swap chain handle before drawing (0 when it is off)
//   present_ms     Present returned
//   display_ms     DXGI frame statistics: when that present reached the screen (empty when the driver gave no report)
// kind: R real frame, G generated, D direct (pass-through or frame generation off). src_id is the newest real frame the row
// shows (a generated row's age is counted from it). mode: output rate, grid, how Windows presents, waitable on/off.
static class LatLog
{
    public static volatile bool On;
    public static volatile bool Marker;
    public static volatile string Mode = "";
    public static string Dir = AppData.Dir; // the self-test points it elsewhere

    sealed class Row
    {
        public long Seq, Src; public char Kind; public float T = float.NaN; public string Mode = "";
        public double Arrival = double.NaN, FgStart = double.NaN, GenReady = double.NaN, Plan = double.NaN, Wait, Present, Display = double.NaN;
        public uint Count;
    }

    static readonly object lk = new();
    static StreamWriter? w;
    static readonly Dictionary<long, (double arrival, double start)> reals = new();
    static readonly List<Row> pending = new();
    static readonly Dictionary<char, List<double>[]> stat = new(); // per kind: arrival->present, present->display, arrival->display
    static long rows, shownNull, shownBack, shownJump, shownReject;
    const int Cap = 600_000; // per series: about 80 minutes at 120 fps
    static bool hooked;

    public static string CsvPath => Path.Combine(Dir, "latency.csv");
    public static string SummaryPath => Path.Combine(Dir, "latency-summary.txt");

    // Turn logging on or off (Apply calls it on every settings change; same state = nothing to do)
    public static void Enable(bool on)
    {
        lock (lk)
        {
            if (on == (w != null)) { On = on; return; }
            if (!on) { Close(); return; }
            try
            {
                Directory.CreateDirectory(Dir);
                if (File.Exists(CsvPath)) File.Copy(CsvPath, Path.Combine(Dir, "latency.prev.csv"), true);
                w = new StreamWriter(new FileStream(CsvPath, FileMode.Create, FileAccess.Write, FileShare.Read), new UTF8Encoding(false), 1 << 16);
                w.Write("seq,kind,src_id,t,mode,arrival_ms,fg_start_ms,gen_ready_ms,plan_ms,wait_ms,present_ms,present_count,display_ms,arrival_to_present,present_to_display,arrival_to_display\n");
                rows = 0; shownNull = shownBack = shownJump = shownReject = 0;
                stat.Clear(); reals.Clear(); pending.Clear();
                if (!hooked) { hooked = true; AppDomain.CurrentDomain.ProcessExit += (_, _) => Enable(false); }
                On = true;
            }
            catch { w = null; On = false; }
        }
    }

    static string F(double v) => double.IsNaN(v) ? "" : v.ToString("F3", CultureInfo.InvariantCulture);

    // A real frame was taken in (scheduler): its arrival and the moment the work on it began
    public static void Real(long id, double arrival, double start)
    {
        lock (lk) { if (w == null) return; reals[id] = (arrival, start); if (reals.Count > 64) foreach (var k in reals.Keys.Where(k => k + 32 < id).ToArray()) reals.Remove(k); }
    }

    // A frame was presented. count = DXGI present count (to join the screen report), src = newest real frame it shows (-1: none)
    public static void Presented(long seq, char kind, long src, float t, double genStart, double genReady, double plan, double wait, double present, uint count)
    {
        lock (lk)
        {
            if (w == null) return;
            var r = new Row { Seq = seq, Kind = kind, Src = src, T = t, Mode = Mode, GenReady = genReady, Plan = plan, Wait = wait, Present = present, Count = count };
            if (kind == 'G') r.FgStart = genStart;
            if (src >= 0 && reals.TryGetValue(src, out var a)) { r.Arrival = a.arrival; if (kind == 'R') r.FgStart = a.start; }
            else if (kind == 'D') { r.Arrival = genStart; } // direct rows pass their capture time in genStart
            pending.Add(r);
            if (pending.Count > 128) Write(pending[0]); // the report never came: write it without a screen time
            Drain(0);
        }
    }

    // DXGI says present #count reached the screen at ms (QPC). Rows up to that count are final (earlier ones were never reported)
    public static void Displayed(uint count, double ms)
    {
        lock (lk) { if (w == null) return; Drain(count, ms); }
    }

    // Why a screen report was not usable (see the dual-monitor note in the summary)
    public static void ReportIssue(char what)
    {
        lock (lk) { if (what == 'n') shownNull++; else if (what == 'b') shownBack++; else if (what == 'j') shownJump++; else shownReject++; }
    }
    public static string IssueNote { get { lock (lk) return $"dxgi stats null {shownNull} back {shownBack} jump {shownJump} reject {shownReject}"; } }

    static void Drain(uint count, double ms = double.NaN)
    {
        if (count == 0) return;
        while (pending.Count > 0 && pending[0].Count != 0 && pending[0].Count <= count)
        {
            var r = pending[0];
            if (r.Count == count) r.Display = ms;
            Write(r);
        }
    }

    static void Write(Row r)
    {
        pending.Remove(r);
        if (w == null) return;
        double a2p = r.Present - r.Arrival, p2d = r.Display - r.Present, a2d = r.Display - r.Arrival;
        w.Write(string.Create(CultureInfo.InvariantCulture, $"{r.Seq},{r.Kind},{r.Src},{(float.IsNaN(r.T) ? "" : r.T.ToString("F3", CultureInfo.InvariantCulture))},{r.Mode},{F(r.Arrival)},{F(r.FgStart)},{F(r.GenReady)},{F(r.Plan)},{F(r.Wait)},{F(r.Present)},{r.Count},{F(r.Display)},{F(a2p)},{F(p2d)},{F(a2d)}\n"));
        rows++;
        if (!stat.TryGetValue(r.Kind, out var s)) stat[r.Kind] = s = [new(), new(), new()];
        Add(s[0], a2p); Add(s[1], p2d); Add(s[2], a2d);
    }
    static void Add(List<double> l, double v) { if (!double.IsNaN(v) && v > -1000 && v < 10000 && l.Count < Cap) l.Add(v); }

    // Once a second from the capture loop: push buffered rows to disk
    public static void Tick() { lock (lk) { try { w?.Flush(); } catch { } } }

    static void Close()
    {
        On = false;
        while (pending.Count > 0) Write(pending[0]);
        if (w == null) return;
        try { w.Flush(); w.Dispose(); } catch { }
        w = null;
        try { File.WriteAllText(SummaryPath, Summary()); } catch { }
        if (Dir == AppData.Dir) StatsLog.Write("latency log closed: " + Summary().Replace("\n", " | "));
    }

    static double Pct(List<double> l, double p) { if (l.Count == 0) return double.NaN; var a = l.ToArray(); Array.Sort(a); return a[Math.Min(a.Length - 1, (int)(a.Length * p))]; }

    // p50 / p95 / p99 of the three intervals per frame kind, plus how trustworthy the screen times were
    public static string Summary()
    {
        var sb = new StringBuilder();
        sb.Append($"Nitid latency summary, {rows} frames, file {CsvPath}\n");
        string[] names = ["arrival -> present", "present -> screen", "arrival -> screen"];
        foreach (var (kind, label) in new[] { ('R', "real"), ('G', "generated"), ('D', "direct") })
        {
            if (!stat.TryGetValue(kind, out var s)) continue;
            for (int i = 0; i < 3; i++)
                sb.Append(string.Create(CultureInfo.InvariantCulture, $"{label,-9} {names[i],-19} n {s[i].Count,6}  p50 {Pct(s[i], .5):F2}  p95 {Pct(s[i], .95):F2}  p99 {Pct(s[i], .99):F2} ms\n"));
        }
        sb.Append($"screen reports: {IssueNoteUnlocked()}; monitors {Screen.AllScreens.Length}\n");
        sb.Append("arrival = the card delivered the frame; screen = DXGI frame statistics (no camera). Photon time needs the marker and a 240 fps camera.\n");
        return sb.ToString();
    }
    static string IssueNoteUnlocked() => $"null {shownNull}, backwards {shownBack}, skipped {shownJump}, out of range {shownReject}";

    // ---- marker: 16 squares in the top-left corner, the presented frame's seq in binary (bit 15 first, white = 1) ----
    public static int MarkerSize(int bufferHeight) => Math.Max(8, bufferHeight / 135);
    public static (int x, int y, int w, int h)[] MarkerRects(long seq, int bufferWidth, int bufferHeight, bool ones)
    {
        int sz = MarkerSize(bufferHeight);
        var l = new List<(int, int, int, int)>();
        for (int i = 0; i < 16; i++)
        {
            bool bit = ((seq >> (15 - i)) & 1) != 0;
            if (bit == ones && (i + 1) * sz <= bufferWidth) l.Add((i * sz, 0, sz, sz));
        }
        return l.ToArray();
    }

    // ---- offline self-test: --latsynth <dir> writes a synthetic session and checks the file ----
    public static int SelfTest(string dir)
    {
        Directory.CreateDirectory(dir);
        Dir = dir;
        var fails = new List<string>();
        void Check(bool ok, string what) { if (!ok) fails.Add(what); }

        // synthetic 30 fps source shown at 120 fps: real frame, then 3 generated; known intervals
        Enable(true);
        double t0 = 1000; long seq = 0; uint count = 0; uint shownUpTo = 0;
        Mode = "fg120-free-dir";
        for (int n = 0; n < 500; n++)
        {
            double arrival = t0 + n * 33.333;
            Real(n, arrival, arrival + 0.5);
            for (int k = 0; k < 4; k++)
            {
                double plan = arrival + 40 + k * 8.333, present = plan + 0.2; count++;
                bool real = k == 0;
                // real: 41.2 ms from arrival to present; generated: gen started at plan - 6, ready 3 ms later; screen 4.0 ms after present
                Presented(seq++, real ? 'R' : 'G', n, real ? float.NaN : k * 0.25f, plan - 6, plan - 3, plan, 0, present, count);
                if (count % 7 != 0) { Displayed(count, present + 4.0); shownUpTo = count; } // every 7th report missing: that row is written without a screen time
            }
            if (n % 100 == 0) { count++; Direct(seq++, arrival, arrival + 12, count); Displayed(count, arrival + 16); } // a few direct rows
        }
        ReportIssue('n'); ReportIssue('r');
        Enable(false);

        var lines = File.ReadAllLines(CsvPath);
        Check(lines.Length == 1 + 500 * 4 + 5, $"row count {lines.Length}");
        Check(lines[0].StartsWith("seq,kind,src_id,t,mode,arrival_ms"), "header");
        var cols = lines[1].Split(',');
        Check(cols.Length == 16 && cols[1] == "R" && cols[4] == "fg120-free-dir", "first row shape " + lines[1]);
        var gen = lines.Skip(1).Select(l => l.Split(',')).Where(c => c[1] == "G" && c[12] != "").ToArray();
        Check(gen.Length > 1000, "generated rows with a screen time " + gen.Length);
        Check(gen.All(c => Math.Abs(double.Parse(c[14], CultureInfo.InvariantCulture) - 4.0) < 0.01), "present->screen = 4.0");
        Check(Math.Abs(double.Parse(gen[0][13], CultureInfo.InvariantCulture) - (40 + 8.333 + 0.2)) < 0.01, "arrival->present of the first generated row " + gen[0][13]);
        var sum = File.ReadAllText(SummaryPath);
        Check(sum.Contains("real") && sum.Contains("generated") && sum.Contains("p99") && sum.Contains("direct"), "summary text");
        Check(sum.Contains("present -> screen") && sum.Contains("p50 4.00"), "summary p50 4.00:\n" + sum);

        // marker: 0xA5A5 = 1010 0101 1010 0101
        var ones = MarkerRects(0xA5A5, 3840, 2160, true); var zeros = MarkerRects(0xA5A5, 3840, 2160, false);
        Check(ones.Length == 8 && zeros.Length == 8, "marker split " + ones.Length);
        Check(ones[0].x == 0 && ones[0].w == 16 && ones[1].x == 2 * 16, "marker positions (4K squares are 16 px)");
        Check(MarkerSize(1080) == 8, "1080p squares 8 px");

        Console.WriteLine(sum);
        Console.WriteLine(fails.Count == 0 ? "latsynth: PASS (csv + summary + marker)" : "latsynth: FAIL\n  " + string.Join("\n  ", fails));
        return fails.Count == 0 ? 0 : 1;
    }

    // A frame shown without the model (pass-through, frame generation off): capture time in `arrival`
    public static void Direct(long seq, double arrival, double present, uint count)
        => Presented(seq, 'D', -1, float.NaN, arrival, double.NaN, double.NaN, 0, present, count);
}
