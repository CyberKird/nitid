// Settings window (F2): every change applies immediately and is saved by apply(...). Three columns of titled cards; every
// setting has a short title, its preview key and a plain explanation. Keys pressed in the preview while this window is
// open show up within a second (Sync, which repaints only when a setting really changed). Layout is computed for the
// monitor's DPI (SettingsPage). Opens with a short fade and slide (Anim, UI thread only).
sealed class SettingsForm : Form
{
    readonly Settings cfg;
    readonly Func<string[]> devices;
    readonly Func<Fmt[]> formats;
    readonly Action<bool, bool> apply; // (restart capture, relayout window)
    readonly DarkCombo cbDevice = new(), cbFormat = new(), cbMonitor = new(), cbMode = new(), cbScale = new(), cbSharp = new(), cbAIn = new(), cbAOut = new(), cbRate = new(), cbPace = new(), cbProc = new(), cbLook = new(), cbLut = new();
    readonly Slider tbLook = new() { Min = 0, Max = 100, Step = 5, Format = v => v + " %" };
    readonly Slider tbOffset = new() { Min = -100, Max = 100, Step = 5, FromZero = true, Format = v => (v > 0 ? "+" : "") + v + " ms" };
    readonly List<Action> syncs = [];
    readonly System.Windows.Forms.Timer refresh = new() { Interval = 1000 };
    readonly SettingsPage page = new();
    readonly Panel scroller = new() { Dock = DockStyle.Fill, AutoScroll = true, BackColor = Theme.Bg };
    readonly Panel footer = new() { Dock = DockStyle.Bottom, BackColor = Theme.Bg };
    readonly FlatButton close = new() { Text = "Close" };
    readonly float forcedScale; // > 0: fixed scale (--settingspreview), else the monitor's DPI
    float scale = 1;
    Font? footFont;
    string seen = "";
    bool loading;
    public bool Preview, Painted;
    public bool HideOnClose; // F2 window: closing hides it, Reveal shows the same instance again (no rebuild)

    public SettingsForm(Settings cfg, Func<string[]> devices, Func<Fmt[]> formats, Action<bool, bool> apply, float forcedScale = 0)
    {
        this.cfg = cfg; this.devices = devices; this.formats = formats; this.apply = apply; this.forcedScale = forcedScale;
        Text = "Nitid settings";
        try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }
        BackColor = Theme.Bg; ForeColor = Theme.Text;
        FormBorderStyle = FormBorderStyle.FixedSingle; MaximizeBox = MinimizeBox = false;
        StartPosition = FormStartPosition.Manual; ShowInTaskbar = false;
        AutoScaleMode = AutoScaleMode.None; // SettingsPage scales everything itself from DeviceDpi
        KeyPreview = true;

