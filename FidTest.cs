using System.Diagnostics;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Picture fidelity tests (offline, files only):
//   --fidtest chroma <dir> <name>[,<name>...]  each <name>.yuv (one 1920x1080 YUY2 frame) converted at 1:1 with bilinear and
//        with Catmull-Rom chroma: <name>_c0.rgb10 / _c1.rgb10 (raw R10G10B10A2), plus the direct 4K bicubic path as
//        <name>_c0_4k.rgba / _c1_4k.rgba (8-bit), and the GPU time of both passes
//   --fidtest dn <clip.yuv> <outdir>  temporal denoise: static noise (a frame repeated with card-like noise added), the real
//        clip in order with the filter off and on (dumps raw_seq.rgb10 / dn_seq.rgb10 for analysis), and frame generation
//        quality on the clip's even frames (in-between frame scored against the odd real frame: PSNR and detail ratio)
static class FidTest
{
    const int W = 1920, H = 1080, Frame = W * H * 2;

    public static int Run(string[] a)
    {
        try
        {
            if (a.Length >= 4 && a[1] == "chroma") return Chroma(a[2], a[3]);
            if (a.Length >= 4 && a[1] == "dn") return Dn(a[2], a[3]);
            if (a.Length >= 5 && a[1] == "sr") return Sr(a[2], a[3], a[4]);
            Console.WriteLine("usage: --fidtest chroma <dir> <names> | --fidtest dn <clip.yuv> <outdir>");
            return 2;
        }
        catch (Exception ex) { Console.WriteLine("FAILED: " + ex); return 2; }
    }

    static byte[][] LoadSeq(string path)
    {
        var all = File.ReadAllBytes(path);
        var r = new byte[all.Length / Frame][];
        for (int i = 0; i < r.Length; i++) r[i] = all.AsSpan(i * Frame, Frame).ToArray();
        return r;
    }

    static void Save(string path, uint[] px) { var b = new byte[px.Length * 4]; Buffer.BlockCopy(px, 0, b, 0, b.Length); File.WriteAllBytes(path, b); }

    static unsafe int Chroma(string dir, string names)
    {
        using var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
        var r = new Renderer(form.Handle, 320, 180);
        var px = new uint[W * H]; var big = new byte[3840 * 2160 * 4];
        foreach (var name in names.Split(','))
        {
            byte[] f = File.ReadAllBytes(Path.Combine(dir, name + ".yuv"));
            for (int cc = 0; cc < 2; cc++)
            {
                r.ChromaCubic = cc == 1;
                fixed (byte* p = f) r.TestFrame((IntPtr)p, W * 2, W, H, true);
                r.ReadRgb10(1, px); Save(Path.Combine(dir, $"{name}_c{cc}.rgb10"), px);
                var t1 = new List<double>(); var t4 = new List<double>();
                for (int i = 0; i < 220; i++)
                {
                    double ms = r.TestToRgb(W, H); if (i >= 20 && !double.IsNaN(ms)) t1.Add(ms);
                    ms = r.TestScale(0, true, 3840, 2160, W, H, true); if (i >= 20 && !double.IsNaN(ms)) t4.Add(ms);
                }
                t1.Sort(); t4.Sort();
                r.TestRead(big, 3840, 2160); File.WriteAllBytes(Path.Combine(dir, $"{name}_c{cc}_4k.rgba"), big);
                Console.WriteLine($"{name} chroma {(cc == 1 ? "Catmull-Rom" : "bilinear   ")}  1:1 to RGB p50 {t1[t1.Count / 2]:F3} ms   direct 4K bicubic p50 {t4[t4.Count / 2]:F3} ms");
            }
        }
        r.Dispose();
        return 0;
    }

