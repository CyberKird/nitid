// The real IFgHost: Renderer + FrameGen behind the scheduler, plus its present thread. Used by the app and by the offline
// harness (which feeds frames from files), so both run the same code. Every D3D11 call holds Renderer.Gate: the present
// thread shares the immediate context. The model run itself (DirectML, its own device) runs outside the lock.
sealed class FgLive : IFgHost, IDisposable
{
    readonly Renderer r;
    readonly FrameGen fg;
    public readonly FgPresenter Presenter;
    public readonly FgScheduler Scheduler;
    readonly string? logPath;
    IntPtr data; int pitch, fw, fh; bool yuy2;
    public bool Steady;
    // where present time goes: waiting for the capture thread's GPU work (lock) and the Present call itself
    readonly object times = new();
    readonly List<double> lockWait = new(), presentCall = new();
    public (double waitP50, double waitP99, double callP50, double callP99) TakePresentTimes()
    {
        lock (times)
        {
            static double P(List<double> l, double q) { if (l.Count == 0) return 0; var a = l.ToArray(); Array.Sort(a); return a[Math.Min(a.Length - 1, (int)(a.Length * q))]; }
            var r = (P(lockWait, .5), P(lockWait, .99), P(presentCall, .5), P(presentCall, .99));
            lockWait.Clear(); presentCall.Clear();
            return r;
        }
    }

    public FgLive(Renderer r, FrameGen fg, string? logPath)
    {
        this.r = r; this.fg = fg; this.logPath = logPath;
        Presenter = new FgPresenter(Renderer.Ring * 2,
            img => { lock (r.Gate) r.DrawImage(img); },
            () =>
            {
                double t0 = Pacer.Now;
                lock (r.Gate)
                {
                    double t1 = Pacer.Now;
                    r.Flip();
                    double t2 = Pacer.Now;
                    lock (times) { lockWait.Add(t1 - t0); presentCall.Add(t2 - t1); }
                }
            }, r.Shown, () => r.LastPresentCount);
        Scheduler = new FgScheduler(this, Presenter);
    }

    // The sample the next OnSample call is about (valid only during that call)
    public void SetSample(IntPtr data, int pitch, int fw, int fh, bool yuy2) { this.data = data; this.pitch = pitch; this.fw = fw; this.fh = fh; this.yuy2 = yuy2; }

    // The context is held only for short steps, and never just before a queued flip (Presenter.Clear), so presents stay on time.
    // Upload and model only queue GPU work; IsCut reads the cut sum (a short GPU wait for this frame's half pass).
    public void Upload()
    {
        Presenter.Clear(1.0);
        lock (r.Gate) r.NewFrame(data, pitch, fw, fh, yuy2, fg.Next());
    }
    public bool IsCut() { Presenter.Clear(1.0); lock (r.Gate) return fg.IsCut(); }
    public int CurReal => r.CurReal;

    public bool ReuseFlow = true;
    long ranPair = -1;

    public void Generate(float t, int slot)
    {
        // returns when the frame is really done on the GPU (the scheduler times lateness from here). Interpolate only queues
        // GPU work (~0.1 ms under the lock), so it needs no Presenter.Clear.
        // Reuse: one model run per real pair (at 1/2), the other moments retimed in the warp shader. At 120 fps that is one run
        // instead of three per 33 ms; measured live, three runs left ~5 of 120 slots a second unfilled (judder).
        // t > 1 (low lag, predicted past the newest real frame) always reuses the 1/2 run: the model only knows 0..1
        bool reuse = ReuseFlow || t > 1, fresh = !reuse || ranPair != fg.Pair;
        if (fresh) { fg.Run(reuse ? 0.5f : t); ranPair = reuse ? fg.Pair : -1; } // the model's own D3D12 queue: no renderer context needed
        ulong m;
        lock (r.Gate)
        {
            if (reuse) r.Interpolate(fg.Flow, fg.Mask, Steady, slot, 0.5f, t); else r.Interpolate(fg.Flow, fg.Mask, Steady, slot, -1, t);
            m = r.Mark();
        }
        r.WaitMark(m);
        if (Dump > 0) DumpFrames(t, slot, fresh);
    }

    // F10 diagnostics: the next in-between frames of a few pairs plus their two real frames, as raw RGBA 1920x1080 files in
    // %APPDATA%\ElgatoPreview\clips (gen_<n>_<t>.rgba, real_<n>_a/b.rgba). Slow readbacks: a short hitch while it runs.
    public volatile int Dump;
    int dumpN; byte[]? dumpBuf;
    void DumpFrames(float t, int slot, bool fresh)
    {
        try
        {
            string dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "clips");
            Directory.CreateDirectory(dir);
            dumpBuf ??= new byte[1920 * 1080 * 4];
            lock (r.Gate)
            {
                if (fresh)
                {
                    dumpN++;
                    r.ReadRgb(0, dumpBuf); File.WriteAllBytes(Path.Combine(dir, $"real_{dumpN}_a.rgba"), dumpBuf);
                    r.ReadRgb(1, dumpBuf); File.WriteAllBytes(Path.Combine(dir, $"real_{dumpN}_b.rgba"), dumpBuf);
                }
                r.ReadRgb(2 + slot, dumpBuf); File.WriteAllBytes(Path.Combine(dir, $"gen_{dumpN}_{t:F3}.rgba"), dumpBuf);
            }
            if (fresh && dumpN >= 3) Dump = 0; // three pairs are enough
        }
        catch { Dump = 0; }
    }

    public void Direct() { Presenter.Flush(); lock (r.Gate) r.Draw(data, pitch, fw, fh, yuy2); }
    public void Truth() { lock (r.Gate) r.Truth(data, pitch, fw, fh, yuy2); }
    public void Score(int slot, int real) { lock (r.Gate) r.Score(slot, real); }
    public (double gen, double rep)? ReadScore(bool wait) { lock (r.Gate) return r.ReadScore(wait); }

    public void Log(string line)
    {
        if (logPath == null) return;
        try { Directory.CreateDirectory(Path.GetDirectoryName(logPath)!); File.AppendAllText(logPath, line + Environment.NewLine); } catch { }
    }

    public void Dispose() => Presenter.Dispose();
}
