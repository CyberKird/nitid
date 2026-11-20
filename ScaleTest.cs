using System.Drawing.Imaging;
using System.Runtime.InteropServices;

// --scaletest <dir> <name>[,<name>...]: reads <name>.yuv (1920x1080 YUY2), upscales it to 3840x2160 with every scaler through
// both paths (direct from YUY2 like Draw, and from the RGB frame like PresentRgb under frame generation), prints the GPU time
// per pass (timestamp queries, p50/p90 of 200 runs) and writes <name>_<scaler>.png. FSR is also saved at several RCAS strengths,
// the learned scaler (cnn) also with RCAS after it.
static class ScaleTest
{
    const int W = 1920, H = 1080, OW = 3840, OH = 2160;
    static readonly string[] Names = ["bicubic", "pixel", "bilinear", "fsr", "cnn"];

    public static unsafe void Run(string dir, string names)
    {
        using var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
        var r = new Renderer(form.Handle, 320, 180);
        var img = new byte[OW * OH * 4];
        var log = new List<string>();
        void Say(string s) { Console.WriteLine(s); log.Add(s); }
        foreach (var name in names.Split(','))
        {
            byte[] f = File.ReadAllBytes(Path.Combine(dir, name + ".yuv"));
            fixed (byte* p = f) r.TestFrame((IntPtr)p, W * 2, W, H, true);
            for (int mode = 0; mode < Names.Length; mode++)
                foreach (bool direct in new[] { true, false })
                {
                    var t = new List<double>();
                    for (int i = 0; i < 220; i++)
                    {
                        double ms = r.TestScale(mode, direct, OW, OH, W, H, true);
                        if (i >= 20 && !double.IsNaN(ms)) t.Add(ms);
                    }
                    t.Sort();
                    Say($"{name} {Names[mode],-8} {(direct ? "direct YUY2" : "from RGB  ")}  GPU ms p50 {t[t.Count / 2]:F3}  p90 {t[t.Count * 9 / 10]:F3}");
                    if (!direct) { r.TestRead(img, OW, OH); Png(img, Path.Combine(dir, $"{name}_{Names[mode]}.png")); }
                    else if (mode >= 3) { r.TestRead(img, OW, OH); Png(img, Path.Combine(dir, $"{name}_{Names[mode]}_direct.png")); }
                }
            foreach (float s in new[] { 0.2f, 0.5f, 1.5f, 2f })
            {
                r.Sharpness = s;
                r.TestScale(3, false, OW, OH, W, H, true);
                r.TestRead(img, OW, OH);
                Png(img, Path.Combine(dir, $"{name}_fsr_s{s:0.0}.png"));
            }
            // the learned scaler followed by RCAS (CnnSharpen) at a few strengths, timed like the rest
            r.CnnSharpen = true;
            foreach (float s in new[] { 2f, 1f })
            {
                r.Sharpness = s;
                var t = new List<double>();
                for (int i = 0; i < 220; i++) { double ms = r.TestScale(4, false, OW, OH, W, H, true); if (i >= 20 && !double.IsNaN(ms)) t.Add(ms); }
                t.Sort();
                Say($"{name} cnn+rcas{s:0.0} from RGB    GPU ms p50 {t[t.Count / 2]:F3}  p90 {t[t.Count * 9 / 10]:F3}");
                r.TestRead(img, OW, OH);
                Png(img, Path.Combine(dir, $"{name}_cnn_rcas{s:0.0}.png"));
            }
            r.CnnSharpen = false;
            r.Sharpness = 1f;
        }
        File.AppendAllLines(Path.Combine(dir, "scaletest.txt"), log);
        r.Dispose();
    }

    static unsafe void Png(byte[] rgba, string path)
    {
        using var bmp = new Bitmap(OW, OH, PixelFormat.Format32bppArgb);
        var d = bmp.LockBits(new Rectangle(0, 0, OW, OH), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
        try
        {
            for (int y = 0; y < OH; y++)
            {
                byte* row = (byte*)d.Scan0 + (long)y * d.Stride;
                for (int x = 0; x < OW; x++)
                {
                    int i = (y * OW + x) * 4;
                    row[x * 4] = rgba[i + 2]; row[x * 4 + 1] = rgba[i + 1]; row[x * 4 + 2] = rgba[i]; row[x * 4 + 3] = 255;
                }
            }
        }
        finally { bmp.UnlockBits(d); }
        bmp.Save(path, ImageFormat.Png);
    }
}
