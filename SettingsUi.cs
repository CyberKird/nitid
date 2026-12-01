using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.Runtime.InteropServices;

// Building blocks of the settings window and the menu: monochrome dark theme, owner-drawn toggle, dropdown, slider and
// button. Everything paints only when something changes; short hover/press/slide transitions run on one shared UI timer
// (Anim) that stops itself as soon as nothing moves, so an idle window costs nothing.
static class Theme
{
    public static Color Mix(Color a, Color b, float t)
    {
        t = Math.Clamp(t, 0f, 1f);
        return Color.FromArgb((int)(a.A + (b.A - a.A) * t), (int)(a.R + (b.R - a.R) * t), (int)(a.G + (b.G - a.G) * t), (int)(a.B + (b.B - a.B) * t));
    }
    // Rounded corners and a theme-coloured border for a popup or window (Windows 11; older builds ignore it)
    public static void RoundCorners(IntPtr hwnd, bool small = false)
    {
        int pref = small ? 3 : 2, border = Edge.R | Edge.G << 8 | Edge.B << 16;
        DwmSetWindowAttribute(hwnd, 33, ref pref, 4);
        DwmSetWindowAttribute(hwnd, 34, ref border, 4);
    }
    public static readonly Color Bg = Color.FromArgb(22, 22, 24), Card = Color.FromArgb(30, 30, 33), Line = Color.FromArgb(44, 44, 48),
        Field = Color.FromArgb(40, 40, 44), FieldHi = Color.FromArgb(52, 52, 57), Edge = Color.FromArgb(62, 62, 68),
        Text = Color.FromArgb(236, 236, 238), Dim = Color.FromArgb(146, 146, 152), Faint = Color.FromArgb(98, 98, 104),
        On = Color.FromArgb(232, 232, 235), Knob = Color.FromArgb(24, 24, 26);

    static string? text, semi;
    static bool Has(string family) { try { using var f = new FontFamily(family); return true; } catch { return false; } }
    static string TextFamily => text ??= Has("Segoe UI Variable Text") ? "Segoe UI Variable Text" : "Segoe UI";
    static string SemiFamily => semi ??= Has("Segoe UI Variable Text Semibold") ? "Segoe UI Variable Text Semibold" : Has("Segoe UI Semibold") ? "Segoe UI Semibold" : TextFamily;
    // Pixel-sized fonts: the window does its own DPI scaling, so text and boxes always grow together
    public static Font Regular(float px, float s) => new(TextFamily, px * s, FontStyle.Regular, GraphicsUnit.Pixel);
    public static Font Semibold(float px, float s) => new(SemiFamily, px * s, SemiFamily == TextFamily ? FontStyle.Bold : FontStyle.Regular, GraphicsUnit.Pixel);

    public const TextFormatFlags Wrap = TextFormatFlags.WordBreak | TextFormatFlags.TextBoxControl | TextFormatFlags.NoPrefix;
    public const TextFormatFlags Line1 = TextFormatFlags.SingleLine | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix | TextFormatFlags.VerticalCenter;

    public static GraphicsPath Round(RectangleF r, float rad)
    {
        var p = new GraphicsPath();
        float d = Math.Min(rad * 2, Math.Min(r.Width, r.Height));
        if (d <= 0) { p.AddRectangle(r); return p; }
        p.AddArc(r.X, r.Y, d, d, 180, 90); p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
        p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90); p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
        p.CloseFigure();
        return p;
    }
    public static void Fill(Graphics g, Color c, RectangleF r, float rad) { using var p = Round(r, rad); using var b = new SolidBrush(c); g.FillPath(b, p); }
    public static void Stroke(Graphics g, Color c, RectangleF r, float rad, float w = 1) { using var p = Round(r, rad); using var pen = new Pen(c, w); g.DrawPath(pen, p); }

    [DllImport("dwmapi.dll")] static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int value, int size);
    [DllImport("uxtheme.dll", CharSet = CharSet.Unicode)] static extern int SetWindowTheme(IntPtr hwnd, string? app, string? idList);
    // Dark title bar in the window's own colour (Windows 11; older builds ignore the attributes)
    public static void DarkTitle(IntPtr hwnd)
    {
        int on = 1, caption = Bg.R | Bg.G << 8 | Bg.B << 16, border = Line.R | Line.G << 8 | Line.B << 16;
        DwmSetWindowAttribute(hwnd, 20, ref on, 4);
        DwmSetWindowAttribute(hwnd, 35, ref caption, 4);
        DwmSetWindowAttribute(hwnd, 34, ref border, 4);
    }
    public static void DarkScrollbars(IntPtr hwnd) => SetWindowTheme(hwnd, "DarkMode_Explorer", null);
}

