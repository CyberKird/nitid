using System.Globalization;

// Frame generation masks (M): rectangles where no in-between frame is made, the nearest real frame is shown instead (minimap,
// subtitles, HUD text). Generated frames smear fixed overlays during fast camera moves; there they update at the game's 30 fps,
// which is what they really do. The automatic "Steady HUD" guessed such areas and was disliked live; a mask drawn once is exact.
// Editing: M on the preview, drag with the left button to add (up to 8), right-click a rectangle to remove it, M or Escape to
// finish. Saved as fractions of the picture in Settings.FgMasks ("x,y,w,h;...").
static class MaskEditor
{
    public const int Max = 8;
    public static bool Editing { get; private set; }
    public static string? Hint => Editing ? $"Frame generation masks: drag to add, right-click one to remove, M or Esc to finish ({Rects.Count}/{Max})" : null;

    static readonly List<RectangleF> Rects = new();
    static Point? start; static RectangleF? drag;
    static Form? form; static Settings? cfg; static Renderer? renderer; static Action? changed;
    static ContextMenuStrip? menu;

    // the renderer's mask list for the current settings (fractions, 4 floats per rectangle)
    public static float[] Active(Settings c) => c.FgMasksOn ? Flatten(Parse(c.FgMasks)) : [];

    public static void Toggle(Form f, Settings c, Renderer r, Action onChange)
    {
        if (form == null)
        {
            f.MouseDown += Down; f.MouseMove += Move; f.MouseUp += Up;
        }
        form = f; cfg = c; renderer = r; changed = onChange;
        Editing = !Editing;
        if (Editing)
        {
            Rects.Clear(); Rects.AddRange(Parse(c.FgMasks));
            menu = f.ContextMenuStrip; f.ContextMenuStrip = null; // right-click removes a mask while editing
            Cursor.Show();
        }
        else
        {
            f.ContextMenuStrip = menu;
            start = null; drag = null;
            c.FgMasks = Format(Rects); c.Save();
        }
        Push();
    }

    static void Push()
    {
        if (renderer == null || cfg == null) return;
        var shown = new List<RectangleF>(Rects); if (drag is { } d) shown.Add(d);
        renderer.MaskEdit = Editing ? Flatten(shown) : null;
        renderer.Masks = Editing ? Flatten(cfg.FgMasksOn ? Rects : []) : Active(cfg);
        changed?.Invoke();
    }

    static RectangleF Frac(Point a, Point b)
    {
        var s = form!.ClientSize;
        float x0 = Math.Clamp(Math.Min(a.X, b.X) / (float)s.Width, 0, 1), y0 = Math.Clamp(Math.Min(a.Y, b.Y) / (float)s.Height, 0, 1);
        float x1 = Math.Clamp(Math.Max(a.X, b.X) / (float)s.Width, 0, 1), y1 = Math.Clamp(Math.Max(a.Y, b.Y) / (float)s.Height, 0, 1);
        return new RectangleF(x0, y0, x1 - x0, y1 - y0);
    }

    static void Down(object? s, MouseEventArgs e)
    {
        if (!Editing || form == null) return;
        if (e.Button == MouseButtons.Left && Rects.Count < Max) start = e.Location;
        else if (e.Button == MouseButtons.Right)
        {
            var c = form.ClientSize; var p = new PointF(e.X / (float)c.Width, e.Y / (float)c.Height);
            int i = Rects.FindLastIndex(r => r.Contains(p));
            if (i >= 0) { Rects.RemoveAt(i); Push(); }
        }
    }

    static void Move(object? s, MouseEventArgs e)
    {
        if (!Editing || start is not { } a) return;
        drag = Frac(a, e.Location); Push();
    }

    static void Up(object? s, MouseEventArgs e)
    {
        if (!Editing || start is not { } a || e.Button != MouseButtons.Left) return;
        var r = Frac(a, e.Location);
        start = null; drag = null;
        if (r.Width > 0.01f && r.Height > 0.01f && Rects.Count < Max) Rects.Add(r); // a click is not a mask
        Push();
    }

    public static List<RectangleF> Parse(string s)
    {
        var l = new List<RectangleF>();
        foreach (var part in (s ?? "").Split(';', StringSplitOptions.RemoveEmptyEntries))
        {
            var v = part.Split(',');
            if (v.Length != 4) continue;
            var f = new float[4]; bool ok = true;
            for (int i = 0; i < 4; i++) ok &= float.TryParse(v[i], NumberStyles.Float, CultureInfo.InvariantCulture, out f[i]);
            if (ok && f[2] > 0 && f[3] > 0 && l.Count < Max) l.Add(new RectangleF(Math.Clamp(f[0], 0, 1), Math.Clamp(f[1], 0, 1), Math.Min(f[2], 1), Math.Min(f[3], 1)));
        }
        return l;
    }

    static string Format(List<RectangleF> l) =>
        string.Join(";", l.Select(r => string.Join(",", new[] { r.X, r.Y, r.Width, r.Height }.Select(v => v.ToString("0.####", CultureInfo.InvariantCulture)))));

    static float[] Flatten(List<RectangleF> l) => l.SelectMany(r => new[] { r.X, r.Y, r.Right, r.Bottom }).ToArray();
}
