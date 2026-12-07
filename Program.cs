using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using Vortice.MediaFoundation;

// Nitid: low-latency capture card preview (Elgato HD60 S and other UVC cards). Right click = menu, F2 = settings. Keys: F fullscreen, L 1080p window for
// Lossless Scaling, V vsync, S scaler (FSR 1 / AI 2x / bicubic / pixel-exact / bilinear), R FSR sharpening, U looks, I stats, T always on top,
// G frame generation (RIFE), O output rate 60/90/120, P frame generation test mode (score), A auto (frame generation and rate
// picked live), H steady HUD, Esc quit.
// Self-tests: --fgtest <dir> <name> [nohud] (FgTest.cs), --scaletest <dir> <names> (ScaleTest.cs), --audiotest <dir> (AudioTest.cs), --fgsched, --fgquality <dir>, --fgtestmode <dir> (FgHarness.cs), --looktest <dir> <names> [crops] (LookTest.cs).
// Args: --device <name part>, --monitor <n>, --ls (start in 1080p window), --stats.
static class Program
{
    [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint ms);
    [DllImport("avrt.dll", CharSet = CharSet.Unicode)] static extern IntPtr AvSetMmThreadCharacteristicsW(string task, ref uint idx);

    [STAThread]
    static void Main(string[] args)
    {
        Application.SetHighDpiMode(HighDpiMode.PerMonitorV2);
        Application.EnableVisualStyles();
        Process.GetCurrentProcess().PriorityClass = ProcessPriorityClass.High;
        timeBeginPeriod(1);
        if (args.Length >= 3 && args[0] == "--fgtest") { FgTest.Run(args[1], args[2], args.Length < 4 || args[3] != "nohud"); return; }
        if (args.Length >= 1 && args[0] == "--fidtest") { Environment.ExitCode = FidTest.Run(args); return; }
        if (args.Length >= 3 && args[0] == "--scaletest") { ScaleTest.Run(args[1], args[2]); return; }
        if (args.Length >= 3 && args[0] == "--looktest") { LookTest.Run(args[1], args[2], args.Length >= 4 ? args[3] : ""); return; }
        if (args.Length >= 1 && args[0] == "--uibench") { UiBench.Run(); return; }
        if (args.Length >= 1 && args[0] == "--idletest") { Environment.ExitCode = UiBench.IdleTest(); return; }
        if (args.Length >= 2 && args[0] == "--settingspreview") { SettingsPreview.Run(args); return; }
        if (args.Length >= 1 && args[0] == "--displayinfo")
        {
            using var f = Vortice.DXGI.DXGI.CreateDXGIFactory1<Vortice.DXGI.IDXGIFactory1>();
            for (uint i = 0; f.EnumAdapters1(i, out var ad).Success; i++)
                using (ad)
                    for (uint j = 0; ad.EnumOutputs(j, out var o).Success; j++)
                        using (o) using (var o6 = o.QueryInterfaceOrNull<Vortice.DXGI.IDXGIOutput6>())
                        {
                            var d = o6?.Description1;
                            Console.WriteLine($"{ad.Description1.Description} | {o.Description.DeviceName} | colour space {d?.ColorSpace} | bits {d?.BitsPerColor} | max nits {d?.MaxLuminance}");
                        }
            foreach (var s in Screen.AllScreens) DisplayMode.List(s.DeviceName); return;
        }
        if (args.Length >= 2 && args[0] == "--audiotest") { AudioTest.Run(args[1]); return; }
        if (args.Length >= 2 && args[0] == "--latsynth") { Environment.ExitCode = LatLog.SelfTest(args[1]); return; }
        for (int i = 0; i + 1 < args.Length; i++) if (args[i] == "--gpu") Adapters.Wanted = args[i + 1];
        if (args.Length >= 1 && args[0] == "--gpucheck") { Environment.ExitCode = FgHarness.GpuCheck(args.Contains("--nobox")); return; }
        if (args.Length >= 1 && args[0].StartsWith("--fg")) { Environment.ExitCode = FgHarness.Run(args); return; }
        if (SingleInstance.Claim()) Application.Run(new PreviewForm(args)); // self-tests above run alongside; a second preview only brings the first to the front
    }

    public static void BoostThread()
    {
        Thread.CurrentThread.Priority = ThreadPriority.Highest;
        uint idx = 0;
        AvSetMmThreadCharacteristicsW("Games", ref idx);
    }
}