// One WinForms timer (UI thread only, ~60 Hz) shared by every transition; it runs only while something is moving
static class Anim
{
    static readonly List<Func<bool>> jobs = [];
    static System.Windows.Forms.Timer? timer;
    public static bool Off; // --settingspreview: jump straight to the end state
    public static void Add(Func<bool> step)
    {
        if (jobs.Contains(step)) return;
        jobs.Add(step);
        if (timer == null) { timer = new() { Interval = 15 }; timer.Tick += (_, _) => Tick(); }
        timer.Start();
    }
    static void Tick()
    {
        for (int i = jobs.Count - 1; i >= 0; i--) if (!jobs[i]()) jobs.RemoveAt(i);
        if (jobs.Count == 0) timer!.Stop();
    }
}

// A value that glides to its target in `ms` (linear in time, eased when read), calling `changed` each step
sealed class Tween
{
    readonly Action changed;
    readonly float ms;
    readonly Func<bool> step;
    float target;
    long last;
    bool running;
    public float Value { get; private set; }
    public float Eased => Value * Value * (3 - 2 * Value);
    public Tween(Action changed, float ms = 120) { this.changed = changed; this.ms = ms; step = Step; }
    public void Set(float v) { Value = target = v; running = false; }
    public void To(float v)
    {
        target = v;
        if (Anim.Off) { Value = v; changed(); return; }
        if (running || Value == v) return;
        running = true; last = System.Diagnostics.Stopwatch.GetTimestamp();
        Anim.Add(step);
    }
    bool Step()
    {
        long now = System.Diagnostics.Stopwatch.GetTimestamp();
        float d = (now - last) * 1000f / System.Diagnostics.Stopwatch.Frequency / ms; last = now;
        Value = target > Value ? Math.Min(target, Value + d) : Math.Max(target, Value - d);
        changed();
        running = Value != target;
        return running;
    }
}

// Monochrome on/off switch. Space toggles it; the row around it is clickable too (SettingsPage). The knob slides.
sealed class Toggle : Control
{
    bool on;
    public float S = 1;
    public event EventHandler? CheckedChanged;
    readonly Tween pos, hot;
    public bool Checked { get => on; set { if (on == value) return; on = value; if (IsHandleCreated && Visible) pos.To(on ? 1 : 0); else pos.Set(on ? 1 : 0); Invalidate(); CheckedChanged?.Invoke(this, EventArgs.Empty); } }
    public Toggle()
    {
        SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.Selectable | ControlStyles.SupportsTransparentBackColor, true);
        BackColor = Color.Transparent; Cursor = Cursors.Hand; TabStop = true; // transparent: the row's hover tint shows behind it
        pos = new(Invalidate, 140); hot = new(Invalidate, 110);
    }
    public void Hot(bool h) => hot.To(h ? 1 : 0); // the page reports hovering the whole row
    protected override void OnClick(EventArgs e) { Focus(); Checked = !Checked; base.OnClick(e); }
    protected override void OnKeyDown(KeyEventArgs e) { if (e.KeyCode == Keys.Space) { Checked = !Checked; e.Handled = true; } base.OnKeyDown(e); }
    protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
    protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
    protected override void OnEnabledChanged(EventArgs e) { Invalidate(); base.OnEnabledChanged(e); }
    protected override void OnPaint(PaintEventArgs e)
    {
        var g = e.Graphics; g.SmoothingMode = SmoothingMode.AntiAlias;
        float h = Height - 4 * S, w = Width - 4 * S, t = pos.Eased, hv = hot.Eased;
        var r = new RectangleF(2 * S, 2 * S, w, h);
        Color offFill = Theme.Mix(Theme.Field, Theme.FieldHi, hv), onFill = Enabled ? Theme.Mix(Theme.On, Color.White, hv * 0.6f) : Theme.Faint;
        Theme.Fill(g, Theme.Mix(offFill, onFill, t), r, h / 2);
        if (t < 1) Theme.Stroke(g, Theme.Mix(Theme.Mix(Theme.Edge, Theme.Dim, hv * 0.5f), onFill, t), r, h / 2, Math.Max(1, S));
        float k = h - 8 * S, x = r.X + 4 * S + (r.Width - 8 * S - k) * t;
        using (var b = new SolidBrush(Theme.Mix(Enabled ? Theme.Mix(Theme.Dim, Theme.Text, hv * 0.5f) : Theme.Faint, Theme.Knob, t))) g.FillEllipse(b, x, r.Y + 4 * S, k, k);
        if (Focused && ShowFocusCues) Theme.Stroke(g, Theme.Dim, new RectangleF(0.5f, 0.5f, Width - 1, Height - 1), Height / 2f);
    }
}

