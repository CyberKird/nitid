// --fghalo <dir>: halo test. obj120.yuv / obj60.yuv: a textured background panning 16,6 px from A to B with a 640x320
// textured "car" moving 120 px right over it (made by _research\halo\make.py). Scores the in-between frames against the
// true ones over the whole frame and over the band around the car's edges, where low-resolution flow drags the car's
// motion onto the background (the halo the user saw around cars and people).
static partial class FgHarness
{
    static double PsnrBox(byte[] x, byte[] y, int x0, int y0, int x1, int y1, int hx0, int hy0, int hx1, int hy1)
    {
        double se = 0; long n = 0;
        for (int row = Math.Max(16, y0); row < Math.Min(H - 16, y1); row++)
            for (int col = Math.Max(16, x0); col < Math.Min(W - 16, x1); col++)
            {
                if (col >= hx0 && col < hx1 && row >= hy0 && row < hy1) continue; // inner part of the car: not the edge band
                int i = (row * W + col) * 4;
                for (int c = 0; c < 3; c++) { double d = x[i + c] - y[i + c]; se += d * d; }
                n += 3;
            }
        return 10 * Math.Log10(255.0 * 255.0 / Math.Max(se / Math.Max(n, 1), 1e-9));
    }

    static int Halo(string dir)
    {
        var (form, r, fg) = Gpu();
        byte[] Rgb() => new byte[W * H * 4];
        foreach (var name in new[] { "obj60", "obj120" })
        {
            var seq = LoadSeq(Path.Combine(dir, name + ".yuv"));
            int k = seq.Length - 1;
            var truths = new List<byte[]>();
            for (int i = 1; i < k; i++) { Feed(r, fg, seq[i]); var t = Rgb(); r.ReadRgb(1, t); truths.Add(t); }
            Feed(r, fg, seq[0]); Feed(r, fg, seq[k]);
            var mid = Rgb();
            Console.WriteLine($"{name}:");
            for (int i = 1; i < k; i++)
            {
                float t = (float)i / k;
                int cx = (int)Math.Round(500 + 120 * t);
                // edge band: 48 px around the car's rectangle, minus its inside shrunk by 48 px
                (int, int, int, int, int, int, int, int) band = (cx - 48, 452, cx + 640 + 48, 868, cx + 48, 548, cx + 640 - 48, 772);
                string Score(string what)
                {
                    r.ReadRgb(2, mid);
                    var b = band;
                    return $"{what} all {Psnr(mid, truths[i - 1]):F2} edge {PsnrBox(mid, truths[i - 1], b.Item1, b.Item2, b.Item3, b.Item4, b.Item5, b.Item6, b.Item7, b.Item8):F2}";
                }
                fg.Run(t); r.Interpolate(fg.Flow, fg.Mask, false, 0); string full = Score("own run");
                if (name == "obj60") { File.WriteAllBytes(Path.Combine(dir, "obj60_mid.rgba"), mid); File.WriteAllBytes(Path.Combine(dir, "obj60_truth.rgba"), truths[i - 1]); }
                fg.Run(0.5f); r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, t); string re = Score("retimed");
                Console.WriteLine($"  t={t:F2}: {full}   |   {re}");
            }
        }
        fg.Dispose(); r.Dispose(); form.Dispose();
        return 0;
    }
}
