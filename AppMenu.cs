using System.Drawing.Drawing2D;

// Right-click menu of the preview. The everyday choices sit at the top level; the rest is grouped in Picture, Display and
// Advanced (pacing, frame generation experiments, test mode). An item with a key runs exactly what that key runs (runKey),
// so the menu and the keyboard can never disagree. Rebuilt on every opening, so it always shows the current state.
// Drawn by MenuLook in the settings window's Theme.
sealed class AppMenu
{
    public readonly ContextMenuStrip Strip = new();
    readonly Settings cfg;
    readonly Func<float> scale;
    readonly Func<Keys, bool> runKey;
    readonly Action<bool, bool> apply;
    readonly Action quit;
    float s = 1;
    Font? font, headFont;

    public AppMenu(Settings cfg, Func<float> scale, Func<Keys, bool> runKey, Action<bool, bool> apply, Action quit)
    {
        this.cfg = cfg; this.scale = scale; this.runKey = runKey; this.apply = apply; this.quit = quit;
        Round(Strip);
        Strip.Opening += (_, _) => Build();
    }

    int P(float v) => (int)Math.Round(v * s);
    static string Cap(string t) => t == "" ? t : char.ToUpper(t[0]) + t[1..];

    static void Round(ToolStripDropDown m)
    {
        if (m.IsHandleCreated) Theme.RoundCorners(m.Handle);
        m.HandleCreated += (_, _) => Theme.RoundCorners(m.Handle);
    }

    void Style(ToolStripDropDownMenu m)
    {
        m.Renderer = new MenuLook(s, headFont!);
        m.Font = font;
        m.BackColor = Theme.Card; m.ForeColor = Theme.Text;
        m.Padding = new Padding(P(4), P(6), P(4), P(6));
        m.ImageScalingSize = new Size(P(18), P(18));
        m.ShowImageMargin = true; m.ShowCheckMargin = false;
    }

    public void Build()
    {
        float now = scale();
        if (font == null || now != s) { s = now; font?.Dispose(); headFont?.Dispose(); font = Theme.Regular(14, s); headFont = Theme.Semibold(14, s); }
        var old = Strip.Items.Cast<ToolStripItem>().ToArray();
        Strip.Items.Clear();
        foreach (var o in old) o.Dispose();
        Style(Strip);

        var gpu = Adapters.Current;
        string exclusive = gpu == null || gpu.Vendor == GpuVendor.Amd ? "Exclusive fullscreen (for AMD AFMF)" : "Exclusive fullscreen (only AMD AFMF needs it)";
        Strip.Items.AddRange([
            Head("Nitid", gpu?.Label ?? ""),
            Key("Settings...", Keys.F2, "F2"),
            Sep(),
            Key("Fullscreen", Keys.F, "F", cfg.Fullscreen),
            Key("1080p window for Lossless Scaling", Keys.L, "L", !cfg.Fullscreen),
            Sep(),
            Key("Scaling: " + Cap(PreviewForm.ScalerNames[Math.Clamp(cfg.Scaler, 0, PreviewForm.ScalerNames.Length - 1)]), Keys.S, "S"),
            Key("Frame generation", Keys.G, "G", cfg.FrameGen),
            Key("Auto frame generation", Keys.A, "A", cfg.Auto),
            Key($"Output rate: {Settings.ValidRate(cfg.OutputRate)} fps", Keys.O, "O"),
            Sep(),
            Flip("Play capture audio", cfg.Audio, v => cfg.Audio = v),
            Flip("Keep audio in sync", cfg.AudioSync, v => cfg.AudioSync = v),
            Key("Show stats", Keys.I, "I", cfg.Stats),
            Sep(),
            Sub("Picture", [
                Key("Sharpening: " + Cap(Settings.SharpnessNames[Settings.SharpnessIndex(cfg.FsrSharpness)]), Keys.R, "R"),
                Flip("Sharpen after AI 2x", cfg.CnnSharpen, v => cfg.CnnSharpen = v),
                Key("Look: " + Looks.Label(cfg), Keys.U, "U", cfg.Look != Looks.Off),
            ]),
            Sub("Display", [
                Key("VSync", Keys.V, "V", cfg.Vsync),
                Key("Skip repeated frames", Keys.D, "D", cfg.SkipDupes),
                Key(exclusive, Keys.E, "E", cfg.Exclusive),
                Key("Always on top", Keys.T, "T", cfg.TopMost),
            ]),
            Sub("Advanced", [
                Key("Pace to the monitor: " + Cap(PaceAuto.Names[Math.Clamp(cfg.PaceMode, 0, 2)]), Keys.K, "K"),
                Key("Low lag frame generation", Keys.X, "X", cfg.FgLowLag),
                Flip("Best quality frame generation", cfg.FgBestQuality, v => cfg.FgBestQuality = v),
                Key("Steady HUD", Keys.H, "H", cfg.SteadyHud),
                Sep(),
                Key("Frame generation test mode", Keys.P, "P", cfg.FgTest),
                Sep(),
                Flip("Latency log", cfg.LatencyLog, v => cfg.LatencyLog = v),
                Flip("Latency marker", cfg.LatencyMarker, v => cfg.LatencyMarker = v),
            ]),
            Sep(),
            Item("Quit Nitid", quit, "Esc"),
        ]);
    }

