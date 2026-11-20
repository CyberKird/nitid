using System.Drawing.Imaging;
using Vortice.Direct3D11;
using Vortice.DXGI;

// --looktest <dir> <name>[,<name>...] [x,y,w,h;...]: reads <name>.yuv (1920x1080 YUY2), renders every Looks preset through FSR 1
// to a 3840x2160 10-bit target like the app, and prints per preset: GPU ms of the look pass (timestamps, p50/p90 of 200 runs),
// faithfulness against Off (mean luma change, mean hue shift, mean saturation change, share of pixels changed) and whether a
// neutral pass (intensity 0, forced) is bit-identical to Off. Writes <name>_<preset>.png (4K) and, per crop rectangle (4K
// pixels), <name>_<preset>_c<i>.png at 1:1 plus <name>_<preset>_c<i>_amp.png with the contrast around the crop's mean x8
// (shows banding). A identity.cube is written to <dir>\luts and used for the LUT preset (must come out unchanged).
static class LookTest
{
    const int W = 1920, H = 1080, OW = 3840, OH = 2160;

    public static unsafe void Run(string dir, string names, string crops)
    {
        using var form = new Form { ShowInTaskbar = false, Width = 320, Height = 180 };
        var r = new Renderer(form.Handle, 320, 180) { Scaler = 3 };
        var rects = crops.Split(';', StringSplitOptions.RemoveEmptyEntries).Select(c => c.Split(',').Select(int.Parse).ToArray()).ToArray();
        string lutDir = Path.Combine(dir, "luts"); Directory.CreateDirectory(lutDir);
        string idPath = Path.Combine(lutDir, "identity.cube");
        WriteIdentity(idPath, 33);
        string? err = r.SetLut(idPath);
        if (err != null) Console.WriteLine("LUT load failed: " + err);
        var log = new List<string>();
        void Say(string s) { Console.WriteLine(s); log.Add(s); }
        var off = new uint[OW * OH]; var img = new uint[OW * OH];
        (string tag, int look, float amount)[] cases = [("faithful50", Looks.Faithful, 0.5f), ("faithful100", Looks.Faithful, 1f),
            ("deband100", Looks.Deband, 1f), ("lutidentity", Looks.Lut, 1f)];
        foreach (var name in names.Split(','))
        {
            byte[] f = File.ReadAllBytes(Path.Combine(dir, name + ".yuv"));
            fixed (byte* p = f) r.TestFrame((IntPtr)p, W * 2, W, H, true);
            r.Look = Looks.Off; r.LookAmount = 0;
            r.TestLook(OW, OH, false); r.TestLook(OW, OH, false); r.TestRead10(off, OW, OH); // FSR 1 alone is not bit-stable run to run on some frames (0-43 pixels by 1 step): the look is also compared at its own output
            Save(off, Path.Combine(dir, $"{name}_off"), rects, null);
            // neutral: the pass forced on with intensity 0 must give exactly the same bits as no pass
            r.LookAlways = true; r.Look = Looks.Faithful; r.LookAmount = 0;
            r.TestLook(OW, OH, false); r.TestRead10(img, OW, OH);
            int srcDiff = r.TestLookVsSource();
            r.LookAlways = false;
            Say($"{name} neutral pass (forced, intensity 0) vs off: look output {(srcDiff == 0 ? "BIT-IDENTICAL" : $"DIFFERENT ({srcDiff} texels)")} to its input; 4K result {(img.AsSpan().SequenceEqual(off) ? "BIT-IDENTICAL" : $"DIFFERENT ({Diff(off, img)} pixels)")}");
            foreach (var (tag, look, amount) in cases)
            {
                r.Look = look; r.LookAmount = amount;
                var t = new List<double>();
                for (int i = 0; i < 220; i++) { double ms = r.TestLook(OW, OH, true); if (i >= 20 && !double.IsNaN(ms)) t.Add(ms); }
                t.Sort();
                r.TestLook(OW, OH, false); r.TestRead10(img, OW, OH);
                var m = Faith(off, img);
                Say($"{name} {tag,-12} look pass GPU ms p50 {t[t.Count / 2]:F3} p90 {t[t.Count * 9 / 10]:F3} | dY mean {m.dy:+0.0000;-0.0000} abs {m.ady:F4} | hue |shift| mean {m.dh:F3} deg p99 {m.dh99:F2}, signed chroma-weighted {m.dhw:+0.000;-0.000;0.000} deg | dS mean {m.ds:+0.0000;-0.0000} abs {m.ads:F4} | changed {m.changed:P1} | max channel change {m.max} of 1023");
                Save(img, Path.Combine(dir, $"{name}_{tag}"), rects, off);
            }
            // the direct path (no frame generation) with a non-RGB scaler goes through the RGB frame when a look is on
            r.Look = Looks.Faithful; r.LookAmount = 0.5f; r.Scaler = 0;
            r.TestLook(OW, OH, false, direct: true); r.TestRead10(img, OW, OH);
            Save(img, Path.Combine(dir, $"{name}_faithful50_bicubic_direct"), [], null);
            r.Scaler = 3;
            r.Look = Looks.Off;
            var tf = new List<double>();
            for (int i = 0; i < 220; i++) { double ms = r.TestLook(OW, OH, false, timeAll: true); if (i >= 20 && !double.IsNaN(ms)) tf.Add(ms); }
            tf.Sort();
            Say($"{name} FSR 1 to 4K without look: whole blit GPU ms p50 {tf[tf.Count / 2]:F3}");
            r.Look = Looks.Faithful; r.LookAmount = 1f; tf.Clear();
            for (int i = 0; i < 220; i++) { double ms = r.TestLook(OW, OH, false, timeAll: true); if (i >= 20 && !double.IsNaN(ms)) tf.Add(ms); }
            tf.Sort();
            Say($"{name} FSR 1 to 4K with Faithful+ 100%: whole blit GPU ms p50 {tf[tf.Count / 2]:F3}");
        }
        File.AppendAllLines(Path.Combine(dir, "looktest.txt"), log);
        r.Dispose();
    }