        // listed in the order of PreviewForm's S key: FSR 1, AI 2x, bicubic, pixel-exact, bilinear
        int[] order = ScaleOrder;
        cbMode.Items.AddRange([new Opt("Fullscreen", "Borderless, fills the monitor."), new Opt("1080p window", "A 1920x1080 window for Lossless Scaling to capture.")]);
        cbScale.Items.AddRange([new Opt("AMD FSR 1", "Edge-aware upscale with light sharpening. Recommended."),
            new Opt("AI 2x", "Small learned upscaler. Exactly 1080p to 4K; other sizes use FSR 1."),
            new Opt("Bicubic", "Sharp and smooth, no extra processing."),
            new Opt("Pixel-exact", "Blocky. Only looks right at whole-number scales."),
            new Opt("Bilinear", "Soft, the cheapest.")]);
        cbSharp.Items.AddRange(Settings.SharpnessNames.Select(n => (object)new Opt(char.ToUpper(n[0]) + n[1..] + (n == "mild" ? " (default)" : ""))).ToArray());
        cbRate.Items.AddRange([new Opt("60 fps", "1 generated frame per real one, least delay."), new Opt("90 fps", "2 generated frames per real one."), new Opt("120 fps", "3 generated frames per real one, most GPU.")]);
        cbPace.Items.AddRange([new Opt("Auto", "Lines frames up with refreshes only while Windows composes the window. Recommended."),
            new Opt("On", "Always on refreshes. At 144 Hz, 60 and 90 become 72 fps, 120 becomes 144."),
            new Opt("Off", "Exactly the chosen rate. Smooth only with FreeSync.")]);
        cbProc.Items.AddRange([new Opt("Default", "Limited video processing in the capture reader, as Nitid always did."),
            new Opt("Off", "No processing in the reader. Try it for less work per frame; if the picture breaks, go back to Default."),
            new Opt("Advanced", "Lets the reader convert, resize and retime frames itself. For testing only, usually slower.")]);
        cbLook.Items.AddRange(Looks.Descriptions.Select(d => (object)Opt.Split(d)).ToArray());
        luts = Looks.LutFiles();
        if (luts.Length == 0) { cbLut.Items.Add(new Opt("No .cube files found")); cbLut.Enabled = false; }
        else cbLut.Items.AddRange(luts.Select(n => (object)new Opt(n)).ToArray());
        cbLut.SelectedIndex = Math.Max(0, Array.FindIndex(luts, n => n.Equals(cfg.LookLut, StringComparison.OrdinalIgnoreCase)));
        cbMode.SelectedIndex = cfg.Fullscreen ? 0 : 1;
        cbScale.SelectedIndex = Math.Max(0, Array.IndexOf(order, cfg.Scaler));
        cbSharp.SelectedIndex = Settings.SharpnessIndex(cfg.FsrSharpness);
        tbOffset.Value = Math.Clamp(cfg.AudioOffsetMs, -100, 100);

