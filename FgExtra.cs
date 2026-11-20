// --fgextra <clip.yuv>: low lag check on a real game clip (F9 saves one: real 30 fps frames, YUY2 1920x1080). For each three
// frames A B C it predicts C from A and B (t = 2, the farthest low lag goes) and scores it against the real C, next to simply
// repeating B (what the screen shows without prediction) and to interpolation (B made from A and C, the normal mode).
static partial class FgHarness
{
    static int Extra(string clip)
    {
        var (form, r, fg) = Gpu();
        var seq = LoadSeq(clip);
        var rgb = new List<byte[]>();
        foreach (var f in seq) { Feed(r, fg, f); var t = new byte[W * H * 4]; r.ReadRgb(1, t); rgb.Add(t); }
        var mid = new byte[W * H * 4];
        double sx = 0, sr = 0, si = 0, sh = 0; int n = 0;
        for (int i = 0; i + 2 < seq.Length; i++)
        {
            double rep = Psnr(rgb[i + 1], rgb[i + 2]);
            if (rep > 50) continue; // a repeated frame in the clip: nothing moves
            Feed(r, fg, seq[i]); Feed(r, fg, seq[i + 1]);
            fg.Run(0.5f);
            r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, 2f); r.ReadRgb(2, mid); double ex = Psnr(mid, rgb[i + 2]);
            r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, 1.5f); r.ReadRgb(2, mid); double half = Psnr(mid, rgb[i + 1]); // sanity: 1.5 sits between B and C
            Feed(r, fg, seq[i]); Feed(r, fg, seq[i + 2]);
            fg.Run(0.5f); r.Interpolate(fg.Flow, fg.Mask, false, 0); r.ReadRgb(2, mid); double ip = Psnr(mid, rgb[i + 1]);
            Console.WriteLine($"  {i,2}: predicted C {ex:F2} dB   repeat B {rep:F2} dB   (interpolated B {ip:F2} dB, t=1.5 vs B {half:F2})");
            sx += ex; sr += rep; si += ip; sh += half; n++;
        }
        if (n > 0) Console.WriteLine($"avg over {n}: predicted {sx / n:F2} dB, repeat {sr / n:F2} dB, interpolated {si / n:F2} dB");
        fg.Dispose(); r.Dispose(); form.Dispose();
        return 0;
    }
}
