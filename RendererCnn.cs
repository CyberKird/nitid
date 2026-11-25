using System.Reflection;
using System.Text;
using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Scaler 4: a small learned 2x upscaler (FSRCNN-style, own weights trained on CC0 photos and synthetic text, see
// tools/srtrain). It runs on luma only: conv5x5 1->D, M x conv3x3 D->D (PReLU), a residual from the first layer, conv3x3
// D->4 (the four sub-pixels of each source pixel). The picture itself is Catmull-Rom bicubic RGB plus that learned luma
// detail, so colour comes from the conventional upscale and the network only adds edges and texture. Features are fp16,
// D/4 RGBA16F textures per layer; the last pass writes straight into the target (10-bit) and may be followed by RCAS.
// Only an exact 2x fits the network; any other output size falls back to FSR 1.
sealed partial class Renderer
{
    public volatile bool CnnSharpen; // light RCAS after the network, strength = FSR sharpness setting
    public byte[]? CnnBlob; // self-test only: weights used instead of the embedded cnn.weights (set before the first AI 2x pass)
    int cnnD, cnnM, cnnG;
    ID3D11PixelShader? psC0, psCMid, psCLast, psCOut;
    ID3D11Buffer?[] cbC = [];
    ID3D11Texture2D?[] cTex = [];
    ID3D11ShaderResourceView?[] cSrv = [];
    ID3D11RenderTargetView?[] cRtv = [];
    ID3D11RenderTargetView?[][] cSets = [];  // render target sets: 0 = F0 (kept for the residual), 1 = A, 2 = B
    ID3D11ShaderResourceView?[][] cIn = [];  // shader input sets: t0 = RGB, t1.. = features, t9.. = F0
    int cnnW, cnnH;

    static byte[] EmbeddedBytes(string name)
    {
        using var s = Assembly.GetExecutingAssembly().GetManifestResourceStream(name) ?? throw new InvalidOperationException("missing " + name);
        using var m = new MemoryStream(); s.CopyTo(m); return m.ToArray();
    }

    string CnnHlsl()
    {
        int D = cnnD, G = cnnG;
        var s = new StringBuilder();
        s.Append($"#define D {D}\n#define G {G}\n");
        s.Append(@"
Texture2D Src : register(t0); Texture2D Fi[G] : register(t1); Texture2D F0[G] : register(t9); Texture2D Rs : register(t13);
cbuffer W : register(b0) { float4 w[1024]; };
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
static const float3 L = float3(0.2126, 0.7152, 0.0722);
int2 Clamp(int2 q, Texture2D t) { uint x, y; t.GetDimensions(x, y); return clamp(q, int2(0, 0), int2(x - 1, y - 1)); }
");
        string outStruct = "struct O { " + string.Concat(Enumerable.Range(0, G).Select(g => $"float4 o{g} : SV_Target{g}; ")) + "};\n";
        string fill = string.Concat(Enumerable.Range(0, G).Select(g => $"o.o{g} = a[{g}]; "));
        s.Append(outStruct);
        s.Append(@"
void Act(inout float4 a[G], int n) { [unroll] for (int g = 0; g < G; g++) { float4 k = w[n + G + g]; a[g] += w[n + g]; a[g] = max(a[g], 0) + k * min(a[g], 0); } }
O PS0(V i) {
    int2 p = int2(i.p.xy); float4 a[G]; [unroll] for (int g = 0; g < G; g++) a[g] = 0;
    [unroll] for (int t = 0; t < 25; t++) {
        float y = dot(Src.Load(int3(Clamp(p + int2(t % 5 - 2, t / 5 - 2), Src), 0)).rgb, L);
        [unroll] for (int g = 0; g < G; g++) a[g] += w[t * G + g] * y;
    }
    Act(a, 25 * G); O o; " + fill + @"return o;
}
O PSMid(V i) {
    int2 p = int2(i.p.xy); float4 a[G]; [unroll] for (int g = 0; g < G; g++) a[g] = 0;
    [unroll] for (int t = 0; t < 9; t++) {
        int2 q = Clamp(p + int2(t % 3 - 1, t / 3 - 1), Fi[0]);
        [unroll] for (int g = 0; g < G; g++) {
            float4 v = Fi[g].Load(int3(q, 0));
            [unroll] for (int c = 0; c < D; c++) a[c / 4][c % 4] += dot(w[(t * G + g) * D + c], v);
        }
    }
    Act(a, 9 * G * D); O o; " + fill + @"return o;
}
float4 PSLast(V i) : SV_Target {
    int2 p = int2(i.p.xy); float4 r = w[36 * G];
    [unroll] for (int t = 0; t < 9; t++) {
        int2 q = Clamp(p + int2(t % 3 - 1, t / 3 - 1), Fi[0]);
        [unroll] for (int g = 0; g < G; g++) {
            float4 v = Fi[g].Load(int3(q, 0)) + F0[g].Load(int3(q, 0));
            [unroll] for (int k = 0; k < 4; k++) r[k] += dot(w[(t * G + g) * 4 + k], v);
        }
    }
    return r;
}
float3 Lr(int2 q) { return Src.Load(int3(Clamp(q, Src), 0)).rgb; }
float4 PSOut(V i) : SV_Target {
    uint sw, sh; Src.GetDimensions(sw, sh);
    int2 X = int2(floor(i.t * float2(sw * 2, sh * 2)));
    float2 f = (X & 1) ? 0.25 : 0.75; int2 q0 = (X >> 1) - int2(1 - (X & 1));
    float4 wx = float4(f.x * (-0.5 + f.x * (1.0 - 0.5 * f.x)), 1.0 + f.x * f.x * (-2.5 + 1.5 * f.x), f.x * (0.5 + f.x * (2.0 - 1.5 * f.x)), f.x * f.x * (-0.5 + 0.5 * f.x));
    float4 wy = float4(f.y * (-0.5 + f.y * (1.0 - 0.5 * f.y)), 1.0 + f.y * f.y * (-2.5 + 1.5 * f.y), f.y * (0.5 + f.y * (2.0 - 1.5 * f.y)), f.y * f.y * (-0.5 + 0.5 * f.y));
    float3 c = 0;
    [unroll] for (int j = 0; j < 4; j++) {
        float3 r = 0;
        [unroll] for (int k = 0; k < 4; k++) r += wx[k] * Lr(q0 + int2(k - 1, j - 1));
        c += wy[j] * r;
    }
    float4 d = Rs.Load(int3(X >> 1, 0));
    int s = (X.y & 1) * 2 + (X.x & 1);
    return float4(saturate(c + d[s]), 1);
}");
        return s.ToString();
    }

    unsafe void CnnInit(int fw, int fh)
    {
        if (psC0 == null)
        {
            // weights blob: int32 D, int32 M, then float4 constants per layer (layer 0, M middle layers, last), see tools/srtrain/export.py
            byte[] b = CnnBlob ?? EmbeddedBytes("cnn.weights");
            cnnD = BitConverter.ToInt32(b, 0); cnnM = BitConverter.ToInt32(b, 4); cnnG = cnnD / 4;
            int[] n = [.. new[] { 27 * cnnG }, .. Enumerable.Repeat(9 * cnnG * cnnD + 2 * cnnG, cnnM), 36 * cnnG + 1];
            if (cnnD % 4 != 0 || cnnG > 4 || n.Max() > 1024 || b.Length != 8 + n.Sum() * 16) throw new InvalidDataException("cnn.weights does not match");
            cbC = new ID3D11Buffer?[n.Length];
            int off = 8;
            fixed (byte* p = b)
                for (int i = 0; i < n.Length; off += n[i] * 16, i++)
                    cbC[i] = dev.CreateBuffer(new BufferDescription((uint)(n[i] * 16), BindFlags.ConstantBuffer, ResourceUsage.Immutable), (IntPtr)(p + off));
            string src = CnnHlsl();
            psC0 = dev.CreatePixelShader(Compiler.Compile(src, "PS0", "cnn", "ps_5_0").Span);
            psCMid = dev.CreatePixelShader(Compiler.Compile(src, "PSMid", "cnn", "ps_5_0").Span);
            psCLast = dev.CreatePixelShader(Compiler.Compile(src, "PSLast", "cnn", "ps_5_0").Span);
            psCOut = dev.CreatePixelShader(Compiler.Compile(src, "PSOut", "cnn", "ps_5_0").Span);
        }
        if (cTex.Length > 0 && cnnW == fw && cnnH == fh) return;
        foreach (var d in cSrv.Concat<IDisposable?>(cRtv).Concat(cTex)) d?.Dispose();
        int count = 3 * cnnG + 1; // F0, A, B sets + the sub-pixel texture
        cTex = new ID3D11Texture2D?[count]; cSrv = new ID3D11ShaderResourceView?[count]; cRtv = new ID3D11RenderTargetView?[count];
        for (int i = 0; i < count; i++)
        {
            cTex[i] = dev.CreateTexture2D(new Texture2DDescription(Format.R16G16B16A16_Float, (uint)fw, (uint)fh, 1, 1, BindFlags.ShaderResource | BindFlags.RenderTarget));
            cSrv[i] = dev.CreateShaderResourceView(cTex[i]); cRtv[i] = dev.CreateRenderTargetView(cTex[i]);
        }
        cSets = [.. Enumerable.Range(0, 3).Select(k => cRtv[(k * cnnG)..((k + 1) * cnnG)])];
        // inputs: [t0 RGB (set per call), t1..t4 features of set k, t5..t8 unused, t9..t12 F0, t13 sub-pixels]
        cIn = [.. Enumerable.Range(0, 3).Select(k =>
        {
            var a = new ID3D11ShaderResourceView?[14];
            for (int g = 0; g < cnnG; g++) { a[1 + g] = cSrv[k * cnnG + g]; a[9 + g] = cSrv[g]; }
            a[13] = cSrv[3 * cnnG];
            return a;
        })];
        cnnW = fw; cnnH = fh;
    }

    // src (rw x rh RGB) upscaled 2x into the w x h rectangle at (x, y) of target
    void Cnn(ID3D11RenderTargetView target, int x, int y, int w, int h, ID3D11ShaderResourceView src)
    {
        if (w != 2 * rw || h != 2 * rh) { Fsr(target, x, y, w, h, src); return; }
        CnnInit(rw, rh);
        foreach (var a in cIn) a[0] = src;
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        int layer = 0;
        CnnPass(cSets[0], 0, 0, rw, rh, psC0!, cIn[0], layer++);              // RGB -> F0
        for (int m = 0; m < cnnM; m++)                                       // F0 -> A -> B -> A ...
            CnnPass(cSets[1 + (m & 1)], 0, 0, rw, rh, psCMid!, cIn[m == 0 ? 0 : 2 - (m & 1)], layer++);
        int last = cnnM == 0 ? 0 : 1 + ((cnnM - 1) & 1);
        CnnPass([cRtv[3 * cnnG]], 0, 0, rw, rh, psCLast!, cIn[last], layer);  // (last set + F0) -> sub-pixels
        if (CnnSharpen)
        {
            FsrInit(w, h);
            CnnPass([rtvFsr], 0, 0, w, h, psCOut!, cIn[0], layer);
            Rcas(target, x, y, w, h);
        }
        else CnnPass([target], x, y, w, h, psCOut!, cIn[0], layer);
    }

    void CnnPass(ID3D11RenderTargetView?[] targets, int x, int y, int w, int h, ID3D11PixelShader ps, ID3D11ShaderResourceView?[] inputs, int layer)
    {
        ctx.OMSetRenderTargets(targets!, null);
        ctx.RSSetViewport(x, y, w, h);
        ctx.PSSetShader(ps);
        ctx.PSSetShaderResources(0, inputs!);
        ctx.PSSetConstantBuffer(0, cbC[layer]);
        ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, cnnNone!);
        ctx.OMSetRenderTargets(cnnNoRt!, null);
    }
    readonly ID3D11ShaderResourceView?[] cnnNone = new ID3D11ShaderResourceView?[14];
    readonly ID3D11RenderTargetView?[] cnnNoRt = new ID3D11RenderTargetView?[4];

    // RCAS from fsrTex (already filled) into target, strength = Sharpness, like the second half of Fsr()
    unsafe void Rcas(ID3D11RenderTargetView target, int x, int y, int w, int h)
    {
        uint* c = stackalloc uint[24];
        for (int i = 0; i < 16; i++) c[i] = 0;
        float sharp = MathF.Pow(2f, -Math.Max(0f, Sharpness));
        c[16] = Bits(sharp); uint hs = BitConverter.HalfToUInt16Bits((Half)sharp); c[17] = hs | (hs << 16); c[18] = 0; c[19] = 0;
        c[20] = (uint)x; c[21] = (uint)y; c[22] = (uint)(w - 1); c[23] = (uint)(h - 1);
        ctx.UpdateSubresource(cbFsr!, 0u, null, (IntPtr)c, 0u, 0u);
        FsrPass(target, x, y, w, h, psRcas!, srvFsr!);
    }
}