        var gpu = Adapters.Current;
        bool amd = gpu == null || gpu.Vendor == GpuVendor.Amd;
        page.Heading = "Settings";
        page.Sub = gpu == null ? "Nitid" : "Nitid  \u00b7  " + gpu.Label;
        page.Sections.AddRange([
            new Section("Capture", 0, [
                new Row("Capture device", cbDevice, "The card to show. Changing it restarts the capture."),
                new Row("Video format", cbFormat, "Change it only if the picture looks wrong."),
                new Row("Monitor", cbMonitor, "Where the fullscreen preview opens."),
                new Row("Window mode", cbMode, "Double-click the preview to switch.", "F / L"),
            ]),
            new Section("Picture", 1, [
                new Row("Scaling", cbScale, "", "S"),
                new Row("Sharpening", cbSharp, "Strength used by FSR 1, and by AI 2x when the switch below is on.", "R"),
                new Row("Sharpen after AI 2x", Tog(() => cfg.CnnSharpen, v => cfg.CnnSharpen = v), "Adds the sharpening above to AI 2x. Off: only the detail the network adds."),
                new Row("Sharp colour edges", Tog(() => cfg.ChromaCubic, v => cfg.ChromaCubic = v), "Rebuilds the card's half-width colour with a sharper filter (Catmull-Rom) instead of a soft blend. On by default."),
                new Row("Reduce capture noise", Tog(() => cfg.Denoise, v => cfg.Denoise = v), "Calms the card's faint flicker in still areas. Anything that moves passes untouched. On by default."),
                new Row("Look", cbLook, "", "U"),
                new Row("Look intensity", tbLook, "How strong the look is. Has no effect when the look is Off."),
                new Row("LUT file", cbLut, @"Used by the LUT look. Put .cube files in %APPDATA%\Nitid\luts."),
            ]),
            new Section("Frame generation", 2, [
                new Row("Auto", Tog(() => cfg.Auto, v => cfg.SetAuto(v)), "Recommended. Turns frame generation on or off and picks the output rate from what is on screen. Turning it on also sets FSR 1, VSync off and pacing Auto.", "A"),
                new Row("Frame generation", Tog(() => cfg.FrameGen, v => { cfg.FrameGen = v; cfg.Auto = false; }), "In-between frames (RIFE) for 30 fps games. Changing it or the output rate by hand turns Auto off.", "G"),
                new Row("Output rate", cbRate, "", "O"),
                new Row("Masks", Tog(() => cfg.FgMasksOn, v => cfg.FgMasksOn = v), "Areas that always show the real frame (minimap, subtitles). Press M on the preview to draw them, right-click one to remove it.", "M"),
                new Row("Advanced", null) { Expander = true },
                new Row("Pace to the monitor", cbPace, "", "K") { Advanced = true },
                new Row("Low lag", Tog(() => cfg.FgLowLag, v => cfg.FgLowLag = v), "Predicts ahead instead of waiting for the next real frame. About 25 ms less delay, artifacts on sudden moves.", "X") { Advanced = true },
                new Row("Best quality", Tog(() => cfg.FgBestQuality, v => cfg.FgBestQuality = v), "Runs the model for every generated frame. May wobble at edges, uses more GPU. Off: fast, one run per real pair.") { Advanced = true },
                new Row("Steady HUD", Tog(() => cfg.SteadyHud, v => cfg.SteadyHud = v), "Keeps pixels that did not change between real frames. Off scored better in tests.", "H") { Advanced = true },
                new Row("Test mode", Tog(() => cfg.FgTest, v => { cfg.FgTest = v; cfg.Auto = false; }), "For testing: shows a 60 fps source as 30 plus generated frames and scores them against the real ones. Turns Auto off.", "P") { Advanced = true },
                new Row("Capture video processing", cbProc, "Latency test. Restarts the capture. The format Auto picked shows in the stats (I).") { Advanced = true },
                new Row("Skip camera plugins", Tog(() => cfg.CapNoCameraPlugins, v => cfg.CapNoCameraPlugins = v, restart: true), "Latency test. Stops Windows from adding camera effects to the capture. Restarts the capture. Off by default.") { Advanced = true },
                new Row("Waitable swap chain", Tog(() => cfg.WaitableSwapChain, v => cfg.WaitableSwapChain = v), "Latency test. Frames wait until Windows can take them instead of queueing. Takes effect the next time Nitid starts. Compare with the latency log.") { Advanced = true },
                new Row("Latency log", Tog(() => cfg.LatencyLog, v => cfg.LatencyLog = v), "Writes every frame's timing to latency.csv in %APPDATA%\\Nitid, with a p50 / p95 / p99 summary when you switch it off or close Nitid.") { Advanced = true },
                new Row("Latency marker", Tog(() => cfg.LatencyMarker, v => cfg.LatencyMarker = v), "Draws 16 small squares in the top-left corner with the frame number, for measuring with a 240 fps camera. Turn it off for normal use.") { Advanced = true },
            ]),
            new Section("Audio", 0, [
                new Row("Play capture audio", Tog(() => cfg.Audio, v => cfg.Audio = v), "Plays the card's sound through Nitid. Off by default: turn it on if you hear nothing."),
                new Row("Keep in sync", Tog(() => cfg.AudioSync, v => cfg.AudioSync = v), "Delays the sound by the measured video delay so it matches the picture."),
                new Row("Sync offset", tbOffset, "Fine tuning on top of the measured delay. A positive value plays the sound later."),
                new Row("Input", cbAIn, "The capture card's audio device."),
                new Row("Output", cbAOut, "Where the sound plays."),
            ]),
            new Section("Display", -1, [
                new Row("VSync", Tog(() => cfg.Vsync, v => cfg.Vsync = v), "Off gives the lowest delay but may tear.", "V"),
                new Row("Exclusive fullscreen", Tog(() => cfg.Exclusive, v => cfg.Exclusive = v),
                    amd ? "Needed only for AMD Fluid Motion Frames. Off by default." : $"Only AMD Fluid Motion Frames needs it. Leave it off on {gpu!.VendorName}.", "E"),
                new Row("Skip repeated frames", Tog(() => cfg.SkipDupes, v => cfg.SkipDupes = v), "The window follows the game's real frame rate. Useful for Lossless Scaling.", "D"),
                new Row("Show stats", Tog(() => cfg.Stats, v => cfg.Stats = v), "Live numbers in the top-left corner of the preview, and the details when something goes wrong.", "I"),
                new Row("Match refresh", Tog(() => cfg.MatchRefresh, v => cfg.MatchRefresh = v), "In fullscreen, sets the monitor to a multiple of the frame rate (144 Hz becomes 120 Hz) so every frame shows equally long, with or without FreeSync. Restored when Nitid closes."),
                new Row("Always on top", Tog(() => cfg.TopMost, v => cfg.TopMost = v, layout: true), "Keeps the preview above other windows.", "T"),
            ]),
        ]);
        page.ShowAdvanced = cfg.FgBestQuality || cfg.FgLowLag || cfg.SteadyHud || cfg.FgTest || cfg.PaceMode != 0 || cfg.CapProcessing != 0 || cfg.CapNoCameraPlugins || cfg.WaitableSwapChain || cfg.LatencyLog || cfg.LatencyMarker; // a non-default advanced choice stays visible
        page.Relayout = () => Relayout(false);
        foreach (var r in page.Sections.SelectMany(s => s.Rows)) if (r.Editor != null) page.Controls.Add(r.Editor);

