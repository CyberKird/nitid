using System.Globalization;
using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Looks: picture enhancement that keeps the game's own colours and tone (no grading, no tint, no vignette). One pixel pass on
// the RGB frame (real or generated) right before the scaler, so every scaler and both paths get exactly the same picture:
//   deband   the 8-bit source steps in skies, fog and dark rooms become smooth 10-bit gradients; only where every sample is
//            within a couple of codes of the pixel (real texture and edges are never touched)
//   clarity  a little more local contrast on 2-5 px texture (not 1 px sharpening, FSR/RCAS does that); luma only, applied by
//            scaling R, G and B by the same factor so hue and saturation stay exactly as they were; large edges are left alone
//            (soft limiter), so no halos
//   LUT      advanced extra: a .cube 3D LUT, trilinear, mixed by the intensity
//   dither   +-1 step of 10 bits after all of it, so the smooth result never contours again
// Runs at source resolution (1920x1080): the 8-bit steps live there, and the scaler then upscales a clean picture instead of
// sharpening the band edges. Intensity 0 (or Off) skips the pass entirely.
sealed partial class Renderer
{
    const string LookHlsl = @"
Texture2D Src : register(t0); Texture3D Lut : register(t1);
SamplerState SL : register(s0);
cbuffer L : register(b0) { float4 A; float4 B; float4 C; float4 D; }; // A: 1/size, clarity, deband threshold. B: lut mix, lut size, dither. C/D: lut domain min, 1/range
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
static const float3 KY = float3(0.2126, 0.7152, 0.0722);
uint Pcg(uint v) { uint s = v * 747796405u + 2891336453u; uint w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u; return (w >> 22u) ^ w; }
float3 S(float2 p) { return Src.SampleLevel(SL, p * A.xy, 0).rgb; } // p in source pixels (centres at +0.5)
float4 PSLook(V i) : SV_Target {
    float2 p = i.p.xy; int2 q = int2(p);
    float3 c0 = Src.Load(int3(q, 0)).rgb, c = c0;
    uint h = Pcg(uint(q.x) | (uint(q.y) << 16));
    float flat = 0;
    if (A.w > 0) {
        // three rings of 4 symmetric samples (a linear gradient averages to itself); a ring counts only while every sample is
        // within the threshold of this pixel and the inner rings were flat too
        float ang = (h & 0xFFFF) * (6.2831853 / 65536.0), jit = 0.5 + 0.5 * ((h >> 16) & 0xFF) / 255.0;
        float3 sum = c0; float n = 1, w = 1;
        [unroll] for (int k = 0; k < 3; k++) {
            float r = jit * (k == 0 ? 6.0 : k == 1 ? 13.0 : 26.0);
            float2 d = float2(cos(ang), sin(ang)) * r, e = float2(-d.y, d.x);
            float3 s1 = S(p + d), s2 = S(p - d), s3 = S(p + e), s4 = S(p - e);
            float3 m = max(max(abs(s1 - c0), abs(s2 - c0)), max(abs(s3 - c0), abs(s4 - c0)));
            w = min(w, saturate(2.0 - max(m.r, max(m.g, m.b)) / A.w));
            if (k == 0) flat = w;
            sum += (s1 + s2 + s3 + s4) * w; n += 4 * w;
            ang += 2.39996;
        }
        c = sum / n;
    }
    if (B.x > 0) {
        float3 u = saturate((c - C.xyz) * D.xyz);
        c = lerp(c, Lut.SampleLevel(SL, u * ((B.y - 1) / B.y) + 0.5 / B.y, 0).rgb, B.x);
    }
    if (A.z > 0) {
        // band-pass of the source luma: 3x3 tent (4 bilinear taps on texel corners) minus a ~5 px blur
        float b1 = dot(S(p + float2(-0.5, -0.5)) + S(p + float2(0.5, -0.5)) + S(p + float2(-0.5, 0.5)) + S(p + float2(0.5, 0.5)), KY) * 0.25;
        float3 ring = S(p + float2(2.5, 0)) + S(p + float2(-2.5, 0)) + S(p + float2(0, 2.5)) + S(p + float2(0, -2.5))
                    + S(p + float2(1.8, 1.8)) + S(p + float2(-1.8, 1.8)) + S(p + float2(1.8, -1.8)) + S(p + float2(-1.8, -1.8));
        float b2 = dot(ring, KY) * (0.75 / 8.0) + b1 * 0.25;
        // contrast relative to the local mean, so dark and saturated colours (low luma) change as little as bright ones;
        // soft limiter: texture around a few % gets about +A.z x itself, large edges (HUD, silhouettes) almost nothing
        float d = (b1 - b2) / max(b2, 0.03);
        d = sign(d) * max(abs(d) - 0.006, 0);                         // coring: grain and compression noise are not boosted
        const float T2 = 0.06 * 0.06;
        float g = 1.0 + A.z * d * T2 / (T2 + d * d) * (1.0 - flat);   // flat areas: nothing (keeps debanded skies smooth)
        float mx = max(c.r, max(c.g, c.b));
        c *= min(g, 1.0 / max(mx, 1e-4)); // the same factor on R, G and B: hue and saturation stay exactly as they were, never clips
    }
    if (B.z > 0) {
        uint h2 = Pcg(h ^ 0x9E3779B9u);
        c += (((h2 & 0xFFFF) + (h2 >> 16)) / 65535.0 - 1.0) * (B.z / 1023.0); // triangular, +-1 step of 10 bits
    }
    return float4(saturate(c), 1);
}";