sealed class PreviewForm : Form
{
    static readonly Guid LowLatencyKey = new("9C27891A-ED7A-40e1-88E8-B22727A024EE");
    static readonly Guid Yuy2 = new("32595559-0000-0010-8000-00AA00389B71");
    const string Title = "Nitid";
    readonly Settings cfg = Settings.Load();
    readonly Renderer renderer;
    readonly Thread thread;
    readonly AppMenu menu;
    readonly System.Windows.Forms.Timer idle = new() { Interval = 1500 };
    readonly Cursor blank;
    SettingsForm? settings;
    volatile bool running = true, restart;
    volatile string status = "Starting Nitid\nOpening the capture card.";
    volatile string statusDetail = ""; // technical part of the status, shown with the stats (I)
    volatile bool statusHelp; // a problem the user can act on: the card also says where the settings and the menu are
    string tip = Settings.FirstRun ? "Welcome to Nitid\nRight-click for the menu  ·  F2 settings  ·  F fullscreen  ·  Esc quit" : "";
    volatile string statsText = "";
    volatile string capNote = ""; // the format Auto (or the menu) chose and the capture options, for --stats
    volatile string[] devices = [];
    volatile Fmt[] formats = [];
    FrameGen? fg; // created on the capture thread the first time frame generation is on
    FgLive? live;
    static readonly string TestLog = Path.Combine(AppData.Dir, "fg-test.log");
    bool fgFailed;
    string fgNote = "";

    public PreviewForm(string[] args)
    {
        for (int i = 0; i < args.Length; i++)
        {
            if (args[i] == "--device" && i + 1 < args.Length) cfg.Device = args[++i];
            else if (args[i] == "--monitor" && i + 1 < args.Length) cfg.Monitor = int.TryParse(args[++i], out int n) ? @"\\.\DISPLAY" + n : args[i];
            else if (args[i] == "--gpu" && i + 1 < args.Length) i++; // read in Main (Adapters.Wanted)
            else if (args[i] == "--stats") cfg.Stats = true;
            else if (args[i] == "--ls") cfg.Fullscreen = false;
        }
        Text = Title;
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        FormBorderStyle = FormBorderStyle.None;
        BackColor = Color.Black;
        KeyPreview = true;
        SetStyle(ControlStyles.Opaque | ControlStyles.AllPaintingInWmPaint, true);
        using (var bmp = new Bitmap(32, 32)) blank = new Cursor(bmp.GetHicon());
        menu = new AppMenu(cfg, () => DeviceDpi / 96f, RunKey, Apply, Close);
        ContextMenuStrip = menu.Strip;
        idle.Tick += (_, _) => { idle.Stop(); if (!menu.Strip.Visible) Cursor = blank; };
        MouseMove += (_, _) => { Cursor = Cursors.Default; idle.Stop(); idle.Start(); };
        DoubleClick += (_, _) => { if (MaskEditor.Editing) return; cfg.Fullscreen = !cfg.Fullscreen; Apply(false, true); };

        saveSoon.Tick += (_, _) => { saveSoon.Stop(); cfg.Save(); };
        ApplyMode();
        Renderer.Waitable = cfg.WaitableSwapChain; LatLog.Marker = cfg.LatencyMarker; LatLog.Enable(cfg.LatencyLog);
        renderer = new Renderer(Handle, ClientSize.Width, ClientSize.Height) { Vsync = cfg.Vsync, Scaler = cfg.Scaler, Sharpness = cfg.FsrSharpness, CnnSharpen = cfg.CnnSharpen, ChromaCubic = cfg.ChromaCubic, Denoise = cfg.Denoise }; Looks.Push(renderer, cfg);
        DisplayClock.Start(renderer.Output);
        AudioNames.Start(() => Volatile.Read(ref firstFrameTick) != 0 && Environment.TickCount64 - Volatile.Read(ref firstFrameTick) > 6000); // device names for F2, read once in the background
        new Thread(IdlePresenter) { IsBackground = true, Name = "idle presenter" }.Start();
        RestartAudio();
        thread = new Thread(CaptureLoop) { IsBackground = true, Name = "capture" };
        thread.Start();
        idle.Start();
    }

    // Auto = the secondary monitor (the user games on the primary one), else the primary
    Screen TargetScreen => Screen.AllScreens.FirstOrDefault(s => s.DeviceName == cfg.Monitor)
        ?? Screen.AllScreens.FirstOrDefault(s => !s.Primary) ?? Screen.PrimaryScreen!;

    void ApplyMode()
    {
        var scr = TargetScreen.Bounds;
        StartPosition = FormStartPosition.Manual;
        TopMost = cfg.TopMost;
        // LS mode: exact 1920x1080 client, borderless window (not exclusive fullscreen) so Lossless Scaling can capture it
        Bounds = cfg.Fullscreen ? scr : new Rectangle(scr.X + (scr.Width - 1920) / 2, scr.Y + (scr.Height - 1080) / 2, 1920, 1080);
        UpdateHud();
    }