    static void WriteIdentity(string path, int n)
    {
        var sb = new System.Text.StringBuilder($"# identity\nLUT_3D_SIZE {n}\n");
        for (int b = 0; b < n; b++) for (int g = 0; g < n; g++) for (int rr = 0; rr < n; rr++)
            sb.Append(System.FormattableString.Invariant($"{rr / (n - 1.0):F6} {g / (n - 1.0):F6} {b / (n - 1.0):F6}\n"));
        File.WriteAllText(path, sb.ToString());
    }

    static (float r, float g, float b) Rgb(uint v) => ((v & 1023) / 1023f, ((v >> 10) & 1023) / 1023f, ((v >> 20) & 1023) / 1023f);

    static int Diff(uint[] a, uint[] b) { int n = 0; for (int i = 0; i < a.Length; i++) if (a[i] != b[i]) n++; return n; }

    static void Hsv((float r, float g, float b) c, out float h, out float s, out float v)
    {
        float mx = Math.Max(c.r, Math.Max(c.g, c.b)), mn = Math.Min(c.r, Math.Min(c.g, c.b)), d = mx - mn;
        v = mx; s = mx > 0 ? d / mx : 0; h = 0;
        if (d <= 0) return;
        if (mx == c.r) h = 60 * (((c.g - c.b) / d + 6) % 6);
        else if (mx == c.g) h = 60 * ((c.b - c.r) / d + 2);
        else h = 60 * ((c.r - c.g) / d + 4);
    }

    // Hue: |shift| only where it means something (saturation > 0.15 and value > 0.1 in Off), plus the signed shift weighted by
    // saturation x value over every pixel, so near-grey pixels whose hue is just noise count as little as they show.
    // Saturation (HSV) everywhere.
    static (double dy, double ady, double dh, double dh99, double dhw, double ds, double ads, double changed, int max) Faith(uint[] a, uint[] b)
    {
        double dy = 0, ady = 0, dh = 0, ds = 0, ads = 0, hw = 0, wsum = 0; long nh = 0, ch = 0; int max = 0;
        var hues = new List<float>(a.Length / 4);
        for (int i = 0; i < a.Length; i++)
        {
            var x = Rgb(a[i]); var y = Rgb(b[i]);
            double ly = 0.2126 * (y.r - x.r) + 0.7152 * (y.g - x.g) + 0.0722 * (y.b - x.b);
            dy += ly; ady += Math.Abs(ly);
            Hsv(x, out float h0, out float s0, out float v0); Hsv(y, out float h1, out float s1, out _);
            ds += s1 - s0; ads += Math.Abs(s1 - s0);
            float sd = h1 - h0; if (sd > 180) sd -= 360; else if (sd < -180) sd += 360;
            float cw = s0 * v0; hw += sd * cw; wsum += cw;
            if (s0 > 0.15f && v0 > 0.1f) { float d = Math.Abs(sd); dh += d; nh++; if ((i & 3) == 0) hues.Add(d); }
            if (a[i] != b[i]) ch++;
            for (int k = 0; k < 30; k += 10) max = Math.Max(max, Math.Abs((int)((a[i] >> k) & 1023) - (int)((b[i] >> k) & 1023)));
        }
        hues.Sort();
        int n = a.Length;
        return (dy / n, ady / n, nh > 0 ? dh / nh : 0, hues.Count > 0 ? hues[hues.Count * 99 / 100] : 0, wsum > 0 ? hw / wsum : 0, ds / n, ads / n, (double)ch / n, max);
    }