    // Looks preset (Looks.Names) and intensity 0..1, pushed from Settings
    public volatile int Look;
    public volatile float LookAmount;
    public bool LookAlways; // self-test only: run the pass even when it would change nothing (bit-exactness check)
    ID3D11PixelShader? psLook;
    ID3D11Buffer? cbLook;
    ID3D11Texture2D? lookTex;
    ID3D11ShaderResourceView? srvLook;
    ID3D11RenderTargetView? rtvLook;
    int lookW, lookH;
    ID3D11Texture3D? lutTex;
    ID3D11ShaderResourceView? srvLut;
    Looks.Cube? lut;
    readonly ID3D11ShaderResourceView?[] lookIn = new ID3D11ShaderResourceView?[2], lookNone = new ID3D11ShaderResourceView?[2];
    readonly ID3D11SamplerState[] lookSamp = new ID3D11SamplerState[1];

    // (clarity gain, deband threshold, LUT mix, dither); all zero = the pass would change nothing
    (float clarity, float thr, float mix, float dither) LookParams()
    {
        float a = Math.Clamp(LookAmount, 0f, 1f);
        if (float.IsNaN(a) || a <= 0) return default;
        return Look switch
        {
            Looks.Faithful => (1.1f * a, (2f + a) / 255f, 0f, 1f), // smooth gradients at any intensity, clarity follows it
            Looks.Deband => (0f, 3f / 255f * a, 0f, 1f),
            Looks.Lut when srvLut != null => (0f, 2f / 255f * a, a, 1f),
            _ => default,
        };
    }

    bool LookActive() { var p = LookParams(); return LookAlways || p.clarity > 0 || p.thr > 0 || p.mix > 0; }