    // Single entry point for every setting change: push cfg to the renderer/window, save, optionally reopen the device
    void Apply(bool restartDevice, bool relayout)
    {
        renderer.Vsync = cfg.Vsync;
        LatLog.Marker = cfg.LatencyMarker; LatLog.Enable(cfg.LatencyLog);
        renderer.Scaler = cfg.Scaler;
        renderer.Sharpness = cfg.FsrSharpness; if (!MaskEditor.Editing) renderer.Masks = MaskEditor.Active(cfg);
        renderer.CnnSharpen = cfg.CnnSharpen; renderer.ChromaCubic = cfg.ChromaCubic; renderer.Denoise = cfg.Denoise; Looks.Push(renderer, cfg);
        int matchFps = cfg.MatchRefresh && cfg.Fullscreen ? (!cfg.FrameGen ? 60 : cfg.Auto ? 120 : Settings.ValidRate(cfg.OutputRate)) : 0;
        if (matchFps != lastMatchFps || cfg.Monitor != lastMatchMonitor) { lastMatchFps = matchFps; lastMatchMonitor = cfg.Monitor; DisplayMode.Match(TargetScreen.DeviceName, matchFps); }
        renderer.Exclusive = cfg.Exclusive && cfg.Fullscreen && Form.ActiveForm == this;
        RestartAudio();
        if (relayout) ApplyMode(); else { TopMost = cfg.TopMost; UpdateHud(); }
        if (restartDevice) restart = true;
        SaveSoon();
    }
    int lastMatchFps = -1; string lastMatchMonitor = "?"; // DisplayMode.Match only when what it matches changed (it also looks the monitor up)

    public static readonly string[] ScalerNames = ["bicubic", "pixel-exact", "bilinear", "FSR 1", "AI 2x"];
    static readonly int[] ScalerOrder = [3, 4, 0, 1, 2]; // S cycles FSR 1 -> AI 2x -> bicubic -> pixel-exact -> bilinear
    void CycleScaler() { cfg.Scaler = ScalerOrder[(Array.IndexOf(ScalerOrder, cfg.Scaler) + 1) % ScalerOrder.Length]; Apply(false, false); }
    void CycleSharpness() { cfg.FsrSharpness = Settings.SharpnessSteps[(Settings.SharpnessIndex(cfg.FsrSharpness) + 1) % Settings.SharpnessSteps.Length]; Apply(false, false); }
    void CycleRate() { cfg.OutputRate = cfg.OutputRate == 60 ? 90 : cfg.OutputRate == 90 ? 120 : 60; cfg.Auto = false; Apply(false, false); } // manual FG choices turn Auto off
    void ToggleFg() { cfg.FrameGen = !cfg.FrameGen; cfg.Auto = false; Apply(false, false); }
    void ToggleTest() { cfg.FgTest = !cfg.FgTest; cfg.Auto = false; Apply(false, false); } void ToggleAuto() { cfg.SetAuto(!cfg.Auto); Apply(false, false); }
    void CyclePace() { cfg.PaceMode = (Math.Clamp(cfg.PaceMode, 0, 2) + 1) % 3; Apply(false, false); }
    readonly PaceAuto pace = new();

    // Reopen the audio bridge only when its settings changed; starts off the UI thread, failure only shows in the stats
    AudioBridge? audio;
    long firstFrameTick; // TickCount64 of the first video frame of this run, 0 until one arrived
    string audioKey = "", audioNote = "audio off";
    readonly object audioLock = new();
    void RestartAudio()
    {
        string key = cfg.Audio ? cfg.AudioIn + "|" + cfg.AudioOut : "";
        if (key == audioKey) return;
        audioKey = key;
        Task.Run(() =>
        {
            // The card's driver serves video and audio from the same device: open the audio stream only once the video has
            // been arriving steadily for 6 s (at most 30 s), never in parallel with the video stream opening
            if (key != "")
                for (int i = 0; i < 150 && (Volatile.Read(ref firstFrameTick) == 0 || Environment.TickCount64 - Volatile.Read(ref firstFrameTick) < 6000); i++) Thread.Sleep(200);
            lock (audioLock)
            {
                audio?.Dispose(); audio = null; audioNote = "audio off";
                if (key == "") return;
                try { audio = new AudioBridge(cfg.AudioIn, cfg.AudioOut, Math.Max(0, AudioTarget())); audioNote = audio.Label; }
                catch (Exception ex) { audioNote = "audio: " + ex.Message; }
            }
        });
    }

    // The settings window is built hidden a moment after start, so F2 only shows it (closing hides it again)
    SettingsForm Settings_()
    {
        if (settings is not { IsDisposed: false })
            settings = new SettingsForm(cfg, () => devices, () => formats, Apply) { Owner = this, HideOnClose = true };
        return settings;
    }
    void OpenSettings() => Settings_().Reveal();
    void PrepareSettings() { if (running && !IsDisposed) Settings_().Prepare(); }

    // A setting changed: save it a moment later, once (a held key or a dragged slider changed it many times)
    readonly System.Windows.Forms.Timer saveSoon = new() { Interval = 400 };
    void SaveSoon() { saveSoon.Stop(); saveSoon.Start(); }

