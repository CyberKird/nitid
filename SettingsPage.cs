using System.Drawing.Drawing2D;

// One setting: short title (+ its preview key), a plain-language hint under it, and the control on the right.
// Hint = the selected option's description (dropdowns) followed by the fixed hint; the row reserves the height of its
// longest possible hint, so changing a choice never moves the rest of the window.
sealed class Row(string title, Control? editor, string hint = "", string key = "")
{
    public string Title = title, Hint = hint, Key = key;
    public Control? Editor = editor;
    public bool Advanced, Expander;
    public Rectangle Bounds;
    public bool Shown = true;
    public string HintNow() => Compose(Editor is DarkCombo c ? c.Detail : "");
    public string Compose(string detail) => detail == "" ? Hint : Hint == "" ? detail : detail + " " + Hint;
    public IEnumerable<string> AllHints() => Editor is DarkCombo c && c.Details.Any() ? c.Details.Select(Compose) : [Hint];
}

sealed record Section(string Title, int Column, Row[] Rows) { public Rectangle Card; public Point Head; }

// Paints the whole settings page (header, section headings, cards, row texts, key caps) in one pass; the editors are
// its only child controls. Repaints only when invalidated.
sealed class SettingsPage : Control
{
    public float S = 1;
    public string Heading = "Settings", Sub = "";
    public readonly List<Section> Sections = [];
    public bool ShowAdvanced;
    public Action? Relayout; // the expander changed the height
    Font fTitle = null!, fSub = null!, fHead = null!, fRow = null!, fHint = null!, fKey = null!;
    public Font EditorFont = null!, DetailFont = null!;

    const TextFormatFlags Flow = TextFormatFlags.WordBreak | TextFormatFlags.TextBoxControl | TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding;
    const TextFormatFlags One = TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding | TextFormatFlags.EndEllipsis;