        cbDevice.SelectedIndexChanged += (_, _) => { if (!loading && cbDevice.SelectedItem is Opt o) { cfg.Device = o.Title; Changed(true, false); } };
        cbFormat.SelectedIndexChanged += (_, _) => { if (!loading) { cfg.VideoFormat = cbFormat.SelectedIndex <= 0 ? "" : formats()[cbFormat.SelectedIndex - 1].Key; Changed(true, false); } };
        cbMonitor.SelectedIndexChanged += (_, _) => { if (!loading) { cfg.Monitor = cbMonitor.SelectedIndex <= 0 ? "" : Screen.AllScreens[cbMonitor.SelectedIndex - 1].DeviceName; Changed(false, true); } };
        cbMode.SelectedIndexChanged += (_, _) => { if (!loading) { cfg.Fullscreen = cbMode.SelectedIndex == 0; Changed(false, true); } };
        cbScale.SelectedIndexChanged += (_, _) => { if (!loading && cbScale.SelectedIndex >= 0) { cfg.Scaler = order[cbScale.SelectedIndex]; Changed(false, false); } };
        cbSharp.SelectedIndexChanged += (_, _) => { if (!loading && cbSharp.SelectedIndex >= 0) { cfg.FsrSharpness = Settings.SharpnessSteps[cbSharp.SelectedIndex]; Changed(false, false); } };
        cbProc.SelectedIndexChanged += (_, _) => { if (!loading && cbProc.SelectedIndex >= 0) { cfg.CapProcessing = cbProc.SelectedIndex; Changed(true, false); } };
        cbPace.SelectedIndexChanged += (_, _) => { if (!loading && cbPace.SelectedIndex >= 0) { cfg.PaceMode = cbPace.SelectedIndex; Changed(false, false); } };
        cbRate.SelectedIndexChanged += (_, _) => { if (!loading && cbRate.SelectedIndex >= 0) { cfg.OutputRate = Rates[cbRate.SelectedIndex]; cfg.Auto = false; Changed(false, false); } };
        cbLook.SelectedIndexChanged += (_, _) => { if (loading || cbLook.SelectedIndex < 0) return; cfg.Look = cbLook.SelectedIndex; if (cfg.Look == Looks.Lut && luts.Length > 0 && Looks.LutPath(cfg.LookLut) == null) cfg.LookLut = luts[Math.Max(0, cbLut.SelectedIndex)]; Changed(false, false); };
        tbLook.ValueChanged += (_, _) => { if (!loading) { cfg.LookAmount = tbLook.Value / 100f; Changed(false, false); } };
        cbLut.SelectedIndexChanged += (_, _) => { if (!loading && luts.Length > 0 && cbLut.SelectedIndex >= 0) { cfg.LookLut = luts[cbLut.SelectedIndex]; Changed(false, false); } };
        tbOffset.ValueChanged += (_, _) => { if (!loading) { cfg.AudioOffsetMs = tbOffset.Value; Changed(false, false); } };
        Sync();
        FillAudio();
        cbAIn.SelectedIndexChanged += (_, _) => { if (!loading && audioFilled && cbAIn.SelectedItem is Opt o) { cfg.AudioIn = o.Title; Changed(false, false); } };
        cbAOut.SelectedIndexChanged += (_, _) => { if (!loading && audioFilled) { cfg.AudioOut = cbAOut.SelectedIndex <= 0 ? "" : ((Opt)cbAOut.SelectedItem!).Title; Changed(false, false); } };
        AudioNames.Start();
        if (!AudioNames.Ready) AudioNames.Loaded += OnAudioNames;
        Fill();