    // What the picture shows on top: the mask editor's hint, else a problem/status card in the middle (with how to fix it,
    // and its technical detail when stats are on), else the first-run tip, else the stats. Rasterised only when it changes.
    string shownOverlay = "";
    void UpdateHud()
    {
        if (!IsHandleCreated || !Visible) return;
        string text; bool center = false;
        if (MaskEditor.Hint is { } mask) text = mask;
        else if (status != "")
        {
            center = true;
            string detail = statusDetail;
            text = status + (detail == "" ? "" : cfg.Stats ? "\n\n" + detail : "\nPress I for details.") + (statusHelp ? "\nF2 settings  ·  right-click for the menu" : "");
        }
        else text = tip != "" ? tip : cfg.Stats ? statsText : "";
        string key = (center ? "c" : "t") + DeviceDpi + text;
        if (key != shownOverlay) { shownOverlay = key; renderer.SetOverlay(text, DeviceDpi / 96f, center); } // drawn in the picture: a window on top would stop FreeSync
        Text = status == "" && cfg.Stats && statsText != "" ? $"{Title} - {statsText.Split((char)10)[0]}" : Title; // also readable from the taskbar
    }

    // s = "Short title\nWhat to do"; detail = the technical part (stats only)
    void SetStatus(string s, string detail = "", bool help = true)
    {
        status = s; statusDetail = detail; statusHelp = help && s != "";
        if (IsHandleCreated && running) BeginInvoke(UpdateHud);
    }

    protected override void OnShown(EventArgs e)
    {
        base.OnShown(e);
        TopMost = true; TopMost = cfg.TopMost; Activate(); // a freshly started process may not get foreground rights
        UpdateHud();
        var warm = new System.Windows.Forms.Timer { Interval = 2500 }; // build the F2 window while nothing happens
        warm.Tick += (_, _) => { warm.Stop(); warm.Dispose(); PrepareSettings(); };
        warm.Start();
        if (tip == "") return;
        var t = new System.Windows.Forms.Timer { Interval = 12000 }; // the welcome tip stays a while, then goes for good
        t.Tick += (_, _) => { t.Stop(); t.Dispose(); tip = ""; UpdateHud(); };
        t.Start();
    }
    // Exclusive fullscreen is dropped whenever the window loses focus (menus, settings, Alt+Tab) and restored on return
    protected override void OnDeactivate(EventArgs e) { base.OnDeactivate(e); if (renderer != null) renderer.Exclusive = false; }
    protected override void OnActivated(EventArgs e) { base.OnActivated(e); if (renderer != null) renderer.Exclusive = cfg.Exclusive && cfg.Fullscreen; } // also fires before the renderer exists (Always on top activates the window early)
    protected override void OnResize(EventArgs e)
    {
        base.OnResize(e);
        if (renderer != null) renderer.SetTarget(ClientSize.Width, ClientSize.Height);
    }

    protected override void OnPaintBackground(PaintEventArgs e) { }

    protected override bool ProcessCmdKey(ref Message msg, Keys key) => RunKey(key) || base.ProcessCmdKey(ref msg, key);

    // Every keyboard shortcut; the right-click menu runs its items through here too (AppMenu)
    bool RunKey(Keys key)
    {
        switch (key)
        {
            case Keys.Escape: if (MaskEditor.Editing) MaskEditor.Toggle(this, cfg, renderer, UpdateHud); else Close(); return true;
            case Keys.M: MaskEditor.Toggle(this, cfg, renderer, UpdateHud); return true; // draw frame generation masks
            case Keys.F2: OpenSettings(); return true;
            case Keys.F9: ClipGrab.Save(); return true;
            case Keys.F10: if (live != null) live.Dump = 1; return true; // dump real + generated frames (FgLive)
            case Keys.F: case Keys.F11: case Keys.Alt | Keys.Enter: cfg.Fullscreen = true; Apply(false, true); return true;
            case Keys.L: cfg.Fullscreen = false; Apply(false, true); return true;
            case Keys.V: cfg.Vsync = !cfg.Vsync; Apply(false, false); return true;
            case Keys.S: CycleScaler(); return true;
            case Keys.R: CycleSharpness(); return true;
            case Keys.U: Looks.Cycle(cfg); Apply(false, false); return true;
            case Keys.D: cfg.SkipDupes = !cfg.SkipDupes; Apply(false, false); return true;
            case Keys.G: ToggleFg(); return true;
            case Keys.A: ToggleAuto(); return true;
            case Keys.O: CycleRate(); return true;
            case Keys.P: ToggleTest(); return true;
            case Keys.H: cfg.SteadyHud = !cfg.SteadyHud; Apply(false, false); return true;
            case Keys.K: CyclePace(); return true;
            case Keys.E: cfg.Exclusive = !cfg.Exclusive; Apply(false, false); return true; case Keys.I: cfg.Stats = !cfg.Stats; Apply(false, false); return true;
            case Keys.T: cfg.TopMost = !cfg.TopMost; Apply(false, false); return true;
            case Keys.X: cfg.FgLowLag = !cfg.FgLowLag; Apply(false, false); return true;
        }
        return false;
    }
    protected override void OnFormClosing(FormClosingEventArgs e)
    {
        running = false;
        if (saveSoon.Enabled) { saveSoon.Stop(); cfg.Save(); }
        lock (audioLock) audio?.Dispose();
        Thread.Sleep(500); // let the card's audio stream settle before the video stream is torn down
        thread.Join(1500);
        live?.Dispose();
        base.OnFormClosing(e);
        Environment.Exit(0);
    }
    // Video delay: capture arrival -> Present returned, averaged over the frames that show new content (~0.7 s). The audio
    // bridge follows it so the sound waits for the picture. Written by the capture thread only.
    volatile float videoDelay = -1;
    // What the audio should wait: the video delay plus the user's offset when sync is on, nothing when off (-1 = not measured yet)
    double AudioTarget() => !cfg.AudioSync ? 0 : videoDelay < 0 ? -1 : Math.Max(0, videoDelay + cfg.AudioOffsetMs);
    void Presented(double delayMs)
    {
        float ms = (float)delayMs;
        videoDelay = videoDelay < 0 ? ms : videoDelay + (ms - videoDelay) * 0.05f;
    }
    // No new picture for 100 ms (no signal, a stalled card, a paused game): show the last one again at about 30 Hz so the
    // overlay, status card and setting changes still appear. Never runs while frames arrive (it needs the idle time first),
    // and not with "Skip repeated frames" (there a still picture is deliberately not presented again).
    void IdlePresenter()
    {
        while (running)
        {
            Thread.Sleep(33);
            if (cfg.SkipDupes || !Visible) continue;
            if (!Monitor.TryEnter(renderer.Gate)) continue;
            try { renderer.Repaint(100); } catch { } finally { Monitor.Exit(renderer.Gate); }
        }
    }

