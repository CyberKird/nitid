using System.Diagnostics;
using System.Text;

// --gpucheck [--nobox] [--gpu <name>]: what a new PC needs to know before the first game. Opens no capture device and no visible
// window. Finds the graphics card (any maker), starts Direct3D 11 + DirectML + the RIFE model on it, makes an in-between frame of a
// synthetic pan and compares it with the true middle frame (so the whole GPU data path is checked, not only that nothing crashed),
// then times 1, 2 and 3 in-between frames per 30 fps source frame (what 60, 90 and 120 fps output need).
// The exe is a Windows app with no console, so the report goes to %APPDATA%\ElgatoPreview\gpucheck.txt and a message box (unless --nobox).
static partial class FgHarness
{
    // 1920x1080 YUY2 test picture shifted `shift` px to the right: smooth waves + a 40 px checker + 8 px speckle, with colour
    static byte[] Synth(int shift)
    {
        var f = new byte[Frame];
        for (int y = 0; y < H; y++)
            for (int x = 0; x < W; x += 2)
            {
                int o = (y * W + x) * 2, sx = x + shift;
                f[o] = Luma(sx, y); f[o + 2] = Luma(sx + 1, y);
                f[o + 1] = (byte)(128 + 30 * Math.Sin(sx * 0.007));
                f[o + 3] = (byte)(128 + 30 * Math.Cos(y * 0.009 + sx * 0.004));
            }
        return f;
    }

    static byte Luma(int x, int y)
    {
        int cell = ((x >> 3) * 73856093) ^ ((y >> 3) * 19349663);
        double v = 110 + 50 * Math.Sin(x * 0.031) * Math.Cos(y * 0.023) + 30 * Math.Sin((x + y) * 0.011)
                 + ((((x / 40) + (y / 40)) & 1) == 0 ? 25 : -25) + (cell & 31) - 16;
        return (byte)Math.Clamp(v, 20, 235);
    }

    public static int GpuCheck(bool nobox)
    {
        var sb = new StringBuilder();
        void Say(string s) { sb.AppendLine(s); Console.WriteLine(s); }
        int bad = 0;
        void Test(bool ok, string what) { Say($"  [{(ok ? "ok" : "FAIL")}] {what}"); if (!ok) bad++; }
        int maxFps = 0;
        string label = "?";
        Form? form = null; Renderer? r = null; FrameGen? fg = null;
        try
        {
            Say($"ElgatoPreview GPU check, {DateTime.Now:yyyy-MM-dd HH:mm}");
            Say("graphics adapters:");
            foreach (var g in Adapters.List())
                Say($"  [{g.Index}] {g.Name} | {g.VendorName} | {g.VramBytes / 1048576} MB{(g.Software ? " | software" : "")}{(g.Usable ? "" : " | skipped")}");
            form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
            long t0 = Stopwatch.GetTimestamp();
            r = new Renderer(form.Handle, 320, 180);
            label = Adapters.Current?.Label ?? "?";
            Say($"using: {label} ({Adapters.Current?.VendorName}); Direct3D 11 ready in {Ms(t0):F0} ms");
            t0 = Stopwatch.GetTimestamp();
            fg = new FrameGen(r.AdapterIndex());
            Say($"DirectML and the RIFE model ready in {Ms(t0):F0} ms (adapter {r.AdapterIndex()})");

            // data path: truth first (it goes through the same upload), then the pair
            byte[] pa = Synth(0), pb = Synth(24), pm = Synth(12);
            byte[] truth = new byte[W * H * 4], ra = new byte[W * H * 4], rb = new byte[W * H * 4], mid = new byte[W * H * 4], blend = new byte[W * H * 4];
            Feed(r, fg, pm); r.ReadRgb(1, truth);
            Feed(r, fg, pa); Feed(r, fg, pb);
            r.ReadRgb(0, ra); r.ReadRgb(1, rb);
            fg.Run(0.5f); r.Interpolate(fg.Flow, fg.Mask, false, 0); r.ReadRgb(2, mid);
            for (int j = 0; j < blend.Length; j++) blend[j] = (byte)((ra[j] + rb[j] + 1) / 2);
            double pr = Psnr(mid, truth), pbl = Psnr(blend, truth), prep = Psnr(ra, truth);
            Say($"a 24 px pan, middle frame against the true one: RIFE {pr:F1} dB, plain blend {pbl:F1} dB, repeated frame {prep:F1} dB");
            Test(mid.Any(b => b != 0), "the in-between frame is not black");
            Test(pr > pbl + 1 && pr > prep + 1, "RIFE is closer to the true frame than a blend or a repeat (upload, model, copy back and warp all work)");

            Say("cost per 30 fps source frame (upload + in-between frames, GPU finished; close games, video and renders first, anything else on the GPU slows these numbers):");
            var p90 = new double[4];
            for (int n = 1; n <= 3; n++)
            {
                var tot = new List<double>();
                for (int i = 0; i < 70; i++)
                {
                    long s0 = Stopwatch.GetTimestamp();
                    Feed(r, fg, i % 2 == 0 ? pa : pb);
                    for (int j = 1; j <= n; j++) { fg.Run((float)j / (n + 1)); r.Interpolate(fg.Flow, fg.Mask, false, j - 1); r.Sync(); }
                    if (i >= 10) tot.Add(Ms(s0));
                    Thread.Sleep(Math.Max(1, 33 - (int)Ms(s0)));
                }
                p90[n] = Pct(tot, .9);
                Say($"  {n} in-between per frame ({(n + 1) * 30} fps out): p50 {Pct(tot, .5):F1} ms, p90 {p90[n]:F1} ms (a 30 fps frame lasts 33 ms)");
            }
            // everything for one source frame has to be done before the next one arrives (33 ms); this runs each step one after the
            // other with the GPU waited on, which is slower than the live pipeline, so passing here is a safe bet
            maxFps = p90[3] < 33 ? 120 : p90[2] < 33 ? 90 : p90[1] < 33 ? 60 : 0;
            Test(maxFps >= 60, "fast enough for at least 60 fps output");
        }
        catch (Exception ex) { Say("FAILED: " + ex.GetType().Name + ": " + ex.Message); bad++; }
        finally { try { fg?.Dispose(); r?.Dispose(); form?.Dispose(); } catch { } }

        string verdict = bad == 0
            ? $"PASS: {label} runs frame generation, up to {maxFps} fps output."
            : $"FAIL on {label}: send gpucheck.txt (details below). Update the graphics driver and run this again.";
        Say(verdict);
        string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "gpucheck.txt");
        try { Directory.CreateDirectory(Path.GetDirectoryName(path)!); File.WriteAllText(path, sb.ToString()); } catch { }
        if (!nobox) MessageBox.Show(verdict + "\n\nReport: " + path, "ElgatoPreview GPU check");
        return bad == 0 ? 0 : 1;
    }
}
