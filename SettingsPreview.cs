using System.Drawing.Imaging;
using System.Runtime.InteropServices;

// --settingspreview <out.png> [scale] [advanced]: opens only the settings window with dummy settings and fake devices
// (no capture card, no renderer, nothing saved), off screen and without taking focus, saves a screenshot of it with the
// open dropdown lists next to it, and exits. Used to check the layout at 100 % and 150 % without starting the app.
static class SettingsPreview
{
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);

    public static void Run(string[] args)
    {
        string outPng = args[1];
        float scale = args.Length >= 3 && float.TryParse(args[2], System.Globalization.CultureInfo.InvariantCulture, out var f) ? f : 1f;
        Anim.Off = true; // transitions jump to their end state
        var cfg = new Settings { Auto = true, FrameGen = true, OutputRate = 90, Stats = true, Look = Looks.Faithful, FgBestQuality = args.Contains("advanced") };
        string[] devs = ["Game Capture HD60 S", "OBS Virtual Camera"];
        Fmt[] fmts = [new("a", "1920x1080 60 fps NV12"), new("b", "1920x1080 60 fps YUY2"), new("c", "1280x720 60 fps NV12")];
        AudioNames.Start(); while (!AudioNames.Ready) Thread.Sleep(5); // the screenshot shows the real lists
        var form = new SettingsForm(cfg, () => devs, () => fmts, (_, _) => { }, scale) { Preview = true };
        form.Location = new Point(-20000, -20000);
        form.Show();
        for (int i = 0; i < 20; i++) { Application.DoEvents(); Thread.Sleep(25); }

        using var win = new Bitmap(form.Width, form.Height, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(win))
        {
            IntPtr hdc = g.GetHdc();
            PrintWindow(form.Handle, hdc, 2); // PW_RENDERFULLCONTENT: works off screen
            g.ReleaseHdc(hdc);
        }
        var lists = form.OpenLists().ToList();
        var extras = Extras(cfg, scale).ToList(); // the right-click menu and the in-picture cards, in a third column
        int gap = (int)(24 * scale), lw = lists.Max(l => l.list.Width), ew = extras.Max(b => b.Width);
        int colH = Math.Max(lists.Sum(l => l.list.Height + gap), extras.Sum(b => b.Height + gap));
        using var sheet = new Bitmap(win.Width + gap + lw + gap + ew + gap, Math.Max(win.Height, colH + gap), PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(sheet))
        {
            g.Clear(Color.FromArgb(10, 10, 11));
            g.DrawImage(win, 0, 0);
            int y = gap / 2;
            foreach (var (_, bmp) in lists) { g.DrawImage(bmp, win.Width + gap, y); y += bmp.Height + gap; bmp.Dispose(); }
            y = gap / 2;
            using (var bg = new SolidBrush(Color.FromArgb(70, 84, 96))) // a mid-grey "picture" behind the cards, as on a game frame
                foreach (var bmp in extras) { if (bmp.Tag is "card") g.FillRectangle(bg, win.Width + gap + lw + gap, y, bmp.Width, bmp.Height); g.DrawImage(bmp, win.Width + gap + lw + gap, y); y += bmp.Height + gap; bmp.Dispose(); }
        }
        sheet.Save(outPng, ImageFormat.Png);
        File.WriteAllText(Path.ChangeExtension(outPng, ".txt"),
            $"scale {scale}\nwindow {form.Width}x{form.Height} client {form.ClientSize.Width}x{form.ClientSize.Height}\nfont {Theme.Regular(14, 1).Name} / {Theme.Semibold(14, 1).Name}\n" +
            $"needed logical {form.ClientSize.Width / scale:F0}x{form.ClientSize.Height / scale:F0}\n");
        form.Close();
    }

    // The menu and its Advanced submenu drawn without opening them (no popup, no focus), then a status and a stats card
    static IEnumerable<Bitmap> Extras(Settings cfg, float scale)
    {
        var menu = new AppMenu(cfg, () => scale, _ => true, (_, _) => { }, () => { });
        menu.Build();
        static Bitmap Snap(ToolStripDropDown d)
        {
            var size = d.GetPreferredSize(Size.Empty); d.Size = size;
            var b = new Bitmap(size.Width, size.Height);
            d.DrawToBitmap(b, new Rectangle(Point.Empty, size));
            return b;
        }
        menu.Strip.Items[1].Select(); // "Settings..." drawn as hovered
        yield return Snap(menu.Strip);
        var adv = menu.Strip.Items.OfType<ToolStripMenuItem>().First(i => i.Text == "Advanced");
        yield return Snap(adv.DropDown);
        menu.Strip.Dispose();
        var card = Renderer.OverlayImage("Choose your capture card\nPress F2 and pick it under Capture device.\nPress I for details.\nF2 settings  ·  right-click for the menu", scale, true); card.Tag = "card";
        yield return card;
        var stats = Renderer.OverlayImage("1920x1080   119.8 fps (capture 60)\nworst frame gap 9.1 ms\napp 1.2 ms (worst 2.0)   driver age 4.1 ms\nvsync off   scaling FSR 1 (mild sharpening)   looks Faithful+ 50%\naudio off", scale, false); stats.Tag = "card";
        yield return stats;
    }
}