    public SettingsPage()
    {
        SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw, true);
        BackColor = Theme.Bg;
    }

    int P(float v) => (int)Math.Round(v * S);
    public const int Columns = 3;
    int ColW => P(440);
    new int Margin => P(32);
    int Gap => P(24);
    public int FieldW => ColW - 2 * PadX;
    int PadX => P(18);
    int PadY => P(14);
    // Text sizes are asked for on every paint of every row: measured once per (text, font, width) until the fonts change
    static readonly Dictionary<(string, Font, int), int> measured = [];
    static int Measured(string s, Font f, int w, Func<int> measure)
    {
        var k = (s, f, w);
        if (!measured.TryGetValue(k, out int v)) measured[k] = v = measure();
        return v;
    }
    static int H(Font f) => Measured("Ag", f, -1, () => TextRenderer.MeasureText("Ag", f, Size.Empty, TextFormatFlags.NoPadding).Height);
    static int W(string s, Font f) => Measured(s, f, -2, () => TextRenderer.MeasureText(s, f, Size.Empty, TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix | TextFormatFlags.NoPadding).Width);
    static int HintH(string s, Font f, int w) => Measured(s, f, w, () => TextRenderer.MeasureText(s, f, new Size(w, int.MaxValue), Flow).Height);

    public void MakeFonts()
    {
        measured.Clear();
        foreach (var f in new[] { fTitle, fSub, fHead, fRow, fHint, fKey, EditorFont, DetailFont }) f?.Dispose();
        fTitle = Theme.Semibold(24, S); fSub = Theme.Regular(13, S); fHead = Theme.Semibold(15, S);
        fRow = Theme.Regular(14.5f, S); fHint = Theme.Regular(12.5f, S); fKey = Theme.Semibold(11, S);
        EditorFont = Theme.Regular(13.5f, S); DetailFont = Theme.Regular(12.5f, S);
    }

    // Switches sit to the right of their text; dropdowns and sliders get the full width under it, so long names fit
    static bool Stacked(Row r) => r.Editor is DarkCombo or Slider;
    Size EditorSize(Control c) => c switch
    {
        Toggle => new(P(44), P(24)),
        Slider => new(FieldW, P(28)),
        _ => new(FieldW, c.Height),
    };

    int TextW(Row r) => FieldW - (r.Editor == null || Stacked(r) ? 0 : EditorSize(r.Editor).Width + P(24));

    // Positions everything for the current scale and returns the page size
    public Size Arrange()
    {
        int top = Margin + H(fTitle) + P(4) + H(fSub) + P(24);
        int[] y = [top, top, top];
        foreach (var sec in Sections)
        {
            int col = sec.Column >= 0 ? sec.Column : Array.IndexOf(y, y.Min()); // -1: the shortest column so far (keeps the window short when Advanced opens)
            int x = Margin + col * (ColW + Gap), cy = y[col];
            sec.Head = new Point(x + P(2), cy);
            cy += H(fHead) + P(10);
            int cardTop = cy;
            cy += P(4);
            foreach (var r in sec.Rows)
            {
                r.Shown = !r.Advanced || ShowAdvanced;
                if (r.Editor != null) r.Editor.Visible = r.Shown;
                if (!r.Shown) continue;
                int textH;
                if (r.Expander) textH = H(fRow);
                else
                {
                    int hint = r.AllHints().Where(h => h != "").Select(h => HintH(h, fHint, TextW(r))).DefaultIfEmpty(0).Max();
                    textH = H(fRow) + (hint > 0 ? P(3) + hint : 0);
                }
                var es = r.Editor == null ? Size.Empty : EditorSize(r.Editor);
                int rh = 2 * (r.Expander ? P(11) : PadY) + (Stacked(r) ? textH + P(10) + es.Height : Math.Max(textH, es.Height));
                r.Bounds = new Rectangle(x, cy, ColW, rh);
                if (r.Editor != null)
                    r.Editor.Bounds = Stacked(r) ? new Rectangle(x + PadX, cy + rh - PadY - es.Height, es.Width, es.Height)
                        : new Rectangle(x + ColW - PadX - es.Width, cy + (rh - es.Height) / 2, es.Width, es.Height);
                cy += rh;
            }
            cy += P(4);
            sec.Card = new Rectangle(x, cardTop, ColW, cy - cardTop);
            y[col] = cy + P(24);
        }
        int w = 2 * Margin + Columns * ColW + (Columns - 1) * Gap;
        return new Size(w, y.Max() - P(24) + Margin);
    }

    protected override void OnPaint(PaintEventArgs e)
    {
        var g = e.Graphics;
        int lh = H(fTitle);
        TextRenderer.DrawText(g, Heading, fTitle, new Point(Margin, Margin), Theme.Text, Theme.Bg, One);
        TextRenderer.DrawText(g, Sub, fSub, new Point(Margin, Margin + lh + P(4)), Theme.Dim, Theme.Bg, One);
        foreach (var sec in Sections)
        {
            if (!e.ClipRectangle.IntersectsWith(Rectangle.Union(sec.Card, new Rectangle(sec.Head, new Size(1, 1))))) continue;
            TextRenderer.DrawText(g, sec.Title, fHead, sec.Head, Theme.Text, Theme.Bg, One);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            var card = new RectangleF(sec.Card.X + 0.5f, sec.Card.Y + 0.5f, sec.Card.Width - 1, sec.Card.Height - 1);
            Theme.Fill(g, Theme.Card, card, P(10));
            Theme.Stroke(g, Theme.Line, card, P(10));
            g.SmoothingMode = SmoothingMode.None;
            Row? prev = null;
            foreach (var r in sec.Rows)
            {
                if (!r.Shown) continue;
                if (prev != null) using (var pen = new Pen(Theme.Line)) g.DrawLine(pen, r.Bounds.X + PadX, r.Bounds.Y, r.Bounds.Right - PadX, r.Bounds.Y);
                prev = r;
                if (e.ClipRectangle.IntersectsWith(r.Bounds)) PaintRow(g, r);
            }
        }
    }

    // Hover tint of a clickable row: a soft rounded plate inside the card, faded in and out
    Color RowBack(Row r)
    {
        float t = tints.TryGetValue(r, out var tw) ? tw.Eased : 0;
        return t <= 0 ? Theme.Card : Theme.Mix(Theme.Card, Theme.Field, t * 0.75f);
    }

    void PaintRow(Graphics g, Row r)
    {
        int x = r.Bounds.X + PadX, tw = TextW(r);
        var back = RowBack(r);
        if (back != Theme.Card)
        {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            Theme.Fill(g, back, RectangleF.Inflate(r.Bounds, -P(5), -P(3)), P(7));
            g.SmoothingMode = SmoothingMode.None;
        }
        if (r.Expander)
        {
            int ey = r.Bounds.Y + (r.Bounds.Height - H(fRow)) / 2;
            string t = r.Title;
            var ec = back == Theme.Card ? Theme.Dim : Theme.Mix(Theme.Dim, Theme.Text, tints[r].Eased);
            TextRenderer.DrawText(g, t, fRow, new Point(x, ey), ec, back, One);
            float cx = x + W(t, fRow) + P(12), cy = ey + H(fRow) / 2f, a = P(4);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            using var pen = new Pen(ec, Math.Max(1.2f, 1.4f * S)) { StartCap = LineCap.Round, EndCap = LineCap.Round, LineJoin = LineJoin.Round };
            g.DrawLines(pen, ShowAdvanced
                ? [new PointF(cx - a, cy - a / 2), new PointF(cx, cy + a / 2), new PointF(cx + a, cy - a / 2)]
                : [new PointF(cx - a / 2, cy - a), new PointF(cx + a / 2, cy), new PointF(cx - a / 2, cy + a)]);
            g.SmoothingMode = SmoothingMode.None;
            return;
        }
        bool enabled = r.Editor?.Enabled ?? true;
        string hint = r.HintNow();
        int th = H(fRow);
        int block = th + (hint == "" ? 0 : P(3) + HintH(hint, fHint, tw));
        int y = r.Bounds.Y + PadY + (Stacked(r) || r.Editor == null ? 0 : Math.Max(0, (EditorSize(r.Editor).Height - block) / 2));
        int titleW = Math.Min(W(r.Title, fRow), tw);
        TextRenderer.DrawText(g, r.Title, fRow, new Rectangle(x, y, titleW, th), enabled ? Theme.Text : Theme.Faint, back, One);
        if (r.Key != "") KeyCap(g, r.Key, x + titleW + P(8), y + th / 2, back);
        if (hint != "") TextRenderer.DrawText(g, hint, fHint, new Rectangle(x, y + th + P(3), tw, HintH(hint, fHint, tw)), enabled ? Theme.Dim : Theme.Faint, back, Flow);
    }

    // Small outlined key cap: the preview's keyboard shortcut for this setting
    void KeyCap(Graphics g, string key, int x, int cy, Color back)
    {
        int kw = Math.Max(W(key, fKey) + P(10), P(20)), kh = H(fKey) + P(4);
        var r = new RectangleF(x + 0.5f, cy - kh / 2f + 0.5f, kw - 1, kh - 1);
        g.SmoothingMode = SmoothingMode.AntiAlias;
        Theme.Stroke(g, Theme.Edge, r, P(4));
        g.SmoothingMode = SmoothingMode.None;
        TextRenderer.DrawText(g, key, fKey, Rectangle.Round(r), Theme.Dim, back, One | TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter);
    }

    Row? Hit(Point p) => Sections.SelectMany(s => s.Rows).FirstOrDefault(r => r.Shown && r.Bounds.Contains(p));
    static bool Clickable(Row? r) => r != null && (r.Expander || r.Editor is Toggle { Enabled: true });

    readonly Dictionary<Row, Tween> tints = [];
    Row? hot;
    // Only rows a click acts on (switch rows, the expander) light up; the switch itself gets the same hover
    void SetHot(Row? r)
    {
        if (!Clickable(r)) r = null;
        if (r == hot) return;
        if (hot != null) { tints[hot].To(0); (hot.Editor as Toggle)?.Hot(false); }
        hot = r;
        if (r == null) return;
        if (!tints.TryGetValue(r, out var t)) { var row = r; tints[r] = t = new Tween(() => Invalidate(row.Bounds, true), 120); }
        t.To(1); (r.Editor as Toggle)?.Hot(true);
    }
    void HotFromCursor() => SetHot(IsHandleCreated ? Hit(PointToClient(Cursor.Position)) : null);
    protected override void OnControlAdded(ControlEventArgs e)
    {
        e.Control!.MouseEnter += (_, _) => HotFromCursor();
        e.Control.MouseLeave += (_, _) => HotFromCursor();
        base.OnControlAdded(e);
    }
    protected override void OnMouseLeave(EventArgs e) { HotFromCursor(); base.OnMouseLeave(e); }

    protected override void OnMouseMove(MouseEventArgs e)
    {
        var r = Hit(e.Location);
        Cursor = Clickable(r) ? Cursors.Hand : Cursors.Default;
        SetHot(r);
        base.OnMouseMove(e);
    }
    // Clicking anywhere on a switch row flips the switch; clicking the expander shows or hides the advanced rows
    protected override void OnMouseClick(MouseEventArgs e)
    {
        var r = Hit(e.Location);
        if (r?.Expander == true) { ShowAdvanced = !ShowAdvanced; SetHot(null); Relayout?.Invoke(); Invalidate(); HotFromCursor(); }
        else if (r?.Editor is Toggle { Enabled: true } t) { t.Focus(); t.Checked = !t.Checked; }
        base.OnMouseClick(e);
    }
    protected override void OnMouseDown(MouseEventArgs e) { Focus(); base.OnMouseDown(e); }

    protected override void Dispose(bool disposing)
    {
        if (disposing) foreach (var f in new[] { fTitle, fSub, fHead, fRow, fHint, fKey, EditorFont, DetailFont }) f?.Dispose();
        base.Dispose(disposing);
    }
}
