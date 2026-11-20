using System.Text.Json;

sealed class Settings
{
    public string Device { get; set; } = "HD60";
    public string VideoFormat { get; set; } = ""; // "" = auto (1080p60 NV12 first)
    public string Monitor { get; set; } = ""; // Screen.DeviceName, "" = auto (secondary monitor)
    public bool Fullscreen { get; set; } = true;
    public bool Vsync { get; set; }
    public int Scaler { get; set; } = 3; // 0 = bicubic, 1 = pixel-exact, 2 = bilinear, 3 = AMD FSR 1 (default), 4 = AI 2x (learned, RendererCnn.cs)
    public bool CnnSharpen { get; set; } // RCAS after the AI 2x scaler, strength = FsrSharpness
    public float FsrSharpness { get; set; } = DefaultSharpness; // RCAS stops: 0 = AMD's maximum, each stop halves it
    public int Look { get; set; } // Looks preset (Looks.cs, U): 0 off (default, the game as captured), 1 Faithful+, 2 Deband, 3 LUT
    public float LookAmount { get; set; } = Looks.DefaultAmount; // intensity 0..1
    public string LookLut { get; set; } = ""; // .cube file name in a luts folder (Looks.LutDirs)

    // FSR sharpening presets, softest first. Mild by default (the user dislikes over-sharpened pictures).
    public const float DefaultSharpness = 1.0f;
    public static readonly float[] SharpnessSteps = [2.0f, 1.5f, 1.0f, 0.5f, 0.2f];
    public static readonly string[] SharpnessNames = ["very light", "light", "mild", "medium", "strong"];
    public static int SharpnessIndex(float stops)
    {
        int best = 0;
        for (int i = 1; i < SharpnessSteps.Length; i++) if (Math.Abs(SharpnessSteps[i] - stops) < Math.Abs(SharpnessSteps[best] - stops)) best = i;
        return best;
    }
    public bool Audio { get; set; } // opt-in: plays the capture card audio from this process (Discord window share carries it)
    public bool AudioSync { get; set; } = true; // delay the played audio by the measured video delay so sound matches the picture
    public int AudioOffsetMs { get; set; } // manual fine tuning on top of the measured delay, -100..+100 ms
    public string AudioIn { get; set; } = "HD60 S Audio"; // part of the endpoint name
    public string AudioOut { get; set; } = ""; // "" = Windows default output
    public bool SkipDupes { get; set; } = true;
    public bool FrameGen { get; set; } // RIFE in-between frames for 30 fps games (G)
    public bool Auto { get; set; } = true; // A: frame generation, pass-through and output rate picked live (on for new installs only)
    public int OutputRate { get; set; } = 60; // frame generation output: 60, 90 or 120 fps from a 30 fps game (O); a runtime fallback never changes it
    public bool FgTest { get; set; } // frame generation test mode (P): a 60 fps source shown as 30 + generated frames, scored against the real ones
    public static int ValidRate(int r) => r >= 120 ? 120 : r >= 90 ? 90 : 60;
    // Turning Auto on also sets the picture options it relies on (all saved): FSR 1 to the screen, repeat detection on,
    // VSync off (even pacing on FreeSync, lowest delay), steady HUD off (RIFE alone scored better). Turning it off changes nothing else.
    public void SetAuto(bool on)
    {
        Auto = on;
        if (!on) return;
        Scaler = 3; SkipDupes = true; Vsync = false; SteadyHud = false; PaceMode = PaceAuto.Auto;
    }
    public int PaceMode { get; set; } // K: 0 auto (on refreshes only while Windows composes the window), 1 always on refreshes, 2 free rate
    public bool FgLowLag { get; set; } // X: frame generation predicts past the newest real frame (no interpolation hold, some artifacts)
    public bool FgBestQuality { get; set; } // frame generation: model run for every in-between frame (exact motion, more GPU) instead of one per real pair
    public bool SteadyHud { get; set; } // keep pixels that did not change between real frames (H); off: RIFE alone scored better in tests
    public bool Exclusive { get; set; } // exclusive fullscreen, needed for AMD AFMF on RX 6000
    public bool Stats { get; set; }
    public bool TopMost { get; set; }

