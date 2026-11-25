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
    public bool ChromaCubic { get; set; } = true; // 4:2:2 colour to full width with Catmull-Rom (sharper colour edges) instead of bilinear
    public bool Denoise { get; set; } = true; // light temporal filter on the card's own noise, still areas only (RendererDenoise.cs)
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
    public bool MatchRefresh { get; set; } = true; // fullscreen frame generation: monitor on a whole multiple of the output rate (144 -> 120 Hz), restored on exit
    public string FgMasks { get; set; } = ""; // M: frame generation masks, fractions of the picture "x,y,w,h;..." (MaskEditor)
    public bool FgMasksOn { get; set; } = true;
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
