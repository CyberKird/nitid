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
        var cfg = new Settings { Auto = true, FrameGen = true, OutputRate = 90, Stats = true, Look = Looks.Faithful, FgBestQuality = args.Contains("advanced") };
        string[] devs = ["Game Capture HD60 S", "OBS Virtual Camera"];
        Fmt[] fmts = [new("a", "1920x1080 60 fps NV12"), new("b", "1920x1080 60 fps YUY2"), new("c", "1280x720 60 fps NV12")];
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
        int gap = (int)(24 * scale), lw = lists.Max(l => l.list.Width);
        int colH = lists.Sum(l => l.list.Height + gap);
        using var sheet = new Bitmap(win.Width + gap + lw + gap, Math.Max(win.Height, colH + gap), PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(sheet))
        {
            g.Clear(Color.FromArgb(10, 10, 11));
            g.DrawImage(win, 0, 0);
            int y = gap / 2;
            foreach (var (_, bmp) in lists) { g.DrawImage(bmp, win.Width + gap, y); y += bmp.Height + gap; bmp.Dispose(); }
        }
        sheet.Save(outPng, ImageFormat.Png);
        File.WriteAllText(Path.ChangeExtension(outPng, ".txt"),
            $"scale {scale}\nwindow {form.Width}x{form.Height} client {form.ClientSize.Width}x{form.ClientSize.Height}\nfont {Theme.Regular(14, 1).Name} / {Theme.Semibold(14, 1).Name}\n" +
            $"needed logical {form.ClientSize.Width / scale:F0}x{form.ClientSize.Height / scale:F0}\n");
        form.Close();
    }
}