    static readonly string File_ = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "settings.json");
    // Keys missing from an older settings.json keep their defaults (property initializers); bad values are corrected, not reset
    public static Settings Load()
    {
        Settings s;
        try
        {
            string json = File.ReadAllText(File_);
            s = JsonSerializer.Deserialize<Settings>(json) ?? new();
            using var doc = JsonDocument.Parse(json);
            if (!doc.RootElement.TryGetProperty(nameof(Auto), out _)) s.Auto = false; // existing install: keep what the user had set up
        }
        catch { s = new(); }
        s.OutputRate = ValidRate(s.OutputRate);
        if (s.Scaler is < 0 or > 4) s.Scaler = 3;
        if (s.Look < 0 || s.Look >= Looks.Names.Length) s.Look = Looks.Off;
        s.LookAmount = float.IsFinite(s.LookAmount) ? Math.Clamp(s.LookAmount, 0f, 1f) : Looks.DefaultAmount;
        s.LookLut ??= "";
        return s;
    }
    public void Save() { try { Directory.CreateDirectory(Path.GetDirectoryName(File_)!); File.WriteAllText(File_, JsonSerializer.Serialize(this)); } catch { } }
}

record Fmt(string Key, string Label);

// Which of the video devices is a capture card (the saved name is "HD60" for the HD60 S; a Cam Link or any other card
// would never match it). Names are tried in this order; a device with none of these words (a webcam) is never taken.
static class CaptureCards
{
    static readonly string[] Words = ["cam link", "hd60", "game capture", "live gamer", "capture", "hdmi", "usb3", "usb 3", "video grabber", "avermedia", "magewell"];
    public static int Guess(string[] names)
    {
        foreach (var w in Words)
        {
            int i = Array.FindIndex(names, n => n.Contains(w, StringComparison.OrdinalIgnoreCase));
            if (i >= 0) return i;
        }
        return -1;
    }
}

// Click-through status/stats overlay owned by the preview window
sealed class Hud : Form
{
    readonly Label l = new() { AutoSize = true, ForeColor = Color.White, Font = new Font("Segoe UI", 12f), Padding = new Padding(14, 10, 14, 10), MaximumSize = new Size(1000, 0) };
    public Hud()
    {
        FormBorderStyle = FormBorderStyle.None; ShowInTaskbar = false; StartPosition = FormStartPosition.Manual;
        BackColor = Color.FromArgb(20, 20, 22); Opacity = 0.88; AutoSize = true; AutoSizeMode = AutoSizeMode.GrowAndShrink;
        Controls.Add(l);
    }
    protected override bool ShowWithoutActivation => true;
    protected override CreateParams CreateParams { get { var p = base.CreateParams; p.ExStyle |= 0x08000000 | 0x80 | 0x20; return p; } } // noactivate, toolwindow, click-through
    public void Set(string text, Point at) { l.Text = text; Location = at; Visible = text != ""; }
}

sealed class DarkColors : ProfessionalColorTable
{
    static readonly Color Bg = Color.FromArgb(28, 28, 30), Hi = Color.FromArgb(58, 58, 62);
    public override Color ToolStripDropDownBackground => Bg;
    public override Color ImageMarginGradientBegin => Bg;
    public override Color ImageMarginGradientMiddle => Bg;
    public override Color ImageMarginGradientEnd => Bg;
    public override Color MenuBorder => Hi;
    public override Color MenuItemBorder => Hi;
    public override Color MenuItemSelected => Hi;
    public override Color MenuItemSelectedGradientBegin => Hi;
    public override Color MenuItemSelectedGradientEnd => Hi;
    public override Color MenuItemPressedGradientBegin => Hi;
    public override Color MenuItemPressedGradientEnd => Hi;
    public override Color SeparatorDark => Hi;
    public override Color SeparatorLight => Bg;
    public override Color CheckBackground => Hi;
    public override Color CheckSelectedBackground => Hi;
    public override Color CheckPressedBackground => Hi;
}