    // Capture thread: ReadSample -> upload -> draw -> present, no queue, always the newest frame
    void CaptureLoop()
    {
        Program.BoostThread();
        MediaFactory.MFStartup();
        while (running)
        {
            try { lock (renderer.Gate) renderer.Black(); RunDevice(); }
            catch (Exception ex)
            {
                var p = CaptureProblem.From(ex);
                SetStatus(p.Message, formats.Length == 0 ? p.Detail : $"{p.Detail}\nDevice formats: {string.Join(" | ", formats.Select(f => f.Label))}");
            }
            if (!restart) Thread.Sleep(1000);
        }
    }

    static string FourCc(Guid g)
    {
        var b = g.ToByteArray()[..4];
        return b.All(c => c >= 32 && c < 127) ? Encoding.ASCII.GetString(b) : "RGB";
    }

    unsafe void RunDevice()
    {
        restart = false;
        using var enumAttrs = MediaFactory.MFCreateAttributes(1);
        enumAttrs.Set(CaptureDeviceAttributeKeys.SourceType, CaptureDeviceAttributeKeys.SourceTypeVidcap);
        var found = MediaFactory.MFEnumDeviceSources(enumAttrs).ToArray();
        IMFMediaSource source;
        try
        {
            var names = found.Select(d => d.GetString(CaptureDeviceAttributeKeys.FriendlyName) ?? "").ToArray();
            devices = names;
            int idx = Array.FindIndex(names, n => n.Contains(cfg.Device, StringComparison.OrdinalIgnoreCase));
            if (idx < 0 && CaptureCards.Guess(names) is var g and >= 0)
            {
                // the saved name matches nothing (a new PC, or another card than the HD60 S): take the one that looks like a capture card, and keep it
                idx = g; cfg.Device = names[g]; cfg.Save();
            }
            if (idx < 0)
                throw names.Length == 0
                    ? new CaptureProblem("No capture card found\nPlug it into a USB 3 port. If it is plugged in, install the Elgato driver (Device Manager shows it under Cameras or Sound, video and game controllers). Nitid keeps looking.", "No video capture devices.")
                    : new CaptureProblem("Choose your capture card\nPress F2 and pick it under Capture device.", $"Saved device: '{cfg.Device}'. Available: {string.Join(", ", names)}");
            source = found[idx].ActivateObject<IMFMediaSource>(); CaptureWatchdog.Opened(source); // reopens the device if no sample comes for 3 s
        }
        finally { foreach (var d in found) d.Dispose(); }

        using (source)
        {
            using var readerAttrs = MediaFactory.MFCreateAttributes(5);
            readerAttrs.Set(SourceReaderAttributeKeys.EnableVideoProcessing, cfg.CapProcessing == 1 ? 0u : 1u); // default: limited processing, as always
            if (cfg.CapProcessing == 2) readerAttrs.Set(SourceReaderAttributeKeys.EnableAdvancedVideoProcessing, 1u);
            if (cfg.CapNoCameraPlugins) readerAttrs.Set(SourceReaderAttributeKeys.DisableCameraPlugins, 1u);
            readerAttrs.Set(LowLatencyKey, 1u);
            using var reader = MediaFactory.MFCreateSourceReaderFromMediaSource(source, readerAttrs);
            const SourceReaderIndex Video = SourceReaderIndex.FirstVideoStream;

            // native types: Auto = 1920x1080 @ ~60, NV12 > YUY2 > anything else; or the one picked in settings
            var all = new List<(Fmt f, IMFMediaType t, int score, bool common)>();
            for (int i = 0; ; i++)
            {
                IMFMediaType t;
                try { t = reader.GetNativeMediaType(Video, i); } catch { break; }
                ulong fs = t.GetUInt64(MediaTypeAttributeKeys.FrameSize), fr = t.GetUInt64(MediaTypeAttributeKeys.FrameRate);
                int w = (int)(fs >> 32), h = (int)(fs & 0xFFFFFFFF);
                double fps = (double)(fr >> 32) / Math.Max(1u, (uint)(fr & 0xFFFFFFFF));
                var sub = t.GetGUID(MediaTypeAttributeKeys.Subtype);
                string label = $"{w}x{h}  {fps:0.##} fps  {(sub == VideoFormatGuids.NV12 ? "NV12" : sub == Yuy2 ? "YUY2" : FourCc(sub))}";
                int score = (w == 1920 && h == 1080 ? 1000 : 0) + (fps > 59 ? 500 : (int)fps) + (sub == VideoFormatGuids.NV12 ? 30 : sub == Yuy2 ? 20 : 0);
                // the HD60 S lists ~200 types (every fps from 1 to 60); the menu only shows the usual rates
                bool common = new[] { 23.976, 24, 25, 29.97, 30, 50, 59.94, 60 }.Any(r => Math.Abs(fps - r) < 0.1);
                all.Add((new Fmt(label, label), t, score, common));
            }
            if (all.Count == 0) throw new CaptureProblem("The capture card reports no video formats\nUnplug it and plug it back in.", "GetNativeMediaType returned nothing.");
            formats = all.Where(a => a.common).Select(a => a.f).DistinctBy(f => f.Key).ToArray();
            var pick = all.FirstOrDefault(a => a.f.Key == cfg.VideoFormat);
            if (pick.t == null) pick = all.OrderByDescending(a => a.score).First();
            var best = pick.t;
            capNote = $"capture {pick.f.Label} ({(pick.f.Key == cfg.VideoFormat ? "picked in settings" : "Auto")}, {all.Count} formats offered)   video processing {new[] { "limited", "off", "advanced" }[cfg.CapProcessing]}   camera plugins {(cfg.CapNoCameraPlugins ? "off" : "default")}   swap chain {(renderer.WaitableOn ? "waitable" : "plain")}";
            try { reader.SetCurrentMediaType(Video, best); }
            catch (Exception ex) { throw new CaptureProblem("The capture card refused this video format\nPress F2 and set Video format to Auto.", $"{ex.Message.Split((char)10)[0]}\nformat: {pick.f.Label}\nall: {string.Join(" | ", all.Select(a => a.f.Label))}"); }
            ulong size = best.GetUInt64(MediaTypeAttributeKeys.FrameSize);
            var native = best.GetGUID(MediaTypeAttributeKeys.Subtype);
            bool yuy2 = native == Yuy2; // read packed YUY2 straight in the shader: no converter MFT, one copy less
            if (native != VideoFormatGuids.NV12 && !yuy2)
            {
                using var nv12 = MediaFactory.MFCreateMediaType();
                nv12.Set(MediaTypeAttributeKeys.MajorType, MediaTypeGuids.Video);
                nv12.Set(MediaTypeAttributeKeys.Subtype, VideoFormatGuids.NV12);
                nv12.Set(MediaTypeAttributeKeys.FrameSize, size);
                reader.SetCurrentMediaType(Video, nv12);
            }
            foreach (var a in all) a.t.Dispose();
            int fw = (int)(size >> 32), fh = (int)(size & 0xFFFFFFFF);
            SetStatus("Waiting for a signal\nIf this stays, turn on the console and check that its HDMI cable goes into the card's HDMI IN.");

            var sw = Stopwatch.StartNew();
            long last = Stopwatch.GetTimestamp(), worst = 0, appWorst = 0;
            double appSum = 0, ageSum = 0; int ages = 0; // app = ReadSample returned -> Present returned; age = driver timestamp -> ReadSample returned (only when the clocks agree)
            int frames = 0, shown = 0;
            var repeat = new RepeatCheck();
            // A game below the capture rate (30 fps on a 60 Hz signal) arrives as repeats with capture noise (+-2 on a third of the
            // bytes, measured on the HD60 S, real changes reach 200): present only new frames so the window follows the game
            // framerate and Lossless Scaling sees the real source rate. Sampled compare against the last shown frame.
            bool IsNew(ReadOnlySpan<byte> cur) => repeat.IsNew(cur); // every 5th byte within 6 of the last new frame (RepeatCheck)

            // Frame generation: FgScheduler (timing, see there), FgLive (GPU work), FgPresenter (present thread, exact times).
            // Arrival = when the frame was captured: the driver timestamp (steady capture clock) when it is steadier than the
            // time ReadSample returned (USB jitter, and late whenever this thread was busy making in-between frames).
            bool fgOn = false, testOn = false, autoOn = false;
            int gen = 0;
            var clock = new ArrivalClock();
            void LogDirect(double arrival) // latency log: a frame drawn straight from the capture (no model)
            {
                if (!LatLog.On) return;
                LatLog.Direct(renderer.MarkerSeq, arrival, Pacer.Now, renderer.LastPresentCount);
                if (renderer.Shown() is { } sh) LatLog.Displayed(sh.count, sh.qpcMs); else LatLog.ReportIssue('n');
            }
            void Show(IntPtr p, int pitch, double arrival)
            {
                var cur = new ReadOnlySpan<byte>((void*)p, yuy2 ? pitch * fh : pitch * fh * 3 / 2);
                bool wantFg = (cfg.Auto || cfg.FrameGen || cfg.FgTest) && fw == 1920 && fh == 1080;
                if (wantFg && fg == null && !fgFailed)
                {
                    SetStatus("Starting frame generation\nThis takes a few seconds.", help: false);
                    try { fg = new FrameGen(renderer.AdapterIndex()); fgNote = "RIFE 4.22 lite on " + Adapters.Current?.Label; live = new FgLive(renderer, fg, TestLog); }
                    catch (Exception ex) { fgFailed = true; fgNote = $"frame generation failed on {Adapters.Current?.Name} (update the graphics driver; run Nitid.exe --gpucheck): " + ex.Message.Split((char)10)[0]; }
                    SetStatus("");
                }
                if (!wantFg || live == null)
                {
                    if (fgOn) { live?.Scheduler.Reset(); fgOn = false; }
                    if (!cfg.SkipDupes || IsNew(cur)) { lock (renderer.Gate) renderer.Draw(p, pitch, fw, fh, yuy2); shown++; Presented(Pacer.Now - arrival); LogDirect(arrival); }
                    return;
                }
                var sch = live.Scheduler;
                bool auto = cfg.Auto && !cfg.FgTest;
                live.Steady = cfg.SteadyHud;
                live.ReuseFlow = !cfg.FgBestQuality; sch.Extrapolate = cfg.FgLowLag && !cfg.FgTest;
                sch.Rate = auto ? 120 : Settings.ValidRate(cfg.OutputRate); // Auto: up to 120, the fallback finds what fits
                sch.TestMode = cfg.FgTest;
                sch.Auto = auto;
                bool lockNow = pace.Lock(cfg.PaceMode, live.Presenter.Latency) && !(cfg.PaceMode == PaceAuto.Auto && DisplayMode.Active); sch.VblankAlign = cfg.PaceMode == PaceAuto.Auto && DisplayMode.Active; // DisplayMode.Active
                // locking never uses every refresh: 144 fps was measured too heavy (late frames, ~40 ms delay, felt as lag)
                sch.LockMin2 = true;
                if (lockNow != sch.DisplayLock) { sch.DisplayLock = lockNow; if (fgOn) sch.Reset(); }
                if (!fgOn || testOn != cfg.FgTest || autoOn != auto) { sch.Reset(); fgOn = true; testOn = cfg.FgTest; autoOn = auto; }
                live.SetSample(p, pitch, fw, fh, yuy2);
                bool isNew = IsNew(cur);
                if (isNew) ClipGrab.Add(cur); // F9 saves the last second of real frames
                sch.OnSample(arrival, isNew);
                if (sch.PassThrough) { if (isNew) { shown++; Presented(Pacer.Now - arrival); LogDirect(arrival); } }
                else if (isNew) Presented(sch.Delay + 0.5); // real frames reach the screen D after capture (+ draw and flip)
            }
            while (running && !restart)
            {
                using var sample = reader.ReadSample(Video, 0, out _, out var flags, out _); CaptureWatchdog.Sample();
                if ((flags & (SourceReaderFlag.EndOfStream | SourceReaderFlag.Error)) != 0) throw new CaptureProblem("Capture card disconnected\nReconnecting. If this stays, check the USB cable.", $"ReadSample flags: {flags}");
                if (sample == null) continue;
                if (Volatile.Read(ref firstFrameTick) == 0) Volatile.Write(ref firstFrameTick, Environment.TickCount64);
                long t0 = Stopwatch.GetTimestamp();
                long age = MediaFactory.MFGetSystemTime() - sample.SampleTime;
                if (age is > 0 and < 5_000_000) { ageSum += age / 10000.0; ages++; }
                double arrival = clock.Arrival(Pacer.ToMs(t0), age is > 0 and < 5_000_000 ? age / 10000.0 : double.NaN);
                if (status != "") SetStatus("");
                using var buf = sample.ConvertToContiguousBuffer();
                using var b2d = buf.QueryInterfaceOrNull<IMF2DBuffer>();
                if (b2d != null)
                {
                    b2d.Lock2D(out IntPtr p, out int pitch);
                    try { Show(p, pitch, arrival); } finally { b2d.Unlock2D(); }
                }
                else
                {
                    buf.Lock(out IntPtr p, out _, out int len);
                    try { Show(p, yuy2 ? len / fh : len * 2 / (3 * fh), arrival); } finally { buf.Unlock(); }
                }
                long now = Stopwatch.GetTimestamp();
                worst = Math.Max(worst, now - last); last = now; frames++;
                appWorst = Math.Max(appWorst, now - t0); appSum += now - t0;
                if (sw.ElapsedMilliseconds >= 1000)
                {
                    string fgLine = "";
                    if (fgOn && live != null)
                    {
                        var sch = live.Scheduler;
                        var (g, lt, holds, cuts, skipped) = sch.TakeStats();
                        var ps = live.Presenter.TakeStats();
                        gen = ps.presented;
                        string disp = ps.disp is { } d ? $"display p50 {d.p50:F2} p99 {d.p99:F2}" : "display n/a";
                        fgLine = sch.PassThrough ? $"\nframe gen {fgNote}: content changes every frame, shown directly"
                            : $"\nframe gen {fgNote}: output {sch.OutFps:F0} fps{(sch.DisplayLock && DisplayClock.Ok ? $" on {1000 / DisplayClock.Refresh:F0} Hz refreshes" : "")}{(sch.ActiveRate != sch.Rate ? $" (fallback from {sch.Rate}: {sch.FallbackNote})" : "")}   delay {sch.Delay:F1} ms (lag {sch.Lag:F1})"
                            + $"\n  generated {g}/s   late {lt}   held {holds}   early real {Interlocked.Exchange(ref sch.EarlyReal, 0)}   cuts {cuts}   skipped {skipped}   steady HUD {(cfg.SteadyHud ? "on" : "off")}"
                            + $"\n  {pace.Note(cfg.PaceMode)}"
                            + $"\n  pacing jitter p50 {ps.jit.p50:F2} p99 {ps.jit.p99:F2} ms ({disp})   over 1 ms {ps.overdue}   dropped {ps.dropped}   clock {clock.Source}";
                        if (sch.TestMode) fgLine += "\n  test mode: " + sch.ScoreText;
                        if (sch.Auto) fgLine = "\nAuto: " + sch.AutoNote + fgLine;
                        StatsLog.Write($"out {ps.presented}/s at {sch.OutFps:F0}  gen {g}  held {holds}  late {lt}  skipped {skipped}  cuts {cuts}  real gaps 17:{sch.Int17} 33:{sch.Int33} 50:{sch.Int50} 67+:{sch.IntLong}  delay {sch.Delay:F1} (lag {sch.Lag:F1} shift {sch.AlignShift:F1} realign {sch.Realigns})  {pace.Note(cfg.PaceMode)}{sch.TakeHoldNote()}{(LatLog.On ? "  " + LatLog.IssueNote : "")}");
                        sch.Int17 = sch.Int33 = sch.Int50 = sch.IntLong = 0;
                    }
                    else if (cfg.Auto && !(fw == 1920 && fh == 1080)) fgLine = "\nAuto: direct, not 1080p";
                    else if (cfg.FrameGen || cfg.FgTest) fgLine = $"\nframe gen: {(fgFailed ? fgNote : fw == 1920 && fh == 1080 ? "starting" : "needs 1920x1080")}";
                    if (LatLog.On)
                    {
                        LatLog.Mode = fgOn && live != null && !live.Scheduler.PassThrough ? $"fg{live.Scheduler.OutFps:F0}-{(live.Scheduler.DisplayLock ? "lock" : "free")}-{(pace.Composed ? "composed" : "direct")}" : $"direct-{(pace.Composed ? "composed" : "direct")}";
                        if (renderer.WaitableOn) LatLog.Mode += "-waitable";
                        LatLog.Tick();
                    }
                    audio?.SetVideoDelay(AudioTarget());
                    string audioLine = audio is { } a ? $"audio {a.PeakDb:F0} dB   delay {a.DelayMs:F0} ms ({(cfg.AudioSync ? $"video {videoDelay:F0} ms{(cfg.AudioOffsetMs != 0 ? $" {cfg.AudioOffsetMs:+0;-0} ms" : "")}" : "sync off")})   buffer {a.CushionMs:F0} ms{(a.Underruns > 0 ? $"   underruns {a.Underruns}" : "")}" : audioNote;
                    statsText = $"{fw}x{fh}   {(shown + gen) * 1000.0 / sw.ElapsedMilliseconds:F1} fps (capture {frames * 1000.0 / sw.ElapsedMilliseconds:F0})\nworst frame gap {worst * 1000.0 / Stopwatch.Frequency:F1} ms\napp {appSum * 1000.0 / Stopwatch.Frequency / Math.Max(1, frames):F1} ms (worst {appWorst * 1000.0 / Stopwatch.Frequency:F1})   driver age {(ages > 0 ? (ageSum / ages).ToString("F1") + " ms" : "n/a")}\n{capNote}\nvsync {(renderer.Vsync ? "on" : "off")}   scaling {ScalerNames[cfg.Scaler]}{(cfg.Scaler == 3 || cfg.Scaler == 4 && cfg.CnnSharpen ? $" ({Settings.SharpnessNames[Settings.SharpnessIndex(cfg.FsrSharpness)]} sharpening)" : "")}   looks {Looks.Label(cfg)}\n{audioLine}{fgLine}";
                    if (cfg.Stats) BeginInvoke(UpdateHud);
                    frames = 0; shown = 0; gen = 0; worst = 0; appWorst = 0; appSum = 0; ageSum = 0; ages = 0; sw.Restart();
                }
            }
        }
    }
}