    // src (rw x rh) through the look into lookTex; returns what the scaler should read
    unsafe ID3D11ShaderResourceView LookPass(ID3D11ShaderResourceView src)
    {
        if (psLook == null)
        {
            psLook = dev.CreatePixelShader(Compiler.Compile(LookHlsl, "PSLook", "look", "ps_5_0").Span);
            cbLook = dev.CreateBuffer(new BufferDescription(64, BindFlags.ConstantBuffer));
            lookSamp[0] = linear;
        }
        if (lookTex == null || lookW != rw || lookH != rh)
        {
            srvLook?.Dispose(); rtvLook?.Dispose(); lookTex?.Dispose();
            lookTex = dev.CreateTexture2D(new Texture2DDescription(RgbFormat, (uint)rw, (uint)rh, 1, 1, BindFlags.ShaderResource | BindFlags.RenderTarget));
            srvLook = dev.CreateShaderResourceView(lookTex); rtvLook = dev.CreateRenderTargetView(lookTex);
            lookW = rw; lookH = rh;
        }
        var (clarity, thr, mix, dither) = LookParams();
        var cube = lut;
        float* c = stackalloc float[16];
        c[0] = 1f / rw; c[1] = 1f / rh; c[2] = clarity; c[3] = thr;
        c[4] = mix; c[5] = cube?.N ?? 2; c[6] = dither; c[7] = 0;
        for (int k = 0; k < 3; k++) { c[8 + k] = cube?.Lo[k] ?? 0; c[12 + k] = 1f / ((cube?.Hi[k] ?? 1) - (cube?.Lo[k] ?? 0)); }
        c[11] = c[15] = 0;
        ctx.UpdateSubresource(cbLook!, 0u, null, (IntPtr)c, 0u, 0u);
        ctx.OMSetRenderTargets(rtvLook!);
        ctx.RSSetViewport(0, 0, rw, rh);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(psLook);
        lookIn[0] = src; lookIn[1] = srvLut;
        ctx.PSSetShaderResources(0, lookIn);
        ctx.PSSetSamplers(0, lookSamp);
        ctx.PSSetConstantBuffer(0, cbLook);
        ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, lookNone);
        lookIn[0] = null;
        return srvLook!;
    }

    // Load a .cube file (null or unreadable = no LUT). Any thread: the texture is made here, swapped in under Gate.
    public unsafe string? SetLut(string? path)
    {
        Looks.Cube? cube = null; string? error = null;
        if (!string.IsNullOrEmpty(path))
            try { cube = Looks.Cube.Load(path); } catch (Exception e) { error = e.Message; }
        ID3D11Texture3D? tex = null; ID3D11ShaderResourceView? srv = null;
        if (cube != null)
        {
            var half = new Half[cube.Data.Length / 3 * 4];
            for (int i = 0, j = 0; i < cube.Data.Length; i += 3, j += 4)
            { half[j] = (Half)cube.Data[i]; half[j + 1] = (Half)cube.Data[i + 1]; half[j + 2] = (Half)cube.Data[i + 2]; half[j + 3] = (Half)1f; }
            fixed (Half* p = half)
            {
                uint n = (uint)cube.N;
                tex = dev.CreateTexture3D(new Texture3DDescription(Format.R16G16B16A16_Float, n, n, n, 1, BindFlags.ShaderResource),
                    [new SubresourceData((IntPtr)p, n * 8, n * n * 8)]);
            }
            srv = dev.CreateShaderResourceView(tex);
        }
        lock (Gate)
        {
            srvLut?.Dispose(); lutTex?.Dispose();
            lutTex = tex; srvLut = srv; lut = cube;
        }
        return error;
    }
}

static class Looks
{
    public const int Off = 0, Faithful = 1, Deband = 2, Lut = 3;
    public static readonly string[] Names = ["Off", "Faithful+", "Deband", "LUT"];
    public static readonly string[] Descriptions = [
        "Off (the game exactly as captured)",
        "Faithful+ (smooth gradients + a little texture clarity, colours unchanged)",
        "Deband (only smooths 8-bit banding in skies, fog and dark rooms)",
        "LUT (advanced: your own .cube colour LUT)",
    ];
    public const float DefaultAmount = 0.5f;

