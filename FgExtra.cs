// --fgextra <clip.yuv>: low lag check on a real game clip (F9 saves one: real 30 fps frames, YUY2 1920x1080). For each three
// frames A B C it predicts C from A and B (t = 2, the farthest low lag goes) and scores it against the real C, next to simply
// repeating B (what the screen shows without prediction) and to interpolation (B made from A and C, the normal mode).
static partial class FgHarness
{
    // dumpDir: also writes each interpolated middle frame as rife_<n>.rgba (n = index of the real frame it stands for)
    static int Extra(string clip, string? dumpDir = null)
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
            if (dumpDir != null) { Directory.CreateDirectory(dumpDir); File.WriteAllBytes(Path.Combine(dumpDir, $"rife_{i + 1:D2}.rgba"), mid); }
            Console.WriteLine($"  {i,2}: predicted C {ex:F2} dB   repeat B {rep:F2} dB   (interpolated B {ip:F2} dB, t=1.5 vs B {half:F2})");
            sx += ex; sr += rep; si += ip; sh += half; n++;
        }
        if (n > 0) Console.WriteLine($"avg over {n}: predicted {sx / n:F2} dB, repeat {sr / n:F2} dB, interpolated {si / n:F2} dB");
        // masks: inside a mask the in-between frame must be the nearest real frame (A before 1/2, B after), outside untouched
        Feed(r, fg, seq[0]); Feed(r, fg, seq[2]); fg.Run(0.5f);
        r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, 0.25f); var plain = new byte[W * H * 4]; r.ReadRgb(2, plain);
        r.Masks = [0.1f, 0.1f, 0.5f, 0.5f];
        r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, 0.25f); r.ReadRgb(2, mid);
        var ra = new byte[W * H * 4]; r.ReadRgb(0, ra);
        r.Interpolate(fg.Flow, fg.Mask, false, 0, 0.5f, 0.75f); var late = new byte[W * H * 4]; r.ReadRgb(2, late);
        var rb = new byte[W * H * 4]; r.ReadRgb(1, rb);
        r.Masks = [];
        bool Same(byte[] x, byte[] y, int px0, int py0, int px1, int py1) { for (int yy = py0; yy < py1; yy++) for (int xx = px0; xx < px1; xx++) { int i = (yy * W + xx) * 4; for (int c = 0; c < 3; c++) if (x[i + c] != y[i + c]) return false; } return true; }
        bool inA = Same(mid, ra, 300, 200, 900, 500), inB = Same(late, rb, 300, 200, 900, 500), outside = Same(mid, plain, 1100, 600, 1800, 1000);
        Console.WriteLine($"mask check: inside = real A at t=0.25 {(inA ? "ok" : "FAIL")}, = real B at t=0.75 {(inB ? "ok" : "FAIL")}, outside unchanged {(outside ? "ok" : "FAIL")}");
        fg.Dispose(); r.Dispose(); form.Dispose();
        return 0;
    }
}