record Opt(string Title, string Detail = "")
{
    public override string ToString() => Title;
    // "Name (what it does)" -> Opt("Name", "What it does")
    public static Opt Split(string s)
    {
        int i = s.IndexOf(" ("); if (i < 0 || !s.EndsWith(')')) return new(s);
        string d = s[(i + 2)..^1];
        return new(s[..i], char.ToUpper(d[0]) + d[1..] + (d.EndsWith('.') ? "" : "."));
    }
}

// Dark dropdown: the closed box shows the short title, the open list shows title + a dimmer description per item, sized so
// nothing is cut. The mouse wheel scrolls the page instead of silently changing the value.
sealed class DarkCombo : ComboBox
{
    public float S = 1;
    public Font? DetailFont;
    public DarkCombo()
    {
        DropDownStyle = ComboBoxStyle.DropDownList; FlatStyle = FlatStyle.Flat; DrawMode = DrawMode.OwnerDrawVariable;
        BackColor = Theme.Field; ForeColor = Theme.Text; IntegralHeight = false;
        hot = new(Invalidate, 110);
    }
    public int EntryHeight(int i) => ItemH(Items[i]);
    public string Detail => SelectedItem is Opt o ? o.Detail : "";
    public IEnumerable<string> Details => Items.OfType<Opt>().Select(o => o.Detail).Where(d => d != "");

    int Pad => (int)(10 * S);
    int LineH(Font f) => TextRenderer.MeasureText("Ag", f, Size.Empty, TextFormatFlags.NoPadding).Height;
    int ItemH(object? it) => it is Opt { Detail: not "" } ? Pad + LineH(Font) + (int)(2 * S) + LineH(DetailFont ?? Font) + Pad : (int)(12 * S) + LineH(Font) + (int)(12 * S);

    // Sizes the box and its open list to the current items and fonts (call after filling or rescaling)
    public void Fit(int width)
    {
        Width = width; ItemHeight = Math.Max(1, (int)(30 * S) - 6);
        int w = width, h = 2;
        foreach (var it in Items)
        {
            int tw = TextRenderer.MeasureText(it?.ToString(), Font).Width;
            if (it is Opt { Detail: not "" } o) tw = Math.Max(tw, TextRenderer.MeasureText(o.Detail, DetailFont ?? Font).Width);
            w = Math.Max(w, tw + 2 * Pad + (int)(8 * S)); h += ItemH(it);
        }
        DropDownWidth = Math.Min(w, (int)(760 * S));
        DropDownHeight = Math.Max(h, ItemHeight);
    }