    // .cube files: a "luts" folder next to the exe, then %APPDATA%\ElgatoPreview\luts
    public static string[] LutDirs() => [Path.Combine(AppContext.BaseDirectory, "luts"),
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "luts")];
    public static string[] LutFiles()
    {
        var list = new List<string>();
        foreach (var d in LutDirs())
            try { if (Directory.Exists(d)) list.AddRange(Directory.GetFiles(d, "*.cube").Select(Path.GetFileName).OfType<string>()); } catch { }
        return list.Distinct(StringComparer.OrdinalIgnoreCase).OrderBy(n => n, StringComparer.OrdinalIgnoreCase).ToArray();
    }
    public static string? LutPath(string name)
    {
        if (string.IsNullOrEmpty(name) || name.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) return null; // a bare file name only
        return LutDirs().Select(d => Path.Combine(d, name)).FirstOrDefault(File.Exists);
    }

    // U: Off -> Faithful+ -> Deband -> LUT (only when a .cube file exists) -> Off
    public static void Cycle(Settings s)
    {
        int next = (s.Look + 1) % Names.Length;
        if (next == Lut && LutPath(s.LookLut) == null)
        {
            var files = LutFiles();
            if (files.Length == 0) next = Off; else s.LookLut = files[0];
        }
        s.Look = next;
    }

    public static string Label(Settings s) => s.Look == Off ? "off"
        : $"{(s.Look == Lut ? "LUT " + Path.GetFileNameWithoutExtension(s.LookLut) : Names[s.Look])} {Math.Round(s.LookAmount * 100)}%";

    // Settings -> renderer; the LUT file is (re)loaded only when its name changes
    static string loaded = "";
    public static void Push(Renderer r, Settings s)
    {
        r.LookAmount = s.LookAmount;
        string want = s.Look == Lut ? s.LookLut : "";
        if (want != loaded) { loaded = want; r.SetLut(LutPath(want)); }
        r.Look = s.Look;
    }

    // Adobe/Resolve .cube 3D LUT: LUT_3D_SIZE N, optional DOMAIN_MIN/DOMAIN_MAX, N^3 lines "r g b" with red changing fastest
    public sealed class Cube
    {
        public int N;
        public float[] Lo = [0, 0, 0], Hi = [1, 1, 1];
        public float[] Data = [];

        public static Cube Load(string path)
        {
            var c = new Cube();
            var vals = new List<float>();
            foreach (var raw in File.ReadLines(path))
            {
                var line = raw.Trim();
                if (line.Length == 0 || line[0] == '#') continue;
                var parts = line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
                if (char.IsLetter(line[0]))
                {
                    if (parts[0] == "LUT_3D_SIZE") c.N = int.Parse(parts[1], CultureInfo.InvariantCulture);
                    else if (parts[0] == "LUT_1D_SIZE") throw new InvalidDataException("1D LUTs are not supported");
                    else if (parts[0] == "DOMAIN_MIN" && parts.Length >= 4) c.Lo = parts[1..4].Select(F).ToArray();
                    else if (parts[0] == "DOMAIN_MAX" && parts.Length >= 4) c.Hi = parts[1..4].Select(F).ToArray();
                    continue;
                }
                if (parts.Length < 3) throw new InvalidDataException("bad line: " + line);
                vals.Add(F(parts[0])); vals.Add(F(parts[1])); vals.Add(F(parts[2]));
            }
            if (c.N is < 2 or > 129) throw new InvalidDataException("LUT_3D_SIZE missing or out of range");
            if (vals.Count != c.N * c.N * c.N * 3) throw new InvalidDataException($"expected {c.N * c.N * c.N} entries, found {vals.Count / 3}");
            for (int k = 0; k < 3; k++) if (!(c.Hi[k] > c.Lo[k])) throw new InvalidDataException("bad DOMAIN_MIN/MAX");
            c.Data = vals.ToArray();
            return c;
        }
        static float F(string s) => float.Parse(s, NumberStyles.Float, CultureInfo.InvariantCulture);
    }
}