// Settings window: every change applies immediately and is saved
sealed class SettingsForm : Form
{
    static readonly Color Bg = Color.FromArgb(24, 24, 26), Field = Color.FromArgb(40, 40, 44);
    readonly Settings cfg;
    readonly Func<string[]> devices;
    readonly Func<Fmt[]> formats;
    readonly Action<bool, bool> apply; // (restart capture, relayout window)
    readonly ComboBox cbDevice = Combo(), cbFormat = Combo(), cbMonitor = Combo(), cbMode = Combo(), cbScale = Combo(), cbSharp = Combo(), cbAIn = Combo(), cbAOut = Combo(), cbRate = Combo(), cbPace = Combo(), cbLook = Combo(), cbLut = Combo();
    readonly TrackBar tbLook = new() { BackColor = Bg, Minimum = 0, Maximum = 100, TickFrequency = 10, SmallChange = 5, LargeChange = 10, Dock = DockStyle.Fill, Margin = new Padding(0, 4, 0, 4) };
    CheckBox? ckFg, ckTest, ckAuto, ckCnnSharp;
    readonly System.Windows.Forms.Timer refresh = new() { Interval = 1000 };
    string seen = "";
    bool loading;

    static ComboBox Combo() => new() { DropDownStyle = ComboBoxStyle.DropDownList, FlatStyle = FlatStyle.Flat, BackColor = Field, ForeColor = Color.White, Dock = DockStyle.Fill, Margin = new Padding(0, 6, 0, 6) };