    protected override void OnMeasureItem(MeasureItemEventArgs e)
    {
        if (e.Index >= 0 && e.Index < Items.Count) e.ItemHeight = ItemH(Items[e.Index]);
        base.OnMeasureItem(e);
    }
    protected override void OnDrawItem(DrawItemEventArgs e)
    {
        if ((e.State & DrawItemState.ComboBoxEdit) != 0 || e.Index < 0) { PaintFace(e.Graphics); return; } // the system redraws the face outside WM_PAINT too (keyboard, focus): same face, clipped to its box
        DrawEntry(e.Graphics, e.Bounds, Items[e.Index], (e.State & DrawItemState.Selected) != 0);
    }
    // One entry of the open list (also used by the preview to show the open list in the screenshot)
    public void DrawEntry(Graphics g, Rectangle r, object? it, bool hot)
    {
        using (var b = new SolidBrush(hot ? Theme.FieldHi : Theme.Card)) g.FillRectangle(b, r);
        bool cur = SelectedItem == it;
        var tr = new Rectangle(r.X + Pad, r.Y, r.Width - 2 * Pad, r.Height);
        if (it is Opt { Detail: not "" } o)
        {
            int lh = LineH(Font);
            TextRenderer.DrawText(g, o.Title, Font, new Rectangle(tr.X, r.Y + Pad, tr.Width, lh), Theme.Text, Theme.Line1);
            TextRenderer.DrawText(g, o.Detail, DetailFont ?? Font, new Rectangle(tr.X, r.Y + Pad + lh + (int)(2 * S), tr.Width, LineH(DetailFont ?? Font)), Theme.Dim, Theme.Line1);
        }
        else TextRenderer.DrawText(g, it?.ToString(), Font, tr, Theme.Text, Theme.Line1);
        if (cur) using (var b = new SolidBrush(Theme.On)) g.FillRectangle(b, r.X, r.Y + (int)(8 * S), Math.Max(2, (int)(2 * S)), r.Height - (int)(16 * S));
    }
    void FaceText(Graphics g, Rectangle r, Color back)
    {
        var tr = new Rectangle(Pad, 0, Width - Pad - (int)(30 * S), Height);
        TextRenderer.DrawText(g, SelectedItem?.ToString() ?? "", Font, tr, Enabled ? Theme.Text : Theme.Faint, back, Theme.Line1);
    }
    // The whole closed face (box, text, chevron), drawn into an off-screen buffer and copied once: no flash of the system face
    void PaintFace(Graphics target)
    {
        var r = ClientRectangle;
        if (r.Width <= 0 || r.Height <= 0) return;
        using var buf = BufferedGraphicsManager.Current.Allocate(target, r);
        var g = buf.Graphics;
        g.Clear(Theme.Card);
        g.SmoothingMode = SmoothingMode.AntiAlias;
        var box = new RectangleF(0.5f, 0.5f, r.Width - 1, r.Height - 1);
        float hv = Enabled ? hot.Eased : 0;
        var fill = Theme.Mix(Theme.Field, Theme.FieldHi, hv * 0.6f);
        Theme.Fill(g, fill, box, 6 * S);
        Theme.Stroke(g, Focused || DroppedDown ? Theme.Dim : Theme.Mix(Theme.Edge, Theme.Dim, hv * 0.7f), box, 6 * S);
        g.SmoothingMode = SmoothingMode.None;
        FaceText(g, r, fill);
        g.SmoothingMode = SmoothingMode.AntiAlias;
        float cx = r.Width - 16 * S, cy = r.Height / 2f, a = 4 * S;
        using (var pen = new Pen(Enabled ? Theme.Mix(Theme.Dim, Theme.Text, hv) : Theme.Faint, Math.Max(1.2f, 1.4f * S)) { StartCap = LineCap.Round, EndCap = LineCap.Round, LineJoin = LineJoin.Round })
            g.DrawLines(pen, [new PointF(cx - a, cy - a / 2), new PointF(cx, cy + a / 2), new PointF(cx + a, cy - a / 2)]);
        buf.Render(target);
    }
    [StructLayout(LayoutKind.Sequential)] struct PaintStruct { public IntPtr hdc; public int erase; public int l, t, r, b; public int restore, incUpdate; [MarshalAs(UnmanagedType.ByValArray, SizeConst = 32)] public byte[] reserved; }
    [DllImport("user32.dll")] static extern IntPtr BeginPaint(IntPtr hwnd, out PaintStruct ps);
    [DllImport("user32.dll")] static extern bool EndPaint(IntPtr hwnd, ref PaintStruct ps);
    protected override void WndProc(ref Message m)
    {
        if (m.Msg == 0x0014) { m.Result = 1; return; } // WM_ERASEBKGND: the face covers everything
        if (m.Msg == 0x000F && IsHandleCreated) // WM_PAINT: only our face, never the system one underneath
        {
            if (m.WParam != IntPtr.Zero) { using var g = Graphics.FromHdc(m.WParam); PaintFace(g); return; }
            var hdc = BeginPaint(Handle, out var ps);
            try { using var g = Graphics.FromHdc(hdc); PaintFace(g); } finally { EndPaint(Handle, ref ps); }
            return;
        }
        base.WndProc(ref m);
    }
    readonly Tween hot;
    protected override void OnMouseEnter(EventArgs e) { hot.To(1); base.OnMouseEnter(e); }
    protected override void OnMouseLeave(EventArgs e) { hot.To(0); base.OnMouseLeave(e); }
    protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
    protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
    protected override void OnDropDownClosed(EventArgs e) { Invalidate(); base.OnDropDownClosed(e); }
    protected override void OnMouseWheel(MouseEventArgs e)
    {
        if (DroppedDown) { base.OnMouseWheel(e); return; }
        if (e is HandledMouseEventArgs h) h.Handled = true;
        for (var p = Parent; p != null; p = p.Parent)
            if (p is ScrollableControl { AutoScroll: true } sc) { sc.AutoScrollPosition = new Point(0, Math.Max(0, -sc.AutoScrollPosition.Y - e.Delta)); break; }
    }
}

