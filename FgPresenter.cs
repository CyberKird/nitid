// Present thread for frame generation. The capture thread makes pictures ahead of time into ring slots and queues them here with
// the exact time each must appear; this thread only waits (Pacer) and presents, so a model run never delays a present and the
// output cadence stays even. Images are ring numbers (see Renderer.Ring): a slot is busy until its present is done.
sealed class FgPresenter : IDisposable
{
    readonly record struct Item(double At, int Image, double MaxLate, bool AfterGap, long Epoch, long Src, float T, double GenStart, double GenReady);
    readonly Action<int> prepare;   // draw the image into the back buffer (ahead of time)
    readonly Action flip;           // present it (at the exact time)
    public double PrepareMs = 1.5;  // how long before its time an image is drawn
    readonly Func<(uint count, double ms)?>? shown; // driver report of the last displayed present, if any
    readonly Func<uint>? presentCount;
    readonly Func<double>? waitFrame; // waitable swap chain: blocks until Windows can take a frame, returns ms waited (null = off)
    public long CurSeq; // number of the frame being drawn now (the latency marker shows it)
    long seq;
    readonly object lk = new();
    readonly Queue<Item> q = new();
    readonly int[] busy;
    readonly Thread thread;
    readonly Dictionary<uint, double> planByCount = new(), callByCount = new();
    // present call -> on screen, per displayed present (driver report): ~1 ms with independent flip (FreeSync works), ~9 ms
    // when the desktop compositor takes the frame (measured with PresentMon on the user's PC). Last 60.
    readonly double[] lat = new double[60]; int latN, latI;
    volatile bool running = true;
    long epoch;
    bool gap = true;
    uint lastShownCount; double lastShownMs;
    // stats (under lk)
    public readonly Cadence Calls = new(), Display = new();
    public int Presented, Overdue, Dropped;
    public double LastAt = double.NegativeInfinity; // plan time of the last queued item

    public FgPresenter(int images, Action<int> prepare, Action flip, Func<(uint, double)?>? shown = null, Func<uint>? presentCount = null, Func<double>? waitFrame = null)
    {
        busy = new int[images];
        this.prepare = prepare; this.flip = flip; this.shown = shown; this.presentCount = presentCount; this.waitFrame = waitFrame;
        thread = new Thread(Loop) { IsBackground = true, Name = "fg present", Priority = ThreadPriority.Highest };
        thread.Start();
    }

    // src, t, genStart, genReady only feed the latency log (LatLog)
    public void Enqueue(double at, int image, double maxLate, long src = -1, float t = float.NaN, double genStart = double.NaN, double genReady = double.NaN)
    {
        lock (lk)
        {
            q.Enqueue(new Item(at, image, maxLate, gap, epoch, src, t, genStart, genReady));
            gap = false; busy[image]++; LastAt = at;
            Monitor.PulseAll(lk);
        }
    }

    // A slot with nothing new on purpose (hold): the next interval is not a cadence error
    public void Gap() { lock (lk) gap = true; }

    public bool Busy(int image) { lock (lk) return busy[image] > 0; }

    // Before the capture thread holds the GPU context for `holdMs`: if the next flip falls inside that, wait until it is done.
    // The draw before it needs the context too, but it starts PrepareMs early, so a short hold only delays it, not the flip.
    public void Clear(double holdMs)
    {
        lock (lk)
        {
            long until = Environment.TickCount64 + 30;
            while (q.Count > 0 && Environment.TickCount64 < until)
            {
                double flipAt = q.Peek().At, now = Pacer.Now;
                if (flipAt - now > holdMs + 0.3 || flipAt + 0.5 < now) return; // far enough away, or already overdue (do not wait on it)
                Monitor.Wait(lk, 1);
            }
        }
    }

    // Block until the ring slot is free (its queued present is done); gives up after 100 ms rather than hang
    public void WaitFree(int image)
    {
        lock (lk)
        {
            long until = Environment.TickCount64 + 100;
            while (busy[image] > 0 && Environment.TickCount64 < until) Monitor.Wait(lk, 5);
        }
    }