    // Upscalers on held-out frames: <name>.yuv is a 960x540 YUY2 input made from a real 1080p frame (tools/fid/make_sr.py);
    // every scaler takes it to 1920x1080 through the app's own passes and writes <name>_<scaler>.rgba (8-bit RGBA) for scoring.
    // weights: comma list of cnn.weights files ("embedded" = the shipped one); each is also timed at the real size, 1080p -> 4K,
    // on <dir>/time.yuv (a 1920x1080 frame).
    static unsafe int Sr(string dir, string names, string weights)
    {
        const int iw = 960, ih = 540, ow = 1920, oh = 1080;
        var img = new byte[ow * oh * 4];
        var wl = weights.Split(',');
        for (int k = 0; k < wl.Length; k++)
        {
            string label = wl[k] == "embedded" ? "cnn" : "cnn_" + Path.GetFileNameWithoutExtension(wl[k]);
            byte[]? blob = wl[k] == "embedded" ? null : File.ReadAllBytes(wl[k]);
            using (var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 })
            {
                var r = new Renderer(form.Handle, 320, 180) { CnnBlob = blob };
                foreach (var name in names.Split(','))
                {
                    byte[] f = File.ReadAllBytes(Path.Combine(dir, name + ".yuv"));
                    fixed (byte* p = f) r.TestFrame((IntPtr)p, iw * 2, iw, ih, true);
                    var runs = new List<(string, int, float)> { (label, 4, 1f) };
                    if (k == 0) { runs.Add(("bicubic", 0, 1f)); runs.Add(("fsr_light", 3, 1.5f)); runs.Add(("fsr_mild", 3, 1f)); }
                    foreach (var (lab, mode, sharp) in runs)
                    {
                        r.Sharpness = sharp;
                        r.TestScale(mode, false, ow, oh, iw, ih, true);
                        r.TestRead(img, ow, oh);
                        File.WriteAllBytes(Path.Combine(dir, $"{name}_{lab}.rgba"), img);
                    }
                }
                r.Dispose();
            }
            using (var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 })
            {
                var r = new Renderer(form.Handle, 320, 180) { CnnBlob = blob };
                byte[] f = File.ReadAllBytes(Path.Combine(dir, "time.yuv"));
                fixed (byte* p = f) r.TestFrame((IntPtr)p, W * 2, W, H, true);
                var t = new List<double>();
                for (int i = 0; i < 220; i++) { double ms = r.TestScale(4, false, 3840, 2160, W, H, true); if (i >= 20 && !double.IsNaN(ms)) t.Add(ms); }
                t.Sort();
                if (k == 0)
                {
                    var tf = new List<double>(); r.Sharpness = 1.5f;
                    for (int i = 0; i < 220; i++) { double ms = r.TestScale(3, false, 3840, 2160, W, H, true); if (i >= 20 && !double.IsNaN(ms)) tf.Add(ms); }
                    tf.Sort();
                    Console.WriteLine($"fsr 1080p -> 4K GPU ms p50 {tf[tf.Count / 2]:F3}  p90 {tf[tf.Count * 9 / 10]:F3}");
                }
                Console.WriteLine($"{label} 1080p -> 4K GPU ms p50 {t[t.Count / 2]:F3}  p90 {t[t.Count * 9 / 10]:F3}");
                r.TestRead(img = new byte[3840 * 2160 * 4], 3840, 2160);
                File.WriteAllBytes(Path.Combine(dir, $"time_{label}.rgba"), img);
                img = new byte[ow * oh * 4];
                r.Dispose();
            }
        }
        return 0;
    }

    // Card-like noise: measured on static pixels of the user's GTA clips, about half the samples off by 1, a few by 2..3
    static void AddNoise(byte[] src, byte[] dst, int seed)
    {
        var rnd = new Random(seed);
        for (int i = 0; i < src.Length; i++)
        {
            double u = rnd.NextDouble();
            int d = u < 0.52 ? 0 : u < 0.72 ? 1 : u < 0.92 ? -1 : u < 0.95 ? 2 : u < 0.98 ? -2 : u < 0.99 ? 3 : -3;
            dst[i] = (byte)Math.Clamp(src[i] + d, 0, 255);
        }
    }

    static float Luma(uint p) => ((p & 1023) * 0.2126f + ((p >> 10) & 1023) * 0.7152f + ((p >> 20) & 1023) * 0.0722f) * (255f / 1023f);

    static float[] Lum(uint[] px) { var l = new float[px.Length]; for (int i = 0; i < px.Length; i++) l[i] = Luma(px[i]); return l; }

    // RGB error in 8-bit code values, 16 px border ignored
    static double Rms(uint[] x, uint[] y)
    {
        double se = 0; long n = 0;
        for (int row = 16; row < H - 16; row++)
            for (int col = 16; col < W - 16; col++)
            {
                uint p = x[row * W + col], q = y[row * W + col];
                for (int s = 0; s < 30; s += 10) { double d = ((int)((p >> s) & 1023) - (int)((q >> s) & 1023)) * (255.0 / 1023.0); se += d * d; n++; }
            }
        return Math.Sqrt(se / n);
    }

    // Laplacian variance of x over the pixels where the truth has texture, divided by the truth's (1 = same fine detail)
    static double Detail(float[] x, float[] t)
    {
        double sx = 0, st = 0; long n = 0;
        for (int row = 16; row < H - 16; row++)
            for (int col = 16; col < W - 16; col++)
            {
                int i = row * W + col;
                float lt = 4 * t[i] - t[i - 1] - t[i + 1] - t[i - W] - t[i + W];
                if (Math.Abs(lt) < 4) continue;
                float lx = 4 * x[i] - x[i - 1] - x[i + 1] - x[i - W] - x[i + W];
                sx += lx * lx; st += lt * lt; n++;
            }
        return n == 0 ? double.NaN : sx / st;
    }

    static double Psnr(float[] x, float[] y)
    {
        double se = 0; long n = 0;
        for (int row = 16; row < H - 16; row++) for (int col = 16; col < W - 16; col++) { double d = x[row * W + col] - y[row * W + col]; se += d * d; n++; }
        return 10 * Math.Log10(255.0 * 255.0 / Math.Max(se / n, 1e-9));
    }

    static unsafe int Dn(string clip, string outDir)
    {
        Directory.CreateDirectory(outDir);
        var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
        var r = new Renderer(form.Handle, 320, 180);
        var fg = new FrameGen(r.AdapterIndex());
        var seq = LoadSeq(clip);
        // tuning override: FID_DN=alpha,mean0,mean1,abs0,abs1,clamp
        if (Environment.GetEnvironmentVariable("FID_DN") is string ov)
        {
            var v = ov.Split(',').Select(x => float.Parse(x, System.Globalization.CultureInfo.InvariantCulture)).ToArray();
            (r.DnAlpha, r.DnMean0, r.DnMean1, r.DnAbs0, r.DnAbs1, r.DnClamp) = (v[0], v[1], v[2], v[3], v[4], v[5]);
        }
        void Test(byte[] f) { fixed (byte* p = f) r.TestFrame((IntPtr)p, W * 2, W, H, true); }
        void Feed(byte[] f) { fixed (byte* p = f) r.NewFrame((IntPtr)p, W * 2, W, H, true, fg.Next()); }
        void Off() { r.Denoise = false; Test(seq[0]); } // a frame without the filter resets its history

        // A. static noise: frame 5 as the truth, shown again 24 times with fresh card-like noise
        var truth = new uint[W * H]; var px = new uint[W * H]; var noisy = new byte[Frame];
        Off(); Test(seq[5]); r.ReadRgb10(1, truth);
        foreach (bool dn in new[] { false, true })
        {
            Off(); r.Denoise = dn;
            double sum = 0; int n = 0;
            for (int i = 0; i < 24; i++)
            {
                AddNoise(seq[5], noisy, 100 + i); Test(noisy);
                if (i >= 8) { r.ReadRgb10(1, px); sum += Rms(px, truth); n++; }
            }
            Console.WriteLine($"static frame + card noise, RGB error vs the clean frame: {(dn ? "denoise on " : "denoise off")} {sum / n:F3} code values");
        }

        r.Denoise = true; Test(seq[5]);
        var tdn = new List<double>();
        for (int i = 0; i < 220; i++) { double ms = r.TestDenoise(W, H); if (i >= 20 && !double.IsNaN(ms)) tdn.Add(ms); }
        tdn.Sort();
        Console.WriteLine($"denoise pass GPU time p50 {tdn[tdn.Count / 2]:F3} ms  p90 {tdn[tdn.Count * 9 / 10]:F3} ms");

        // B. the real clip in order, filter off and on; per-frame difference and detail of the filtered frame vs the unfiltered one
        var raw = new uint[seq.Length][];
        Off();
        using (var fs = File.Create(Path.Combine(outDir, "raw_seq.rgb10")))
            for (int i = 0; i < seq.Length; i++) { Test(seq[i]); raw[i] = new uint[W * H]; r.ReadRgb10(1, raw[i]); var b = new byte[W * H * 4]; Buffer.BlockCopy(raw[i], 0, b, 0, b.Length); fs.Write(b); }
        r.Denoise = true;
        double rmsSum = 0, detSum = 0;
        using (var fs = File.Create(Path.Combine(outDir, "dn_seq.rgb10")))
            for (int i = 0; i < seq.Length; i++)
            {
                Test(seq[i]); r.ReadRgb10(1, px);
                var b = new byte[W * H * 4]; Buffer.BlockCopy(px, 0, b, 0, b.Length); fs.Write(b);
                if (i == 0) continue;
                rmsSum += Rms(px, raw[i]); detSum += Detail(Lum(px), Lum(raw[i]));
            }
        Console.WriteLine($"real clip (moving): filtered vs unfiltered RGB difference {rmsSum / (seq.Length - 1):F3} code values, detail ratio {detSum / (seq.Length - 1):F4}");

        // C. frame generation on the even frames, in-between frame vs the odd real frame (unfiltered, as captured)
        var mid = new uint[W * H];
        foreach (bool dn in new[] { false, true })
        {
            Off(); r.Denoise = dn;
            Feed(seq[0]);
            double ps = 0, de = 0; int n = 0;
            for (int j = 1; 2 * j < seq.Length; j++)
            {
                Feed(seq[2 * j]);
                fg.Run(0.5f); r.Interpolate(fg.Flow, fg.Mask, false, 0);
                r.ReadRgb10(2, mid);
                var lm = Lum(mid); var lt = Lum(raw[2 * j - 1]);
                ps += Psnr(lm, lt); de += Detail(lm, lt); n++;
                if (j == 8) Save(Path.Combine(outDir, $"fg_mid15_{(dn ? "dn" : "raw")}.rgb10"), mid);
            }
            Console.WriteLine($"frame generation, {(dn ? "denoise on " : "denoise off")}: in-between vs real luma PSNR {ps / n:F3} dB, detail ratio {de / n:F4} ({n} frames)");
        }
        fg.Dispose(); r.Dispose(); form.Dispose();
        return 0;
    }
}