// Flat slider with the value written next to it. Arrow keys step it; the wheel is left to the page.
sealed class Slider : Control
{
    int val;
    public int Min, Max = 100, Step = 1;
    public float S = 1;
    public Func<int, string> Format = v => v.ToString();
    public bool FromZero; // fill from 0 (for -100..+100) instead of from the left end
    public event EventHandler? ValueChanged;
    public int Value { get => val; set { int v = Math.Clamp((int)Math.Round((double)value / Step) * Step, Min, Max); if (v == val) return; val = v; Invalidate(); ValueChanged?.Invoke(this, EventArgs.Empty); } }
    public Slider()
    {
        SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.Selectable | ControlStyles.SupportsTransparentBackColor, true);
        BackColor = Theme.Card; TabStop = true; Cursor = Cursors.Hand;
        hot = new(Invalidate, 110);
    }
    readonly Tween hot; // the knob grows a little under the mouse and while dragging
    protected override void OnMouseEnter(EventArgs e) { hot.To(1); base.OnMouseEnter(e); }
    protected override void OnMouseLeave(EventArgs e) { if (!Capture) hot.To(0); base.OnMouseLeave(e); }
    int LabelW => (int)(64 * S);
    RectangleF Track => new(8 * S, Height / 2f - 2 * S, Width - LabelW - 16 * S, 4 * S);
    float X(int v) { var t = Track; return t.X + (float)(v - Min) / Math.Max(1, Max - Min) * t.Width; }
    void SetFrom(int x) { var t = Track; Value = Min + (int)Math.Round((x - t.X) / Math.Max(1, t.Width) * (Max - Min)); }
    protected override void OnMouseDown(MouseEventArgs e) { Focus(); Capture = true; SetFrom(e.X); base.OnMouseDown(e); }
    protected override void OnMouseMove(MouseEventArgs e) { if (Capture && e.Button == MouseButtons.Left) SetFrom(e.X); base.OnMouseMove(e); }
    protected override void OnMouseUp(MouseEventArgs e) { Capture = false; if (!ClientRectangle.Contains(e.Location)) hot.To(0); base.OnMouseUp(e); }
    protected override bool IsInputKey(Keys k) => k is Keys.Left or Keys.Right or Keys.Up or Keys.Down || base.IsInputKey(k);
    protected override void OnKeyDown(KeyEventArgs e)
    {
        if (e.KeyCode is Keys.Left or Keys.Down) Value -= Step; else if (e.KeyCode is Keys.Right or Keys.Up) Value += Step;
        else if (e.KeyCode == Keys.Home) Value = Min; else if (e.KeyCode == Keys.End) Value = Max;
        base.OnKeyDown(e);
    }
    protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
    protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
    protected override void OnPaint(PaintEventArgs e)
    {
        var g = e.Graphics; g.SmoothingMode = SmoothingMode.AntiAlias;
        var t = Track;
        Theme.Fill(g, Theme.Field, t, t.Height / 2);
        float a = FromZero ? X(Math.Clamp(0, Min, Max)) : t.X, b = X(val);
        Theme.Fill(g, Theme.On, RectangleF.FromLTRB(Math.Min(a, b), t.Y, Math.Max(a, b), t.Bottom), t.Height / 2);
        if (FromZero) using (var p = new Pen(Theme.Faint, Math.Max(1, S))) g.DrawLine(p, a, t.Y - 4 * S, a, t.Bottom + 4 * S);
        float k = (14 + 3 * hot.Eased) * S;
        using (var br = new SolidBrush(Theme.Mix(Theme.On, Color.White, hot.Eased * 0.6f))) g.FillEllipse(br, b - k / 2, Height / 2f - k / 2, k, k);
        if (Focused && ShowFocusCues) using (var p = new Pen(Theme.Dim, Math.Max(1, S))) g.DrawEllipse(p, b - k / 2 - 3 * S, Height / 2f - k / 2 - 3 * S, k + 6 * S, k + 6 * S);
        TextRenderer.DrawText(g, Format(val), Font, new Rectangle(Width - LabelW, 0, LabelW, Height), Theme.Text, Theme.Line1 | TextFormatFlags.Right);
    }
}