    public SettingsForm(Settings cfg, Func<string[]> devices, Func<Fmt[]> formats, Action<bool, bool> apply)
    {
        this.cfg = cfg; this.devices = devices; this.formats = formats; this.apply = apply;
        Text = "Elgato Preview - Settings";
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        BackColor = Bg; ForeColor = Color.White; Font = new Font("Segoe UI", 10f);
        FormBorderStyle = FormBorderStyle.FixedDialog; MaximizeBox = MinimizeBox = false;
        StartPosition = FormStartPosition.CenterParent; ShowInTaskbar = false;
        AutoScaleDimensions = new SizeF(96f, 96f); AutoScaleMode = AutoScaleMode.Dpi;
        AutoSize = true; AutoSizeMode = AutoSizeMode.GrowAndShrink;

        var t = new TableLayoutPanel { AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, ColumnCount = 2, Padding = new Padding(20, 16, 20, 16) };
        t.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
        t.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute, 420));
        Row(t, "Capture device", cbDevice);
        Row(t, "Video format", cbFormat);
        Row(t, "Monitor", cbMonitor);
        Row(t, "Window mode", cbMode);
        Row(t, "Scaling", cbScale);
        Row(t, "Sharpening (FSR 1, AI 2x)", cbSharp);
        ckCnnSharp = Check(t, "Sharpen after AI 2x (strength above; off = only the detail the network adds)", cfg.CnnSharpen, v => cfg.CnnSharpen = v, false, false);
        Row(t, "Looks (U)", cbLook);
        Row(t, "Looks intensity", tbLook);
        Row(t, "LUT file (.cube)", cbLut);
        Row(t, "Audio input", cbAIn);
        Row(t, "Audio output", cbAOut);
        Row(t, "Frame generation output", cbRate);
        Row(t, "Pace to the monitor (K)", cbPace);
        Check(t, "Play capture audio (off by default)", cfg.Audio, v => cfg.Audio = v, false, false);
        Check(t, "Keep audio in sync with the picture (delays the sound by the video delay)", cfg.AudioSync, v => cfg.AudioSync = v, false, false);
        var offset = new NumericUpDown { Minimum = -100, Maximum = 100, Increment = 5, Value = Math.Clamp(cfg.AudioOffsetMs, -100, 100), BackColor = Field, ForeColor = Color.White, Width = 90, Margin = new Padding(0, 6, 0, 6) };
        offset.ValueChanged += (_, _) => { cfg.AudioOffsetMs = (int)offset.Value; apply(false, false); };
        Row(t, "Audio sync offset (ms, + = later)", offset);
        Check(t, "Skip repeated frames (window follows the game framerate, for Lossless Scaling)", cfg.SkipDupes, v => cfg.SkipDupes = v, false, false);
        ckAuto = Check(t, "Auto (A): frame generation and output rate picked from what is on screen", cfg.Auto, v => cfg.SetAuto(v), false, false);
        ckFg = Check(t, "Frame generation for 30 fps games (RIFE, G)", cfg.FrameGen, v => { cfg.FrameGen = v; cfg.Auto = false; }, false, false);
        ckTest = Check(t, "Frame generation test mode (P): a 60 fps source shown as 30 + generated frames, with a score", cfg.FgTest, v => { cfg.FgTest = v; cfg.Auto = false; }, false, false);
        Check(t, "Frame generation quality: best (model for every generated frame, more GPU); off = fast (one model run per real pair)", cfg.FgBestQuality, v => cfg.FgBestQuality = v, false, false);
        Check(t, "Frame generation low lag (X): predicts ahead instead of waiting for the next real frame, ~25 ms less delay, some artifacts on sudden moves", cfg.FgLowLag, v => cfg.FgLowLag = v, false, false);
        Check(t, Adapters.Current?.Vendor == GpuVendor.Amd ? "Exclusive fullscreen (for AMD Fluid Motion Frames, off by default)" : $"Exclusive fullscreen (only AMD Fluid Motion Frames needs it; leave off on {Adapters.Current?.VendorName})", cfg.Exclusive, v => cfg.Exclusive = v, false, false);
        Check(t, "VSync (off = lowest latency, may tear)", cfg.Vsync, v => cfg.Vsync = v, false, false);
        Check(t, "Show stats overlay", cfg.Stats, v => cfg.Stats = v, false, false);
        Check(t, "Always on top", cfg.TopMost, v => cfg.TopMost = v, false, true);
        var close = new Button { Text = "Close", FlatStyle = FlatStyle.Flat, BackColor = Field, ForeColor = Color.White, Anchor = AnchorStyles.Right, Width = 100, Height = 32, Margin = new Padding(0, 12, 0, 0) };
        close.Click += (_, _) => Close();
        t.Controls.Add(close, 1, t.RowCount++);
        Controls.Add(t);

        cbMode.Items.AddRange(["Fullscreen (borderless)", "1080p window (for Lossless Scaling)"]);
        // listed in the order of PreviewForm's S key: FSR 1, AI 2x, bicubic, pixel-exact, bilinear
        int[] order = ScaleOrder;
        cbScale.Items.AddRange(["AMD FSR 1 (edge-aware upscale + light sharpening)", "AI 2x (small learned upscaler; exactly 1080p to 4K, other sizes use FSR 1)", "Bicubic (sharp and smooth)", "Pixel-exact (blocky, only for integer scale)", "Bilinear (soft)"]);
        cbSharp.Items.AddRange(Settings.SharpnessNames.Select(n => (object)(char.ToUpper(n[0]) + n[1..] + (n == "mild" ? " (default)" : ""))).ToArray());
        cbMode.SelectedIndex = cfg.Fullscreen ? 0 : 1;
        cbScale.SelectedIndex = Math.Max(0, Array.IndexOf(order, cfg.Scaler));
        cbSharp.SelectedIndex = Settings.SharpnessIndex(cfg.FsrSharpness);
        cbDevice.SelectedIndexChanged += (_, _) => { if (!loading && cbDevice.SelectedItem is string s) { cfg.Device = s; apply(true, false); } };
        cbFormat.SelectedIndexChanged += (_, _) => { if (!loading) { cfg.VideoFormat = cbFormat.SelectedIndex <= 0 ? "" : formats()[cbFormat.SelectedIndex - 1].Key; apply(true, false); } };
        cbMonitor.SelectedIndexChanged += (_, _) => { if (!loading) { cfg.Monitor = cbMonitor.SelectedIndex <= 0 ? "" : Screen.AllScreens[cbMonitor.SelectedIndex - 1].DeviceName; apply(false, true); } };
        cbMode.SelectedIndexChanged += (_, _) => { cfg.Fullscreen = cbMode.SelectedIndex == 0; apply(false, true); };
        cbScale.SelectedIndexChanged += (_, _) => { cfg.Scaler = order[cbScale.SelectedIndex]; apply(false, false); };
        cbSharp.SelectedIndexChanged += (_, _) => { cfg.FsrSharpness = Settings.SharpnessSteps[cbSharp.SelectedIndex]; apply(false, false); };
        cbRate.Items.AddRange(["60 fps (1 generated frame per real one, least delay)", "90 fps (2 generated frames)", "120 fps (3 generated frames, most GPU)"]);
        cbPace.Items.AddRange(["Auto: on refreshes only when Windows composes the window (recommended)", "On: always on refreshes (144 Hz: 60/90 -> 72 fps, 120 -> 144)", "Off: exactly the chosen rate (smooth only with FreeSync)"]);
        cbPace.SelectedIndexChanged += (_, _) => { if (!loading && cbPace.SelectedIndex >= 0) { cfg.PaceMode = cbPace.SelectedIndex; apply(false, false); } };
        cbRate.SelectedIndexChanged += (_, _) => { if (!loading && cbRate.SelectedIndex >= 0) { cfg.OutputRate = Rates[cbRate.SelectedIndex]; cfg.Auto = false; apply(false, false); } };
        cbLook.Items.AddRange(Looks.Descriptions);
        var luts = Looks.LutFiles();
        if (luts.Length == 0) { cbLut.Items.Add(@"(none: put .cube files in %APPDATA%\ElgatoPreview\luts)"); cbLut.Enabled = false; }
        else cbLut.Items.AddRange(luts);
        cbLut.SelectedIndex = Math.Max(0, Array.FindIndex(luts, n => n.Equals(cfg.LookLut, StringComparison.OrdinalIgnoreCase)));
        cbLook.SelectedIndexChanged += (_, _) => { if (loading || cbLook.SelectedIndex < 0) return; cfg.Look = cbLook.SelectedIndex; if (cfg.Look == Looks.Lut && luts.Length > 0 && Looks.LutPath(cfg.LookLut) == null) cfg.LookLut = luts[Math.Max(0, cbLut.SelectedIndex)]; apply(false, false); };
        tbLook.ValueChanged += (_, _) => { if (!loading) { cfg.LookAmount = tbLook.Value / 100f; apply(false, false); } };
        cbLut.SelectedIndexChanged += (_, _) => { if (!loading && luts.Length > 0 && cbLut.SelectedIndex >= 0) { cfg.LookLut = luts[cbLut.SelectedIndex]; apply(false, false); } };
        Sync();
        var ai = AudioBridge.Names(NAudio.CoreAudioApi.DataFlow.Capture); var ao = AudioBridge.Names(NAudio.CoreAudioApi.DataFlow.Render);
        cbAIn.Items.AddRange(ai); cbAIn.SelectedIndex = Math.Max(0, Array.FindIndex(ai, n => n.Contains(cfg.AudioIn, StringComparison.OrdinalIgnoreCase)));
        cbAOut.Items.Add("Windows default"); cbAOut.Items.AddRange(ao); cbAOut.SelectedIndex = cfg.AudioOut == "" ? 0 : Math.Max(0, Array.FindIndex(ao, n => n.Contains(cfg.AudioOut, StringComparison.OrdinalIgnoreCase)) + 1);
        cbAIn.SelectedIndexChanged += (_, _) => { if (cbAIn.SelectedItem is string n) { cfg.AudioIn = n; apply(false, false); } };
        cbAOut.SelectedIndexChanged += (_, _) => { cfg.AudioOut = cbAOut.SelectedIndex <= 0 ? "" : (string)cbAOut.SelectedItem!; apply(false, false); };
        Fill();
        refresh.Tick += (_, _) => { Fill(); Sync(); };
        refresh.Start();
    }

    static void Row(TableLayoutPanel t, string label, Control c)
    {
        int r = t.RowCount++;
        t.Controls.Add(new Label { Text = label, AutoSize = true, Anchor = AnchorStyles.Left, ForeColor = Color.Silver }, 0, r);
        t.Controls.Add(c, 1, r);
    }

    CheckBox Check(TableLayoutPanel t, string text, bool on, Action<bool> set, bool restart, bool layout)
    {
        var c = new CheckBox { Text = text, Checked = on, AutoSize = true, Margin = new Padding(0, 6, 0, 6) };
        c.CheckedChanged += (_, _) => { if (loading) return; set(c.Checked); apply(restart, layout); };
        int r = t.RowCount++;
        t.Controls.Add(c, 1, r);
        return c;
    }

    static readonly int[] Rates = [60, 90, 120];
    static readonly int[] ScaleOrder = [3, 4, 0, 1, 2]; // dropdown order: FSR 1, AI 2x, bicubic, pixel-exact, bilinear
    // Settings changed by key or menu while this window is open
    void Sync()
    {
        loading = true;
        if (!cbRate.DroppedDown) cbRate.SelectedIndex = Array.IndexOf(Rates, Settings.ValidRate(cfg.OutputRate));
        if (ckFg != null) ckFg.Checked = cfg.FrameGen;
        if (ckTest != null) ckTest.Checked = cfg.FgTest;
        if (ckAuto != null) ckAuto.Checked = cfg.Auto;
        if (!cbPace.DroppedDown) cbPace.SelectedIndex = Math.Clamp(cfg.PaceMode, 0, 2);
        if (ckCnnSharp != null) ckCnnSharp.Checked = cfg.CnnSharpen;
        if (!cbScale.DroppedDown) cbScale.SelectedIndex = Math.Max(0, Array.IndexOf(ScaleOrder, cfg.Scaler));
        if (!cbLook.DroppedDown) cbLook.SelectedIndex = Math.Clamp(cfg.Look, 0, Looks.Names.Length - 1);
        if (!tbLook.Capture) tbLook.Value = (int)Math.Round(Math.Clamp(cfg.LookAmount, 0f, 1f) * 100);
        loading = false;
    }

    // Devices and formats arrive from the capture thread, so repopulate when they change (never under an open dropdown)
    void Fill()
    {
        var d = devices(); var f = formats();
        string key = string.Join("|", d) + "#" + string.Join("|", f.Select(x => x.Key)) + "#" + Screen.AllScreens.Length;
        if (key == seen || cbDevice.DroppedDown || cbFormat.DroppedDown || cbMonitor.DroppedDown) return;
        seen = key; loading = true;
        cbDevice.Items.Clear(); cbDevice.Items.AddRange(d);
        cbDevice.SelectedIndex = Array.FindIndex(d, n => n.Contains(cfg.Device, StringComparison.OrdinalIgnoreCase));
        if (d.Length == 0) { cbDevice.Items.Add("(no device found)"); cbDevice.SelectedIndex = 0; }
        cbFormat.Items.Clear(); cbFormat.Items.Add("Auto (1080p60 NV12)");
        cbFormat.Items.AddRange(f.Select(x => (object)x.Label).ToArray());
        int fi = Array.FindIndex(f, x => x.Key == cfg.VideoFormat);
        cbFormat.SelectedIndex = fi + 1;
        cbMonitor.Items.Clear(); cbMonitor.Items.Add("Auto (secondary monitor)");
        foreach (var s in Screen.AllScreens)
            cbMonitor.Items.Add($"{s.DeviceName.Replace(@"\\.\DISPLAY", "Monitor ")}: {s.Bounds.Width}x{s.Bounds.Height}{(s.Primary ? " (primary)" : "")}");
        cbMonitor.SelectedIndex = Math.Max(0, Array.FindIndex(Screen.AllScreens, s => s.DeviceName == cfg.Monitor) + 1);
        loading = false;
    }

    protected override void OnFormClosed(FormClosedEventArgs e) { refresh.Stop(); base.OnFormClosed(e); }
}