    // Drop everything queued (mode change, pass-through)
    public void Flush()
    {
        lock (lk)
        {
            Dropped += q.Count; q.Clear(); Array.Clear(busy); epoch++; gap = true;
            LastAt = double.NegativeInfinity;
            Monitor.PulseAll(lk);
        }
    }

    public int Pending { get { lock (lk) return q.Count; } }

    // Median present-to-screen time of the last displayed presents, NaN until there are 20
    public double Latency
    {
        get
        {
            lock (lk)
            {
                if (latN < 20) return double.NaN;
                var a = lat.AsSpan(0, latN).ToArray(); Array.Sort(a); return a[latN / 2];
            }
        }
    }

    // Per-second stats for the overlay: presents, late ones (> 1 ms after plan), dropped, call jitter, display jitter (driver report)
    public (int presented, int overdue, int dropped, (double p50, double p99, double max) jit, (double p50, double p99, double max)? disp) TakeStats()
    {
        lock (lk)
        {
            var r = (Presented, Overdue, Dropped, Calls.Jitter(), Display.Count > 2 ? Display.Jitter() : ((double, double, double)?)null);
            Presented = Overdue = Dropped = 0; Calls.Clear(); Display.Clear();
            return r;
        }
    }

    void Loop()
    {
        Program.BoostThread();
        while (running)
        {
            Item it;
            lock (lk)
            {
                while (q.Count == 0 && running) Monitor.Wait(lk, 50);
                if (!running) return;
                it = q.Peek();
            }
            Pacer.WaitUntil(it.At - PrepareMs);
            lock (lk) { if (q.Count == 0 || it.Epoch != epoch || !q.Peek().Equals(it)) continue; } // flushed while waiting
            bool drop = Pacer.Now > it.At + it.MaxLate;
            double waited = 0;
            if (!drop) { if (waitFrame != null) waited = waitFrame(); CurSeq = ++seq; prepare(it.Image); Pacer.WaitUntil(it.At); flip(); }
            double done = Pacer.Now;
            uint count = !drop && presentCount != null ? presentCount() : 0;
            var sh = !drop && shown != null ? shown() : null;
            if (LatLog.On && !drop)
            {
                LatLog.Presented(seq, it.Image < Renderer.Ring ? 'R' : 'G', it.Src, it.T, it.GenStart, it.GenReady, it.At, waited, done, count);
                if (sh is { } r0) LatLog.Displayed(r0.count, r0.ms); else LatLog.ReportIssue('n');
            }
            lock (lk)
            {
                if (q.Count > 0 && q.Peek().Equals(it)) q.Dequeue();
                if (busy[it.Image] > 0) busy[it.Image]--;
                if (drop) { Dropped++; Calls.Break(); Display.Break(); }
                else
                {
                    Presented++;
                    if (done > it.At + 1.0) Overdue++;
                    if (it.AfterGap) { Calls.Break(); Display.Break(); }
                    Calls.Add(it.At, done);
                    if (count != 0)
                    {
                        planByCount[count] = it.At; callByCount[count] = done;
                        if (planByCount.Count > 64) foreach (var k in planByCount.Keys.Where(k => k + 32 < count).ToArray()) { planByCount.Remove(k); callByCount.Remove(k); }
                    }
                    // the driver reports when present #c reached the screen: compare consecutive ones with their planned spacing
                    if (sh is { } s && s.count != lastShownCount && planByCount.TryGetValue(s.count, out double plan))
                    {
                        if (s.count != lastShownCount + 1) Display.Break();
                        if (LatLog.On) { if (s.count < lastShownCount) LatLog.ReportIssue('b'); else if (s.count > lastShownCount + 4) LatLog.ReportIssue('j'); }
                        Display.Add(plan, s.ms);
                        if (callByCount.TryGetValue(s.count, out double call) && s.ms >= call - 1 && s.ms - call < 100) { lat[latI] = s.ms - call; latI = (latI + 1) % lat.Length; latN = Math.Min(latN + 1, lat.Length); }
                        else if (LatLog.On && callByCount.ContainsKey(s.count)) LatLog.ReportIssue('r');
                        lastShownCount = s.count; lastShownMs = s.ms;
                    }
                }
                Monitor.PulseAll(lk);
            }
        }
    }

    public void Dispose() { running = false; lock (lk) Monitor.PulseAll(lk); thread.Join(500); }
}