sealed partial class Renderer
{
    ID3D11Query? fqDisjoint, fqBegin, fqEnd;

    // Self-test only: a full-size RGB frame (0 = previous real, 1 = current real, 2.. = in-between slot) as raw R10G10B10A2
    public unsafe void ReadRgb10(int which, uint[] dst)
    {
        var src = which switch { 0 => rgb[PrevReal], 1 => rgb[curReal], _ => mid[which - 2] };
        using var st = dev.CreateTexture2D(new Texture2DDescription(RgbFormat, (uint)rw, (uint)rh, 1, 1, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
        ctx.CopyResource(st, src!);
        var map = ctx.Map(st, 0, MapMode.Read);
        try
        {
            fixed (uint* d = dst)
                for (int y = 0; y < rh; y++) Buffer.MemoryCopy((byte*)map.DataPointer + (long)y * map.RowPitch, d + (long)y * rw, rw * 4, rw * 4);
        }
        finally { ctx.Unmap(st, 0); }
    }

    // Self-test only: GPU time of the 1:1 YUY2 to RGB conversion of the uploaded frame (with the denoise pass when it is on)
    public unsafe double TestToRgb(int fw, int fh)
    {
        fqDisjoint ??= dev.CreateQuery(new QueryDescription(QueryType.TimestampDisjoint));
        fqBegin ??= dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
        fqEnd ??= dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
        ctx.Begin(fqDisjoint);
        ctx.End(fqBegin);
        ToRgb(fw, fh, true);
        ctx.End(fqEnd);
        ctx.End(fqDisjoint);
        ulong* d = stackalloc ulong[2]; ulong t0, t1;
        while (ctx.GetData(fqDisjoint, (IntPtr)d, 16, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(fqBegin, (IntPtr)(&t0), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(fqEnd, (IntPtr)(&t1), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        return ((uint*)d)[2] != 0 ? double.NaN : (t1 - t0) * 1000.0 / d[0];
    }

    // Self-test only: GPU time of one denoise pass on the uploaded frame
    public unsafe double TestDenoise(int fw, int fh)
    {
        fqDisjoint ??= dev.CreateQuery(new QueryDescription(QueryType.TimestampDisjoint));
        fqBegin ??= dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
        fqEnd ??= dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
        ctx.Begin(fqDisjoint);
        ctx.End(fqBegin);
        DenoiseFrame(fw, fh, true);
        ctx.End(fqEnd);
        ctx.End(fqDisjoint);
        ulong* d = stackalloc ulong[2]; ulong t0, t1;
        while (ctx.GetData(fqDisjoint, (IntPtr)d, 16, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(fqBegin, (IntPtr)(&t0), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(fqEnd, (IntPtr)(&t1), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        return ((uint*)d)[2] != 0 ? double.NaN : (t1 - t0) * 1000.0 / d[0];
    }
}
