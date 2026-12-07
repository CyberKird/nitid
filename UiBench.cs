using System.Diagnostics;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

// --uibench: times the settings window and the menu with dummy data, off screen and without a capture card (no renderer,
// nothing saved). Prints one line per step to the console and exits.
static class UiBench
{
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);

    // --idletest: Renderer.Repaint (the idle presenter) on a hidden window with a small synthetic frame: it must wait for the
    // idle time, then present again for every scaler, before any frame (black) and after one, and not before the idle time.
    public static int IdleTest()
    {
        int fails = 0;
        void Check(string what, bool ok) { Console.WriteLine((ok ? "  [ok] " : "  [FAIL] ") + what); if (!ok) fails++; }
        using var form = new Form { ClientSize = new Size(640, 360), Opacity = 0, ShowInTaskbar = false };
        _ = form.Handle;
        using var r = new Renderer(form.Handle, 640, 360);
        r.Vsync = false;
        Check("no picture yet: Repaint shows black", r.Repaint(0));
        const int fw = 256, fh = 144;
        var frame = Marshal.AllocHGlobal(fw * fh * 3 / 2);
        try
        {
            unsafe { new Span<byte>((void*)frame, fw * fh * 3 / 2).Fill(128); }
            foreach (int scaler in new[] { 0, 1, 2, 3, 4 })
            {
                r.Scaler = scaler;
                lock (r.Gate) r.Draw(frame, fw, fw, fh, false);
                uint before = r.LastPresentCount;
                Check($"scaler {scaler}: not before the idle time", !r.Repaint(10_000));
                Thread.Sleep(30);
                bool did; lock (r.Gate) did = r.Repaint(20);
                Check($"scaler {scaler}: repaints after the idle time (present count {before} -> {r.LastPresentCount})", did && r.LastPresentCount > before);
                lock (r.Gate) Check($"scaler {scaler}: and then waits again", !r.Repaint(20));
            }
        }
        finally { Marshal.FreeHGlobal(frame); }
        Console.WriteLine(fails == 0 ? "idletest: all checks passed" : $"idletest: {fails} check(s) FAILED");
        return fails == 0 ? 0 : 1;
    }

    public static void Run()
    {
        var cfg = new Settings { Auto = true, FrameGen = true, OutputRate = 120 };
        string[] devs = ["Game Capture HD60 S"];
        Fmt[] fmts = [new("a", "1920x1080 60 fps NV12")];
        long t0 = Stopwatch.GetTimestamp();
        double Ms() => (Stopwatch.GetTimestamp() - t0) * 1000.0 / Stopwatch.Frequency;
        void Log(string what) { Console.WriteLine($"{what,-34} {Ms():F1} ms"); t0 = Stopwatch.GetTimestamp(); }

        _ = Theme.Bg; Log("theme/static init");
        AudioNames.Start(); while (!AudioNames.Ready) Thread.Sleep(1); Log("audio names (background job, waited)");
        var form = new SettingsForm(cfg, () => devs, () => fmts, (_, _) => { }, 1.5f) { Preview = true, HideOnClose = true };
        form.Location = new Point(40, 40); form.Opacity = 0; // invisible (alpha 0) but really painted
        Log("SettingsForm ctor");
        form.Prepare(); Log("Prepare (handle, layout, warm paint)");
        for (int round = 0; round < 4; round++)
        {
            Console.WriteLine("-- F2 " + round + (round == 0 ? " (first)" : ""));
            form.Reveal(); Log("Reveal (Show)");
            Application.DoEvents(); Log("message pump once");
            int spins = 0; while (!form.Painted && spins++ < 2000) { Application.DoEvents(); Thread.Sleep(0); }
            Log($"Show -> first real WM_PAINT done ({spins} spins)");
            form.Painted = false; form.Invalidate(true); spins = 0; while (!form.Painted && spins++ < 2000) { Application.DoEvents(); Thread.Sleep(0); }
            Log("repaint of the whole window");
            form.Close(); Log("Close (hide)");
        }
        File.WriteAllText(Path.Combine(Path.GetTempPath(), "nitid-uibench.json"), System.Text.Json.JsonSerializer.Serialize(cfg)); Log("settings write (temp file)");
        var menu = new AppMenu(cfg, () => 1.5f, _ => true, (_, _) => { }, () => { });
        Log("AppMenu ctor"); menu.Build(); Log("AppMenu.Build"); menu.Build(); Log("AppMenu.Build again");
    }
}