    // 4K PNG (8-bit, rounded) plus 1:1 crops and contrast-amplified crops (x8 around the mean of the reference crop)
    static unsafe void Save(uint[] px, string stem, int[][] rects, uint[]? reference)
    {
        Png(px, 0, 0, OW, OH, stem + ".png", 1f, 0f);
        for (int c = 0; c < rects.Length; c++)
        {
            var q = rects[c];
            Png(px, q[0], q[1], q[2], q[3], $"{stem}_c{c}.png", 1f, 0f);
            var src = reference ?? px; double mean = 0;
            for (int y = q[1]; y < q[1] + q[3]; y++) for (int x = q[0]; x < q[0] + q[2]; x++) { var v = Rgb(src[y * OW + x]); mean += 0.2126 * v.r + 0.7152 * v.g + 0.0722 * v.b; }
            mean /= q[2] * q[3];
            Png(px, q[0], q[1], q[2], q[3], $"{stem}_c{c}_amp.png", 8f, (float)mean);
        }
    }

    static unsafe void Png(uint[] px, int x0, int y0, int w, int h, string path, float gain, float mid)
    {
        using var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        var d = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
        try
        {
            for (int y = 0; y < h; y++)
            {
                byte* row = (byte*)d.Scan0 + (long)y * d.Stride;
                for (int x = 0; x < w; x++)
                {
                    var v = Rgb(px[(y0 + y) * OW + x0 + x]);
                    byte B(float f) => (byte)Math.Clamp((int)MathF.Round(((f - mid) * gain + (gain == 1 ? 0 : 0.5f)) * 255f), 0, 255);
                    row[x * 4] = B(v.b); row[x * 4 + 1] = B(v.g); row[x * 4 + 2] = B(v.r); row[x * 4 + 3] = 255;
                }
            }
        }
        finally { bmp.UnlockBits(d); }
        bmp.Save(path, ImageFormat.Png);
    }
}

sealed partial class Renderer
{
    ID3D11Texture2D? look10;
    ID3D11RenderTargetView? look10Rtv;

    // One blit of the current frame to an offscreen 10-bit tw x th target like the app (direct = from YUY2 like Draw).
    // timed: returns the GPU ms of the look pass alone; timeAll: of the whole blit (look + scaler); else NaN.
    public unsafe double TestLook(int tw, int th, bool timed, bool direct = false, bool timeAll = false)
    {
        if (look10 == null)
        {
            look10 = dev.CreateTexture2D(new Texture2DDescription(RgbFormat, (uint)tw, (uint)th, 1, 1, BindFlags.RenderTarget));
            look10Rtv = dev.CreateRenderTargetView(look10);
            tsDisjoint ??= dev.CreateQuery(new QueryDescription(QueryType.TimestampDisjoint));
            tsBegin ??= dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
            tsEnd ??= dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
        }
        if (direct) { DirectBlit(look10Rtv!, tw, th, rw, rh, true, Scaler); return double.NaN; }
        if (!timed && !timeAll) { RgbBlit(look10Rtv!, 0, 0, tw, th, srvCur!, Scaler); return double.NaN; }
        ctx.Begin(tsDisjoint!);
        ctx.End(tsBegin!);
        if (timeAll) RgbBlit(look10Rtv!, 0, 0, tw, th, srvCur!, Scaler);
        else LookPass(srvCur!);
        ctx.End(tsEnd!);
        ctx.End(tsDisjoint!);
        ulong* d = stackalloc ulong[2]; ulong t0, t1;
        while (ctx.GetData(tsDisjoint!, (IntPtr)d, 16, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(tsBegin!, (IntPtr)(&t0), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(tsEnd!, (IntPtr)(&t1), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        return ((uint*)d)[2] != 0 ? double.NaN : (t1 - t0) * 1000.0 / d[0];
    }

    // Self-test: texels where the look's output differs from its input (source size)
    public unsafe int TestLookVsSource()
    {
        uint[] Read(ID3D11Texture2D t)
        {
            var o = new uint[rw * rh];
            using var st = dev.CreateTexture2D(new Texture2DDescription(RgbFormat, (uint)rw, (uint)rh, 1, 1, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
            ctx.CopyResource(st, t);
            var map = ctx.Map(st, 0, MapMode.Read);
            fixed (uint* p = o) for (int y = 0; y < rh; y++) Buffer.MemoryCopy((byte*)map.DataPointer + (long)y * map.RowPitch, p + (long)y * rw, rw * 4, rw * 4);
            ctx.Unmap(st, 0);
            return o;
        }
        LookPass(srvCur!);
        var a = Read(rgbCur!); var b = Read(lookTex!); int n = 0;
        for (int i = 0; i < a.Length; i++) if (a[i] != b[i]) n++;
        return n;
    }

    // The 10-bit target as raw R10G10B10A2 words
    public unsafe void TestRead10(uint[] dst, int tw, int th)
    {
        using var st = dev.CreateTexture2D(new Texture2DDescription(RgbFormat, (uint)tw, (uint)th, 1, 1, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
        ctx.CopyResource(st, look10!);
        var map = ctx.Map(st, 0, MapMode.Read);
        try
        {
            fixed (uint* p = dst)
                for (int y = 0; y < th; y++) Buffer.MemoryCopy((byte*)map.DataPointer + (long)y * map.RowPitch, p + (long)y * tw, tw * 4, tw * 4);
        }
        finally { ctx.Unmap(st, 0); }
    }
}