// Quiet flat button: fades to light on hover, dims a little while pressed
sealed class FlatButton : Control
{
    readonly Tween hot, down;
    public float S = 1;
    public FlatButton()
    {
        SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.Selectable | ControlStyles.SupportsTransparentBackColor, true);
        BackColor = Theme.Bg; Cursor = Cursors.Hand; TabStop = true;
        hot = new(Invalidate, 130); down = new(Invalidate, 70);
    }
    protected override void OnMouseEnter(EventArgs e) { hot.To(1); base.OnMouseEnter(e); }
    protected override void OnMouseLeave(EventArgs e) { hot.To(0); down.To(0); base.OnMouseLeave(e); }
    protected override void OnMouseDown(MouseEventArgs e) { down.To(1); base.OnMouseDown(e); }
    protected override void OnMouseUp(MouseEventArgs e) { down.To(0); base.OnMouseUp(e); }
    protected override void OnGotFocus(EventArgs e) { Invalidate(); base.OnGotFocus(e); }
    protected override void OnLostFocus(EventArgs e) { Invalidate(); base.OnLostFocus(e); }
    protected override void OnKeyDown(KeyEventArgs e) { if (e.KeyCode is Keys.Space or Keys.Enter) OnClick(EventArgs.Empty); base.OnKeyDown(e); }
    protected override void OnPaint(PaintEventArgs e)
    {
        var g = e.Graphics; g.SmoothingMode = SmoothingMode.AntiAlias;
        var r = new RectangleF(0.5f, 0.5f, Width - 1, Height - 1);
        float h = hot.Eased;
        Theme.Fill(g, Theme.Mix(Theme.Mix(Theme.FieldHi, Theme.On, h), Theme.Dim, down.Eased * 0.5f), r, 6 * S);
        if (Focused && ShowFocusCues) Theme.Stroke(g, Theme.Dim, r, 6 * S);
        TextRenderer.DrawText(g, Text, Font, ClientRectangle, Theme.Mix(Theme.Text, Theme.Knob, h), Theme.Line1 | TextFormatFlags.HorizontalCenter);
    }
}