    ToolStripMenuItem Item(string text, Action act, string keys = "", bool check = false)
    {
        var it = new ToolStripMenuItem(text) { Checked = check, ShortcutKeyDisplayString = keys, ForeColor = Theme.Text, Padding = new Padding(0, P(3), 0, P(3)) };
        it.Click += (_, _) => act();
        return it;
    }
    ToolStripMenuItem Key(string text, Keys key, string label, bool check = false) => Item(text, () => runKey(key), label, check);
    ToolStripMenuItem Flip(string text, bool on, Action<bool> set) => Item(text, () => { set(!on); apply(false, false); }, "", on);
    static ToolStripSeparator Sep() => new();
    ToolStripMenuItem Head(string title, string sub) =>
        new(title) { Enabled = false, Tag = MenuLook.HeadTag, ShortcutKeyDisplayString = sub, Padding = new Padding(0, P(4), 0, P(5)) };
    ToolStripMenuItem Sub(string text, ToolStripItem[] items)
    {
        var it = new ToolStripMenuItem(text) { ForeColor = Theme.Text, Padding = new Padding(0, P(3), 0, P(3)) };
        var dd = (ToolStripDropDownMenu)it.DropDown;
        Style(dd); Round(dd);
        dd.Items.AddRange(items);
        return it;
    }
}

// Menu painting: card background, rounded hover plate, monochrome check, key caps like the settings window, chevrons
sealed class MenuLook(float s, Font head) : ToolStripRenderer
{
    public const string HeadTag = "head";
    int P(float v) => (int)Math.Round(v * s);