        close.Click += (_, _) => Close();
        footer.Controls.Add(close);
        footer.Paint += PaintFooter;
        page.Paint += (_, _) => Painted = true;
        scroller.Controls.Add(page);
        Controls.Add(scroller);
        Controls.Add(footer);
        Relayout(false);
        refresh.Tick += (_, _) => { Fill(); Sync(false); }; // runs only while the window is visible (Reveal / hide)
    }

    // Audio device names come from AudioNames (read in the background); until then the lists say so and are not editable
    bool audioFilled;
    void FillAudio()
    {
        loading = true;
        cbAIn.Items.Clear(); cbAOut.Items.Clear();
        if (!AudioNames.Ready)
        {
            cbAIn.Items.Add(new Opt("Reading audio devices...")); cbAOut.Items.Add(new Opt("Reading audio devices..."));
            cbAIn.SelectedIndex = cbAOut.SelectedIndex = 0; cbAIn.Enabled = cbAOut.Enabled = false; audioFilled = false;
        }
        else
        {
            var ai = AudioNames.In; var ao = AudioNames.Out;
            if (ai.Length == 0) { cbAIn.Items.Add(new Opt("No audio input found", "Connect the capture card; its audio shows up here.")); cbAIn.SelectedIndex = 0; cbAIn.Enabled = false; }
            else { cbAIn.Items.AddRange(ai.Select(n => (object)new Opt(n)).ToArray()); cbAIn.SelectedIndex = Math.Max(0, Array.FindIndex(ai, n => n.Contains(cfg.AudioIn, StringComparison.OrdinalIgnoreCase))); cbAIn.Enabled = true; }
            cbAOut.Items.Add(new Opt("Windows default")); cbAOut.Items.AddRange(ao.Select(n => (object)new Opt(n)).ToArray());
            cbAOut.SelectedIndex = cfg.AudioOut == "" ? 0 : Math.Max(0, Array.FindIndex(ao, n => n.Contains(cfg.AudioOut, StringComparison.OrdinalIgnoreCase)) + 1); cbAOut.Enabled = true;
            audioFilled = true;
        }
        loading = false;
    }
    void OnAudioNames()
    {
        AudioNames.Loaded -= OnAudioNames;
        if (IsDisposed) return;
        void Do() { if (IsDisposed) return; FillAudio(); if (IsHandleCreated) Relayout(false); page.Invalidate(); }
        if (IsHandleCreated) BeginInvoke(Do); else Do();
    }

    Toggle Tog(Func<bool> get, Action<bool> set, bool restart = false, bool layout = false)
    {
        var t = new Toggle { Checked = get() };
        t.CheckedChanged += (_, _) => { if (loading) return; set(t.Checked); Changed(restart, layout); };
        syncs.Add(() => t.Checked = get());
        return t;
    }

    // A choice was made here: apply + save it, then show its side effects (Auto off, what Auto turns on) right away
    void Changed(bool restart, bool layout) { apply(restart, layout); Sync(); }

    static readonly int[] Rates = [60, 90, 120];
    static readonly int[] ScaleOrder = [3, 4, 0, 1, 2]; // dropdown order: FSR 1, AI 2x, bicubic, pixel-exact, bilinear
    // Settings changed by key or menu while this window is open. The timer calls it every second: it only touches the
    // controls and repaints when the settings differ from the last time.
    string synced = "";
    void Sync(bool force = true)
    {
        string now = System.Text.Json.JsonSerializer.Serialize(cfg);
        if (!force && now == synced) return;
        synced = now;
        loading = true;
        foreach (var s in syncs) s();
        if (!cbRate.DroppedDown) cbRate.SelectedIndex = Array.IndexOf(Rates, Settings.ValidRate(cfg.OutputRate));
        if (!cbPace.DroppedDown) cbPace.SelectedIndex = Math.Clamp(cfg.PaceMode, 0, 2);
        if (!cbProc.DroppedDown) cbProc.SelectedIndex = Math.Clamp(cfg.CapProcessing, 0, 2);
        if (!cbScale.DroppedDown) cbScale.SelectedIndex = Math.Max(0, Array.IndexOf(ScaleOrder, cfg.Scaler));
        if (!cbSharp.DroppedDown) cbSharp.SelectedIndex = Settings.SharpnessIndex(cfg.FsrSharpness);
        if (!cbMode.DroppedDown) cbMode.SelectedIndex = cfg.Fullscreen ? 0 : 1;
        if (!cbLook.DroppedDown) cbLook.SelectedIndex = Math.Clamp(cfg.Look, 0, Looks.Names.Length - 1);
        if (!tbLook.Capture) tbLook.Value = (int)Math.Round(Math.Clamp(cfg.LookAmount, 0f, 1f) * 100);
        if (!tbOffset.Capture) tbOffset.Value = Math.Clamp(cfg.AudioOffsetMs, -100, 100);
        loading = false;
        page.Invalidate();
    }

    // Devices and formats arrive from the capture thread, so repopulate when they change (never under an open dropdown)
    void Fill()
    {
        var d = devices(); var f = formats();
        string key = string.Join("|", d) + "#" + string.Join("|", f.Select(x => x.Key)) + "#" + Screen.AllScreens.Length;
        if (key == seen || cbDevice.DroppedDown || cbFormat.DroppedDown || cbMonitor.DroppedDown) return;
        seen = key; loading = true;
        cbDevice.Items.Clear(); cbDevice.Items.AddRange(d.Select(n => (object)new Opt(n)).ToArray());
        cbDevice.SelectedIndex = Array.FindIndex(d, n => n.Contains(cfg.Device, StringComparison.OrdinalIgnoreCase));
        if (d.Length == 0) { cbDevice.Items.Add(new Opt("No capture card found", "Plug it into a USB 3 port. The Elgato HD60 S also needs the Elgato driver.")); cbDevice.SelectedIndex = 0; }
        cbFormat.Items.Clear(); cbFormat.Items.Add(new Opt("Auto", "1080p60 NV12 when the card offers it."));
        cbFormat.Items.AddRange(f.Select(x => (object)new Opt(x.Label)).ToArray());
        cbFormat.SelectedIndex = Array.FindIndex(f, x => x.Key == cfg.VideoFormat) + 1;
        cbMonitor.Items.Clear(); cbMonitor.Items.Add(new Opt("Auto", "The secondary monitor, if there is one."));
        foreach (var s in Screen.AllScreens)
            cbMonitor.Items.Add(new Opt($"{s.DeviceName.Replace(@"\\.\DISPLAY", "Monitor ")}, {s.Bounds.Width}x{s.Bounds.Height}", s.Primary ? "The primary monitor." : ""));
        cbMonitor.SelectedIndex = Math.Max(0, Array.FindIndex(Screen.AllScreens, s => s.DeviceName == cfg.Monitor) + 1);
        loading = false;
        if (IsHandleCreated) Relayout(false); // new items can change the open list sizes and the reserved hint height
    }

    // Sizes and places everything for the current DPI; the window fits the screen, the page scrolls if it must
    void Relayout(bool rescale)
    {
        float s = forcedScale > 0 ? forcedScale : DeviceDpi / 96f;
        if (rescale || s != scale || footFont == null)
        {
            scale = s; page.S = s; page.MakeFonts();
            footFont?.Dispose(); footFont = Theme.Regular(12.5f, s);
            Font = page.EditorFont;
        }
        foreach (var c in page.Controls.OfType<Control>())
        {
            c.Font = page.EditorFont;
            if (c is DarkCombo cb) { cb.S = s; cb.DetailFont = page.DetailFont; cb.Fit(page.FieldW); }
            else if (c is Toggle t) t.S = s;
            else if (c is Slider sl) sl.S = s;
        }
        var size = page.Arrange();
        page.Size = size;
        footer.Height = (int)(68 * s);
        close.S = s; close.Font = page.EditorFont;
        close.Size = new Size((int)(112 * s), (int)(34 * s));
        close.Location = new Point(size.Width - (int)(36 * s) - close.Width, (footer.Height - close.Height) / 2);
        var wa = Screen.FromControl(Owner ?? (Control)this).WorkingArea;
        int frameH = IsHandleCreated ? Height - ClientSize.Height : (int)(40 * s);
        int maxH = wa.Height - frameH - (int)(24 * s);
        int want = size.Height + footer.Height;
        int sb = want > maxH ? SystemInformation.GetVerticalScrollBarWidthForDpi((int)(96 * s)) : 0;
        ClientSize = new Size(size.Width + sb, Math.Min(want, maxH));
        page.Invalidate(); footer.Invalidate();
    }

    void PaintFooter(object? sender, PaintEventArgs e)
    {
        using (var pen = new Pen(Theme.Line)) e.Graphics.DrawLine(pen, 0, 0, footer.Width, 0);
        var r = new Rectangle((int)(36 * scale), 0, close.Left - (int)(52 * scale), footer.Height);
        TextRenderer.DrawText(e.Graphics, "Changes apply right away and are saved. Letters are keyboard shortcuts in the preview; right-click it for the menu.", footFont, r, Theme.Dim, Theme.Bg, Theme.Line1);
    }

    protected override void OnHandleCreated(EventArgs e) { base.OnHandleCreated(e); Theme.DarkTitle(Handle); Theme.DarkScrollbars(scroller.Handle); }
    protected override void OnLoad(EventArgs e)
    {
        base.OnLoad(e);
        Relayout(true);
        if (!Preview) Place();
    }

    // Centred over the owner (or the work area), clamped to the screen
    void Place()
    {
        var wa = Screen.FromControl(Owner ?? (Control)this).WorkingArea;
        var anchor = Owner != null && Owner.WindowState != FormWindowState.Minimized ? Owner.Bounds : wa;
        Location = new Point(Math.Clamp(anchor.X + (anchor.Width - Width) / 2, wa.X, Math.Max(wa.X, wa.Right - Width)), Math.Clamp(anchor.Y + (anchor.Height - Height) / 2, wa.Y, Math.Max(wa.Y, wa.Bottom - Height)));
    }

    // Builds the window (handle included) without showing it, so F2 only has to show it
    // and paints it once into a bitmap, so the first real paint does not pay for JIT and font setup
    public void Prepare()
    {
        _ = Handle; Relayout(true);
        using (var bmp = new Bitmap(page.Width, page.Height)) page.DrawToBitmap(bmp, new Rectangle(Point.Empty, page.Size));
        // one show and hide far off every screen (nothing visible, no focus): the child windows get their handles now
        var at = Location; quiet = true; Opacity = 0; Location = new Point(-20000, -20000);
        Show(Owner); Application.DoEvents(); Hide();
        quiet = false; Opacity = 1; Location = at;
    }
    bool quiet;

    // Shows the (pre-built) window: current values first, then a short fade in while rising a few pixels into place
    public void Reveal()
    {
        if (Visible) { Activate(); return; }
        RefreshLuts();
        Fill(); Sync();
        _ = Handle;
        Relayout(false);
        if (!Preview) // the preview/bench modes keep it where they put it, fully opaque
        {
            Place();
            int top = Top, rise = (int)(12 * scale);
            Opacity = 0; Top = top + rise;
            appear = new Tween(() => { if (IsDisposed) return; float t = appear!.Eased; Opacity = t >= 1 ? 1 : t; Top = top + (int)Math.Round(rise * (1 - t)); }, 170);
        }
        refresh.Start();
        Show(Owner);
        appear?.To(1); // Shown fires only for the very first show of a window, so the fade is started here as well
    }
    Tween? appear;
    string[] luts = [];
    // The window is built once at start, so files dropped into the luts folder later are picked up here, on every F2
    void RefreshLuts()
    {
        var now = Looks.LutFiles();
        if (now.SequenceEqual(luts)) return;
        luts = now; loading = true;
        cbLut.Items.Clear(); cbLut.Enabled = true;
        if (luts.Length == 0) { cbLut.Items.Add(new Opt("No .cube files found")); cbLut.Enabled = false; }
        else cbLut.Items.AddRange(luts.Select(n => (object)new Opt(n)).ToArray());
        cbLut.SelectedIndex = Math.Max(0, Array.FindIndex(luts, n => n.Equals(cfg.LookLut, StringComparison.OrdinalIgnoreCase)));
        loading = false;
    }
    protected override void OnShown(EventArgs e) { base.OnShown(e); appear?.To(1); }
    protected override void OnFormClosing(FormClosingEventArgs e)
    {
        if (HideOnClose && e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; refresh.Stop(); Hide(); return; }
        base.OnFormClosing(e);
    }
    protected override void OnDpiChanged(DpiChangedEventArgs e) { base.OnDpiChanged(e); if (forcedScale <= 0) { Relayout(true); if (Visible && appear is { Value: >= 1 }) Place(); } }
    protected override bool ShowWithoutActivation => Preview || quiet;
    protected override bool ProcessCmdKey(ref Message msg, Keys keyData)
    {
        if (keyData == Keys.Escape) { Close(); return true; }
        return base.ProcessCmdKey(ref msg, keyData);
    }
    protected override void OnFormClosed(FormClosedEventArgs e) { refresh.Stop(); footFont?.Dispose(); base.OnFormClosed(e); }

    // The open dropdown lists, drawn exactly as the real list draws them (for the --settingspreview screenshot)
    public IEnumerable<(string name, Bitmap list)> OpenLists()
    {
        foreach (var (name, cb) in new[] { ("scaling", cbScale), ("look", cbLook), ("pace", cbPace), ("rate", cbRate), ("mode", cbMode), ("audio-out", cbAOut) })
        {
            var bmp = new Bitmap(cb.DropDownWidth, cb.DropDownHeight);
            using var g = Graphics.FromImage(bmp);
            g.Clear(Theme.Card);
            int y = 1;
            for (int i = 0; i < cb.Items.Count; i++)
            {
                int ih = cb.EntryHeight(i);
                cb.DrawEntry(g, new Rectangle(1, y, bmp.Width - 2, ih), cb.Items[i], i == 1);
                y += ih;
            }
            using (var pen = new Pen(Theme.Edge)) g.DrawRectangle(pen, 0, 0, bmp.Width - 1, bmp.Height - 1);
            yield return (name, bmp);
        }
    }
}