    protected override void OnRenderToolStripBackground(ToolStripRenderEventArgs e)
    {
        using var b = new SolidBrush(Theme.Card);
        e.Graphics.FillRectangle(b, e.AffectedBounds);
    }
    protected override void OnRenderImageMargin(ToolStripRenderEventArgs e) { }
    protected override void OnRenderToolStripBorder(ToolStripRenderEventArgs e)
    {
        using var pen = new Pen(Theme.Edge);
        e.Graphics.DrawRectangle(pen, 0, 0, e.ToolStrip.Width - 1, e.ToolStrip.Height - 1);
    }
    protected override void OnRenderMenuItemBackground(ToolStripItemRenderEventArgs e)
    {
        bool open = e.Item is ToolStripMenuItem { DropDown.Visible: true };
        if (!e.Item.Enabled || !(e.Item.Selected || open)) return;
        var g = e.Graphics; g.SmoothingMode = SmoothingMode.AntiAlias;
        Theme.Fill(g, Theme.FieldHi, new RectangleF(P(2), 1, e.Item.Width - P(4), e.Item.Height - 2), P(6));
        g.SmoothingMode = SmoothingMode.None;
    }
    protected override void OnRenderSeparator(ToolStripSeparatorRenderEventArgs e)
    {
        int y = e.Item.Height / 2;
        using var pen = new Pen(Theme.Line);
        e.Graphics.DrawLine(pen, P(10), y, e.Item.Width - P(10), y);
    }
    protected override void OnRenderItemCheck(ToolStripItemImageRenderEventArgs e)
    {
        var r = e.ImageRectangle;
        float cx = r.X + r.Width / 2f, cy = r.Y + r.Height / 2f, a = 4.5f * s;
        var g = e.Graphics; g.SmoothingMode = SmoothingMode.AntiAlias;
        using var pen = new Pen(e.Item.Enabled ? Theme.On : Theme.Faint, Math.Max(1.5f, 1.7f * s)) { StartCap = LineCap.Round, EndCap = LineCap.Round, LineJoin = LineJoin.Round };
        g.DrawLines(pen, [new PointF(cx - a, cy), new PointF(cx - a * 0.3f, cy + a * 0.7f), new PointF(cx + a, cy - a * 0.75f)]);
        g.SmoothingMode = SmoothingMode.None;
    }
    protected override void OnRenderArrow(ToolStripArrowRenderEventArgs e)
    {
        var r = e.ArrowRectangle;
        float cx = r.X + r.Width / 2f, cy = r.Y + r.Height / 2f, a = 3.5f * s;
        var g = e.Graphics; g.SmoothingMode = SmoothingMode.AntiAlias;
        using var pen = new Pen(e.Item != null && e.Item.Selected ? Theme.Text : Theme.Dim, Math.Max(1.2f, 1.4f * s)) { StartCap = LineCap.Round, EndCap = LineCap.Round, LineJoin = LineJoin.Round };
        g.DrawLines(pen, [new PointF(cx - a / 2, cy - a), new PointF(cx + a / 2, cy), new PointF(cx - a / 2, cy + a)]);
        g.SmoothingMode = SmoothingMode.None;
    }
    protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e)
    {
        var g = e.Graphics;
        var mi = e.Item as ToolStripMenuItem;
        bool isHead = Equals(e.Item.Tag, HeadTag);
        bool shortcut = mi != null && e.Text != mi.Text && e.Text == mi.ShortcutKeyDisplayString;
        const TextFormatFlags One = TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPadding;
        if (isHead && !shortcut) { TextRenderer.DrawText(g, e.Text, head, e.TextRectangle, Theme.Text, One); return; }
        if (isHead) { TextRenderer.DrawText(g, e.Text, e.TextFont, e.TextRectangle, Theme.Dim, One | TextFormatFlags.Right); return; }
        if (e.Text == "") return; // no key for this item: no empty cap
        if (!shortcut) { TextRenderer.DrawText(g, e.Text, e.TextFont, e.TextRectangle, e.Item.Enabled ? Theme.Text : Theme.Faint, One); return; }
        // key cap, right-aligned in the shortcut column
        using var kf = Theme.Semibold(11.5f, s);
        int tw = TextRenderer.MeasureText(e.Text, kf, Size.Empty, One).Width;
        int kw = Math.Max(tw + P(12), P(22)), kh = P(20);
        var box = new RectangleF(e.TextRectangle.Right - kw + 0.5f, e.TextRectangle.Y + (e.TextRectangle.Height - kh) / 2f + 0.5f, kw - 1, kh - 1);
        g.SmoothingMode = SmoothingMode.AntiAlias;
        Theme.Stroke(g, e.Item.Selected ? Theme.Dim : Theme.Edge, box, P(4));
        g.SmoothingMode = SmoothingMode.None;
        TextRenderer.DrawText(g, e.Text, kf, Rectangle.Round(box), e.Item.Selected ? Theme.Text : Theme.Dim, One | TextFormatFlags.HorizontalCenter);
    }
}
