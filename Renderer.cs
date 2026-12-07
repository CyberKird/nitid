using System.Diagnostics;
using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

sealed partial class Renderer : IDisposable
{
    // NV12 path: two planes. YUY2 path (what the HD60 S offers): one RGBA8 texture, each texel = Y0 U Y1 V, read with Load (no converter MFT in between).
    const string Hlsl = @"
Texture2D Y : register(t0); Texture2D UV : register(t1);
SamplerState SL : register(s0); SamplerState SC : register(s1);
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
V VS(uint id : SV_VertexID) { V o; float2 t = float2((id << 1) & 2, id & 2); o.t = t; o.p = float4(t * float2(2, -2) + float2(-1, 1), 0, 1); return o; }
float3 Rgb(float y, float u, float v) {
    y = (y - 16.0 / 255.0) * (255.0 / 219.0);
    float2 c = (float2(u, v) - 128.0 / 255.0) * (255.0 / 224.0);
    return saturate(float3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x));
}
float4 PS(V i) : SV_Target { float2 c = UV.Sample(SC, i.t).rg; return float4(Rgb(Y.Sample(SL, i.t).r, c.x, c.y), 1); }
float Ly(int2 q) {
    uint w, h; Y.GetDimensions(w, h);
    q = clamp(q, int2(0, 0), int2(w * 2 - 1, h - 1));
    float4 t = Y.Load(int3(q.x >> 1, q.y, 0));
    return (q.x & 1) ? t.b : t.r;
}
float2 Cc(int2 k) {
    uint w, h; Y.GetDimensions(w, h);
    return Y.Load(int3(clamp(k, int2(0, 0), int2(w - 1, h - 1)), 0)).ga;
}
// mode 0 = Catmull-Rom bicubic luma, 1 = pixel-exact, 2 = bilinear luma. Chroma is 4:2:2 (half width): interpolated unless pixel-exact.
float4 Yuy(V i, int mode) {
    uint w, h; Y.GetDimensions(w, h);
    float2 p = i.t * float2(w * 2, h);
    int2 q = (int2)floor(p);
    float2 p0 = p - 0.5; int2 q0 = (int2)floor(p0); float2 f = p0 - floor(p0);
    float l;
    if (mode == 1) l = Ly(q);
    else if (mode == 2) l = lerp(lerp(Ly(q0), Ly(q0 + int2(1, 0)), f.x), lerp(Ly(q0 + int2(0, 1)), Ly(q0 + int2(1, 1)), f.x), f.y);
    else {
        float4 wx = float4(f.x * (-0.5 + f.x * (1.0 - 0.5 * f.x)), 1.0 + f.x * f.x * (-2.5 + 1.5 * f.x), f.x * (0.5 + f.x * (2.0 - 1.5 * f.x)), f.x * f.x * (-0.5 + 0.5 * f.x));
        float4 wy = float4(f.y * (-0.5 + f.y * (1.0 - 0.5 * f.y)), 1.0 + f.y * f.y * (-2.5 + 1.5 * f.y), f.y * (0.5 + f.y * (2.0 - 1.5 * f.y)), f.y * f.y * (-0.5 + 0.5 * f.y));
        l = 0;
        [unroll] for (int j = 0; j < 4; j++) {
            float r = 0;
            [unroll] for (int k = 0; k < 4; k++) r += wx[k] * Ly(q0 + int2(k - 1, j - 1));
            l += wy[j] * r;
        }
    }
    float2 c;
    if (mode == 1) c = Cc(int2(q.x >> 1, q.y));
    else {
        // chroma sample i sits on luma sample 2i (co-sited 4:2:2), so luma pixel x is at chroma position x / 2
        float2 cp = float2((p.x - 0.5) * 0.5, p.y - 0.5); int2 k0 = (int2)floor(cp); float2 cf = cp - floor(cp);
#if CHROMA_CR
        // Catmull-Rom on the chroma grid. At 1:1 this is exactly Microsoft's 4:2:2 -> 4:4:4 rule: even pixels take the
        // chroma sample, odd pixels (9 (c[i] + c[i+1]) - (c[i-1] + c[i+2])) / 16, rows untouched (vertical is already full).
        float4 cx = float4(cf.x * (-0.5 + cf.x * (1.0 - 0.5 * cf.x)), 1.0 + cf.x * cf.x * (-2.5 + 1.5 * cf.x), cf.x * (0.5 + cf.x * (2.0 - 1.5 * cf.x)), cf.x * cf.x * (-0.5 + 0.5 * cf.x));
        if (cf.y == 0) {
            c = cx.x * Cc(k0 + int2(-1, 0)) + cx.y * Cc(k0) + cx.z * Cc(k0 + int2(1, 0)) + cx.w * Cc(k0 + int2(2, 0));
        } else {
            float4 cy = float4(cf.y * (-0.5 + cf.y * (1.0 - 0.5 * cf.y)), 1.0 + cf.y * cf.y * (-2.5 + 1.5 * cf.y), cf.y * (0.5 + cf.y * (2.0 - 1.5 * cf.y)), cf.y * cf.y * (-0.5 + 0.5 * cf.y));
            c = 0;
            [unroll] for (int j = 0; j < 4; j++) {
                float2 r = 0;
                [unroll] for (int k = 0; k < 4; k++) r += cx[k] * Cc(k0 + int2(k - 1, j - 1));
                c += cy[j] * r;
            }
        }
#else
        c = lerp(lerp(Cc(k0), Cc(k0 + int2(1, 0)), cf.x), lerp(Cc(k0 + int2(0, 1)), Cc(k0 + int2(1, 1)), cf.x), cf.y);
#endif
    }
    return float4(Rgb(l, c.x, c.y), 1);
}
float4 PSYc(V i) : SV_Target { return Yuy(i, 0); }
float4 PSYp(V i) : SV_Target { return Yuy(i, 1); }
float4 PSYl(V i) : SV_Target { return Yuy(i, 2); }";

    readonly ID3D11Device dev;
    readonly ID3D11DeviceContext ctx;
    readonly IDXGISwapChain1 sc;
    readonly ID3D11VertexShader vs;
    readonly ID3D11PixelShader psNv12, psYuyPoint;
    // YUY2 converters with bilinear chroma [0] and Catmull-Rom chroma [1] (ChromaCubic)
    readonly ID3D11PixelShader[] yuyCubic = new ID3D11PixelShader[2], yuyLinear = new ID3D11PixelShader[2];
    ID3D11PixelShader psYuyCubic => yuyCubic[ChromaCubic ? 1 : 0];
    ID3D11PixelShader psYuyLinear => yuyLinear[ChromaCubic ? 1 : 0];
    // 4:2:2 chroma to full width with Catmull-Rom (Microsoft's rule) instead of bilinear: sharper colour edges
    public volatile bool ChromaCubic = true;
    readonly ID3D11SamplerState point, linear;
    readonly ID3D11ShaderResourceView?[] srvs = new ID3D11ShaderResourceView?[2];
    readonly ID3D11SamplerState[] samplers = new ID3D11SamplerState[2];
    ID3D11RenderTargetView? rtv;
    ID3D11Texture2D? yTex, uvTex;
    int bw, bh, vw, vh;
    bool vYuy2;
    volatile int tw, th;
    public volatile bool Vsync;
    // Exclusive fullscreen on the capture thread (the driver's frame generation, AFMF on RX 6000, only hooks exclusive fullscreen)
    volatile bool wantFs;
    bool isFs;
    public bool Exclusive { set => wantFs = value; }
    public volatile int Scaler; // 0 = bicubic, 1 = pixel-exact, 2 = bilinear, 3 = AMD FSR 1 (RendererFsr.cs), 4 = learned 2x (RendererCnn.cs)

    public Renderer(IntPtr hwnd, int w, int h)
    {
        using var factory = DXGI.CreateDXGIFactory1<IDXGIFactory6>();
        // the real graphics card (any maker), not a software or virtual adapter (Meta, Parsec): see Adapters
        using (var adapter = Adapters.Open(factory))
        {
            D3D11.D3D11CreateDevice(adapter, DriverType.Unknown, DeviceCreationFlags.BgraSupport,
                new[] { FeatureLevel.Level_11_1, FeatureLevel.Level_11_0 }, out dev!, out ctx!).CheckError();
        }
        using (var dxgi = dev.QueryInterface<IDXGIDevice1>()) { dxgi.MaximumFrameLatency = 1; dxgi.GPUThreadPriority = 7; }

        tw = bw = Math.Max(1, w); th = bh = Math.Max(1, h);
        sc = CreateSwapChain(factory, hwnd); // RendererLatency.cs: the waitable option is tried first, then the plain chain
        InitWaitable();
        factory.MakeWindowAssociation(hwnd, WindowAssociationFlags.IgnoreAll);
        MakeRtv();

        vs = dev.CreateVertexShader(Compiler.Compile(Hlsl, "VS", "s", "vs_5_0").Span);
        psNv12 = dev.CreatePixelShader(Compiler.Compile(Hlsl, "PS", "s", "ps_5_0").Span);
        psYuyPoint = dev.CreatePixelShader(Compiler.Compile("#define CHROMA_CR 0\n" + Hlsl, "PSYp", "s", "ps_5_0").Span);
        for (int k = 0; k < 2; k++)
        {
            string src = "#define CHROMA_CR " + k + "\n" + Hlsl;
            yuyCubic[k] = dev.CreatePixelShader(Compiler.Compile(src, "PSYc", "s", "ps_5_0").Span);
            yuyLinear[k] = dev.CreatePixelShader(Compiler.Compile(src, "PSYl", "s", "ps_5_0").Span);
        }
        point = dev.CreateSamplerState(new SamplerDescription(Filter.MinMagMipPoint, TextureAddressMode.Clamp, TextureAddressMode.Clamp, TextureAddressMode.Clamp));
        linear = dev.CreateSamplerState(new SamplerDescription(Filter.MinMagMipLinear, TextureAddressMode.Clamp, TextureAddressMode.Clamp, TextureAddressMode.Clamp));
        samplers[1] = linear; // chroma is half-res: always filtered
    }

    // Full-size RGB frames, in-between frames, the FSR intermediate and the swap chain: 10 bits per channel, so the YUV to
    // RGB conversion, the warp and the upscale keep their in-between values instead of rounding to 8 bits (less banding in
    // skies and shadows on the user's 10 bpc desktop)
    public const Format RgbFormat = Format.R10G10B10A2_UNorm;

    public void SetTarget(int w, int h) { tw = Math.Max(1, w); th = Math.Max(1, h); }

    // The monitor the window is on (for DisplayClock); null while DXGI cannot tell
    public IDXGIOutput? Output() { try { return sc.GetContainingOutput(); } catch { return null; } }

    void MakeRtv()
    {
        using var bb = sc.GetBuffer<ID3D11Texture2D>(0);
        rtv = dev.CreateRenderTargetView(bb);
    }

    void Textures(int fw, int fh, bool yuy2)
    {
        if (yTex != null && vw == fw && vh == fh && vYuy2 == yuy2) return;
        srvs[0]?.Dispose(); srvs[1]?.Dispose(); srvs[1] = null; yTex?.Dispose(); uvTex?.Dispose(); uvTex = null;
        if (yuy2)
            yTex = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8B8A8_UNorm, (uint)fw / 2, (uint)fh, 1, 1, BindFlags.ShaderResource,
                ResourceUsage.Dynamic, CpuAccessFlags.Write)); // Map + one copy: measured 1.0 -> 0.7 ms per frame vs UpdateSubresource
        else
        {
            yTex = dev.CreateTexture2D(new Texture2DDescription(Format.R8_UNorm, (uint)fw, (uint)fh, 1, 1, BindFlags.ShaderResource));
            uvTex = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8_UNorm, (uint)fw / 2, (uint)fh / 2, 1, 1, BindFlags.ShaderResource));
            srvs[1] = dev.CreateShaderResourceView(uvTex);
        }
        srvs[0] = dev.CreateShaderResourceView(yTex);
        vw = fw; vh = fh; vYuy2 = yuy2;
    }

    // The frame into yTex (uvTex for NV12)
    unsafe void Upload(IntPtr data, int pitch, int fh, bool yuy2)
    {
        if (yuy2)
        {
            var m = ctx.Map(yTex!, 0, MapMode.WriteDiscard);
            if (m.RowPitch == pitch) Buffer.MemoryCopy((void*)data, (void*)m.DataPointer, (long)pitch * fh, (long)pitch * fh);
            else for (int y = 0; y < fh; y++) Buffer.MemoryCopy((byte*)data + (long)y * pitch, (byte*)m.DataPointer + (long)y * m.RowPitch, m.RowPitch, pitch);
            ctx.Unmap(yTex!, 0);
            return;
        }
        ctx.UpdateSubresource(yTex!, 0u, null, data, (uint)pitch, 0u);
        if (!yuy2) ctx.UpdateSubresource(uvTex!, 0u, null, data + pitch * fh, (uint)pitch, 0u);
    }

    void Resize()
    {
        bool fsChange = wantFs != isFs;
        if (tw == bw && th == bh && !fsChange) return;
        ctx.ClearState();
        rtv?.Dispose();
        try
        {
            if (fsChange) { bool target = wantFs; sc.SetFullscreenState(target, null).CheckError(); isFs = target; }
            sc.ResizeBuffers(0, (uint)tw, (uint)th, Format.Unknown, ScFlags).CheckError();
            bw = tw; bh = th; ResetWaitable();
        }
        catch { wantFs = isFs; } // driver refused: keep the current mode and keep drawing
        finally { MakeRtv(); }
    }

    // No signal: a flip-model window that never presents is invisible, so show black. Capture thread only.
    public void Black()
    {
        lastKind = 0; lastPresent = Stopwatch.GetTimestamp();
        Resize();
        ctx.OMSetRenderTargets(rtv!);
        ctx.ClearRenderTargetView(rtv!, new Vortice.Mathematics.Color4(0f, 0f, 0f, 1f));
        DrawOverlay();
        sc.Present(1u, PresentFlags.None);
    }

    // Called only from the capture thread; data = YUY2 (packed) or NV12 (Y plane then interleaved UV)
    public void Draw(IntPtr data, int pitch, int fw, int fh, bool yuy2)
    {
        lastKind = 1; lastFw = fw; lastFh = fh; lastYuy2 = yuy2; lastPresent = Stopwatch.GetTimestamp();
        Textures(fw, fh, yuy2);
        Resize();
        Upload(data, pitch, fh, yuy2);
        DenoiseFrame(fw, fh, yuy2);
        WaitFrame(10);
        DirectBlit(rtv!, bw, bh, fw, fh, yuy2, Scaler);
        DrawOverlay();
        if (LatLog.On || LatLog.Marker) DrawMarker(++MarkerSeq);
        sc.Present(Vsync ? 1u : 0u, Vsync ? PresentFlags.None : PresentFlags.AllowTearing);
    }

    // The uploaded frame scaled into target (tw x th), letterboxed. FSR and the learned scaler need RGB first: convert into rgbCur.
    void DirectBlit(ID3D11RenderTargetView target, int tw, int th, int fw, int fh, bool yuy2, int mode)
    {
        float s = Math.Min((float)tw / fw, (float)th / fh);
        int dw = (int)(fw * s), dh = (int)(fh * s);
        if (dw != tw || dh != th) ctx.ClearRenderTargetView(target, new Vortice.Mathematics.Color4(0f, 0f, 0f, 1f));
        if (mode >= 3 || LookActive()) // Looks (Looks.cs) also needs the RGB frame
        {
            FgResources(fw, fh);
            ToRgb(fw, fh, yuy2);
            RgbBlit(target, (tw - dw) / 2, (th - dh) / 2, dw, dh, srvCur!, mode);
            return;
        }
        ctx.OMSetRenderTargets(target);
        ctx.RSSetViewport((tw - dw) / 2, (th - dh) / 2, dw, dh);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(yuy2 ? mode switch { 1 => psYuyPoint, 2 => psYuyLinear, _ => psYuyCubic } : psNv12);
        ctx.PSSetShaderResources(0, Src!);
        samplers[0] = mode == 1 ? point : linear;
        ctx.PSSetSamplers(0, samplers);
        ctx.Draw(3u, 0u);
    }

    // The uploaded frame converted to RGB at native size into rgbCur.
    // Catmull-Rom at 1:1 is the identity for luma and interpolates the 4:2:2 chroma.
    void ToRgb(int fw, int fh, bool yuy2)
    {
        samplers[0] = linear;
        ctx.PSSetSamplers(0, samplers);
        ctx.OMSetRenderTargets(rtvCur!); ctx.RSSetViewport(0, 0, fw, fh);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList); ctx.VSSetShader(vs);
        ctx.PSSetShaderResources(0, Src!); ctx.PSSetShader(yuy2 ? psYuyCubic : psNv12); ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, none); // no per-frame allocation
    }

    public void Dispose() { sc.Dispose(); ctx.Dispose(); dev.Dispose(); }

    // ---------------- frame generation ----------------
    // Real frames are converted to RGB at native size (two textures: previous and current). The model gets both at half size
    // (960x544, 1080 rows padded to 1088) and returns flow + blend mask at that size; the in-between frame is warped and blended
    // here from the full-size frames, so only the motion estimate is half resolution, never the picture.
    public const int HalfW = 960, HalfH = 544;
    const string FgHlsl = @"
Texture2D T0 : register(t0); Texture2D T1 : register(t1); Texture2D Fl : register(t2); Texture2D Mk : register(t3);
SamplerState SL : register(s0);
cbuffer C : register(b0) { float2 src; float steady; float tol; float s0; float s1; float tb; float tt; float4 mk; float4 rects[8]; }; // mk.x masks, mk.y the frame's moment
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSHalf(V i) : SV_Target { return T0.SampleLevel(SL, float2(i.t.x, i.t.y * 1088.0 / 1080.0), 0); } // 2x2 average, bottom rows clamp
float Mx(float3 v) { return max(max(v.x, v.y), v.z); }
// Catmull-Rom sample in 9 bilinear fetches (the usual trick: weights folded into offsets), clamped to the texture
float3 Cr(Texture2D T, float2 uv) {
    float2 sz = src; float2 p = uv * sz - 0.5; float2 f = p - floor(p); float2 c = floor(p) + 0.5;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f)), w1 = 1.0 + f * f * (-2.5 + 1.5 * f), w2 = f * (0.5 + f * (2.0 - 1.5 * f)), w3 = f * f * (-0.5 + 0.5 * f);
    float2 w12 = w1 + w2, o12 = c + w2 / w12;
    float2 t0 = (c - 1.0) / sz, t3 = (c + 2.0) / sz, t12 = o12 / sz;
    float3 r = 0;
    r += (T.SampleLevel(SL, float2(t0.x, t0.y), 0).rgb * w0.x + T.SampleLevel(SL, float2(t12.x, t0.y), 0).rgb * w12.x + T.SampleLevel(SL, float2(t3.x, t0.y), 0).rgb * w3.x) * w0.y;
    r += (T.SampleLevel(SL, float2(t0.x, t12.y), 0).rgb * w0.x + T.SampleLevel(SL, float2(t12.x, t12.y), 0).rgb * w12.x + T.SampleLevel(SL, float2(t3.x, t12.y), 0).rgb * w3.x) * w12.y;
    r += (T.SampleLevel(SL, float2(t0.x, t3.y), 0).rgb * w0.x + T.SampleLevel(SL, float2(t12.x, t3.y), 0).rgb * w12.x + T.SampleLevel(SL, float2(t3.x, t3.y), 0).rgb * w3.x) * w3.y;
    return saturate(r);
}
float4 PSMid(V i) : SV_Target {
    float2 px = i.p.xy;                                   // pixel centre, full size
    float2 fuv = float2(px.x / src.x, px.y / 1088.0 * (src.y / 1080.0));
    float4 f = Fl.SampleLevel(SL, fuv, 0) * 2.0;         // half-size pixels -> full-size pixels
    float m = Mk.SampleLevel(SL, fuv, 0).r;
    // Retiming (one model run per real pair): the flow was estimated for moment tb and is scaled to moment tt (linear motion),
    // the blend weight moves toward the nearer real frame. tb == tt leaves both unchanged.
    f.xy *= s0; f.zw *= s1;
    float wa = m * (1.0 - tt) / max(1.0 - tb, 1e-3), wb = (1.0 - m) * tt / max(tb, 1e-3);
    m = wa / max(wa + wb, 1e-6);
    // Detail: bilinear warping plus a soft 50/50 blend kept only 78% of a real frame's fine detail on the user's GTA clips
    // (skin and hair looked like plastic). Catmull-Rom warping and a twice as decisive blend weight keep ~100%.
    m = saturate((m - 0.5) * 2.0 + 0.5);
    // Past the newest real frame (low lag): only B can be moved forward along the motion (s1 < 0); A is left out
    if (tt > 1.0) m = 0.0;
    float3 a = Cr(T0, (px + f.xy) / src);
    float3 b = Cr(T1, (px + f.zw) / src);
    float3 o = a * m + b * (1.0 - m);
    // Masks (MaskEditor): inside, the nearest real frame (8 px feathered edge), so fixed overlays do not smear
    float keepReal = 0;
    for (int r = 0; r < (int)mk.x; r++) {
        float2 d = min(px - rects[r].xy * src, rects[r].zw * src - px);
        keepReal = max(keepReal, saturate(min(d.x, d.y) / 8.0));
    }
    if (keepReal > 0) o = lerp(o, mk.y >= 0.5 ? T1.Load(int3(int2(px), 0)).rgb : T0.Load(int3(int2(px), 0)).rgb, keepReal);
    if (steady > 0.5) {
        // Pixels that did not change between the two real frames (HUD, minimap, subtitles) are kept, not warped along
        // with the scene behind them. 3x3 neighbourhood so moving edges never count as still. Only where the warp would
        // put something clearly different there: in soft, low-contrast moving areas A and B also look alike, and there
        // the warp is right (measured: copying them cost 3.5 dB on a panning photo).
        int2 q = int2(px); float d = 0;
        [unroll] for (int y = -1; y <= 1; y++) [unroll] for (int x = -1; x <= 1; x++)
            d = max(d, Mx(abs(T0.Load(int3(q + int2(x, y), 0)).rgb - T1.Load(int3(q + int2(x, y), 0)).rgb)));
        float3 still = tt > 1.0 ? T1.Load(int3(q, 0)).rgb : (T0.Load(int3(q, 0)).rgb + T1.Load(int3(q, 0)).rgb) * 0.5;
        float keep = (1.0 - saturate((d - tol) / tol)) * saturate((Mx(abs(o - still)) - 3.0 * tol) / tol);
        o = lerp(o, still, keep);
    }
    return float4(o, 1);
}
float3 Lr(int2 q) { uint w, h; T0.GetDimensions(w, h); return T0.Load(int3(clamp(q, int2(0, 0), int2(w - 1, h - 1)), 0)).rgb; }
float4 Scale(V i, int mode) {
    uint w, h; T0.GetDimensions(w, h);
    float2 p = i.t * float2(w, h);
    if (mode == 1) return float4(Lr(int2(floor(p))), 1);
    float2 p0 = p - 0.5; int2 q0 = (int2)floor(p0); float2 f = p0 - floor(p0);
    if (mode == 2) return float4(lerp(lerp(Lr(q0), Lr(q0 + int2(1, 0)), f.x), lerp(Lr(q0 + int2(0, 1)), Lr(q0 + int2(1, 1)), f.x), f.y), 1);
    float4 wx = float4(f.x * (-0.5 + f.x * (1.0 - 0.5 * f.x)), 1.0 + f.x * f.x * (-2.5 + 1.5 * f.x), f.x * (0.5 + f.x * (2.0 - 1.5 * f.x)), f.x * f.x * (-0.5 + 0.5 * f.x));
    float4 wy = float4(f.y * (-0.5 + f.y * (1.0 - 0.5 * f.y)), 1.0 + f.y * f.y * (-2.5 + 1.5 * f.y), f.y * (0.5 + f.y * (2.0 - 1.5 * f.y)), f.y * f.y * (-0.5 + 0.5 * f.y));
    float3 c = 0;
    [unroll] for (int j = 0; j < 4; j++) {
        float3 r = 0;
        [unroll] for (int k = 0; k < 4; k++) r += wx[k] * Lr(q0 + int2(k - 1, j - 1));
        c += wy[j] * r;
    }
    return float4(saturate(c), 1);
}
float4 PSSc(V i) : SV_Target { return Scale(i, 0); }
float4 PSSp(V i) : SV_Target { return Scale(i, 1); }
float4 PSSl(V i) : SV_Target { return Scale(i, 2); }";

    ID3D11PixelShader? psHalf, psMid, psScCubic, psScPoint, psScLinear;
    ID3D11Buffer? cb;
    // frame generation masks as fractions of the picture, 4 floats each (x0, y0, x1, y1); MaskEdit: shown while editing
    public float[] Masks = [];
    public volatile float[]? MaskEdit;
    ID3D11Texture2D? maskTex;
    ID3D11ShaderResourceView? srvMask;
    // Rings, so a present queued for later still has its picture while the next frames are made: real frames (RGB, full size)
    // and in-between frames. Image numbers for PresentImage: 0..Ring-1 = real frame slot, Ring.. = in-between slot.
    // rgbCur/srvCur/rtvCur and the others are views of the rings, so the direct and FSR paths use them as before.
    public const int Ring = 3;
    readonly ID3D11Texture2D?[] rgb = new ID3D11Texture2D?[Ring], mid = new ID3D11Texture2D?[Ring];
    readonly ID3D11ShaderResourceView?[] srvRgb = new ID3D11ShaderResourceView?[Ring], srvMidR = new ID3D11ShaderResourceView?[Ring];
    readonly ID3D11RenderTargetView?[] rtvRgb = new ID3D11RenderTargetView?[Ring], rtvMidR = new ID3D11RenderTargetView?[Ring];
    int curReal, rw, rh;
    public int CurReal => curReal;                       // ring slot of the newest real frame
    public int PrevReal => (curReal + Ring - 1) % Ring;  // and of the one before it (the pair the model sees)
    ID3D11Texture2D? rgbCur => rgb[curReal];
    ID3D11ShaderResourceView? srvCur => srvRgb[curReal];
    ID3D11ShaderResourceView? srvPrev => srvRgb[PrevReal];
    ID3D11RenderTargetView? rtvCur => rtvRgb[curReal];
    // The immediate context is shared by the capture thread and the frame generation present thread: hold this around every use
    public readonly object Gate = new();

    // DXGI index of the adapter we render on, for DirectML (it counts adapters in EnumAdapters order)
    public int AdapterIndex()
    {
        using var f = DXGI.CreateDXGIFactory1<IDXGIFactory1>();
        using var me = dev.QueryInterface<IDXGIDevice>();
        using var ad = me.GetAdapter();
        var luid = ad.Description.Luid;
        for (uint i = 0; f.EnumAdapters1(i, out var a).Success; i++)
            using (a) if (a.Description1.Luid.Equals(luid)) return (int)i;
        return 0;
    }

    void FgResources(int fw, int fh)
    {
        if (psMid == null)
        {
            psHalf = dev.CreatePixelShader(Compiler.Compile(FgHlsl, "PSHalf", "fg", "ps_5_0").Span);
            psMid = dev.CreatePixelShader(Compiler.Compile(FgHlsl, "PSMid", "fg", "ps_5_0").Span);
            psScCubic = dev.CreatePixelShader(Compiler.Compile(FgHlsl, "PSSc", "fg", "ps_5_0").Span);
            psScPoint = dev.CreatePixelShader(Compiler.Compile(FgHlsl, "PSSp", "fg", "ps_5_0").Span);
            psScLinear = dev.CreatePixelShader(Compiler.Compile(FgHlsl, "PSSl", "fg", "ps_5_0").Span);
            cb = dev.CreateBuffer(new BufferDescription(176, BindFlags.ConstantBuffer));
            maskTex = dev.CreateTexture2D(new Texture2DDescription(Format.R16_Float, HalfW, HalfH, 1, 1, BindFlags.ShaderResource | BindFlags.UnorderedAccess));
            srvMask = dev.CreateShaderResourceView(maskTex);
            ShareResources(maskTex);
        }
        if (rgb[0] != null && rw == fw && rh == fh) return;
        var desc = new Texture2DDescription(RgbFormat, (uint)fw, (uint)fh, 1, 1, BindFlags.ShaderResource | BindFlags.RenderTarget);
        for (int i = 0; i < Ring; i++)
        {
            foreach (var d in new IDisposable?[] { srvRgb[i], rtvRgb[i], rgb[i], srvMidR[i], rtvMidR[i], mid[i] }) d?.Dispose();
            rgb[i] = dev.CreateTexture2D(desc); srvRgb[i] = dev.CreateShaderResourceView(rgb[i]); rtvRgb[i] = dev.CreateRenderTargetView(rgb[i]);
            mid[i] = dev.CreateTexture2D(desc); srvMidR[i] = dev.CreateShaderResourceView(mid[i]); rtvMidR[i] = dev.CreateRenderTargetView(mid[i]);
        }
        rw = fw; rh = fh;
    }

    void Pass(ID3D11RenderTargetView target, int x, int y, int w, int h, ID3D11PixelShader ps, ID3D11ShaderResourceView? input)
    {
        srv1[0] = input; Pass(target, x, y, w, h, ps, srv1);
    }

    void Pass(ID3D11RenderTargetView target, int x, int y, int w, int h, ID3D11PixelShader ps, ID3D11ShaderResourceView?[] inputs)
    {
        ctx.OMSetRenderTargets(target);
        ctx.RSSetViewport(x, y, w, h);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(ps);
        ctx.PSSetShaderResources(0, inputs);
        ctx.PSSetSamplers(0, linear2);
        ctx.PSSetConstantBuffer(0, cb);
        ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, none); // unbind so the next pass may render into them
    }

    // A new real frame: becomes "current" (the old current becomes "previous"), and its half-size RGBA copy lands in the newest
    // of frame generation's input buffers on the GPU, with the scene-cut difference against the other one
    public void NewFrame(IntPtr data, int pitch, int fw, int fh, bool yuy2, FgLink l)
    {
        Textures(fw, fh, yuy2);
        FgResources(fw, fh);
        Link(l);
        ctx4!.Wait(fence!, l.Value); // GPU side: the model is done reading the buffer we overwrite
        Upload(data, pitch, fh, yuy2);
        DenoiseFrame(fw, fh, yuy2);
        curReal = (curReal + 1) % Ring;
        ToRgb(fw, fh, yuy2);
        Pass(rtvHalf[l.Cur]!, 0, 0, HalfW, HalfH, psHalf!, srvCur);
        CutSum(l);
        ctx4.Signal(fence!, ++l.Value);
        ctx.Flush(); // the model's queue waits for this signal
    }

    // Build the in-between frame of (PrevReal, CurReal) from the model's flow (fp16 x4) and mask (fp16) into in-between slot
    // `slot`; the GPU waits for the model
    // baseT/t: the model ran for moment baseT, the frame is wanted at t (retimed in the shader); default: the model's own moment
    public unsafe void Interpolate(FgLink flow, FgLink mask, bool steady, int slot = 0, float baseT = -1, float t = -1)
    {
        UnpackMask(flow);
        float tb = baseT < 0 ? 0.5f : baseT, tt = baseT < 0 ? 0.5f : t;
        float* c = stackalloc float[44];
        c[0] = rw; c[1] = rh; c[2] = steady ? 1f : 0f; c[3] = 8f / 255f; c[4] = tt / tb; c[5] = (1 - tt) / (1 - tb); c[6] = tb; c[7] = tt;
        var mk = Masks; int n = Math.Min(8, mk.Length / 4);
        c[8] = n; c[9] = t < 0 ? 0.5f : t; c[10] = 0; c[11] = 0;
        for (int i = 0; i < n * 4; i++) c[12 + i] = mk[i];
        ctx.UpdateSubresource(cb!, 0u, null, (IntPtr)c, 0u, 0u);
        srv4[0] = srvPrev; srv4[1] = srvCur; srv4[2] = srvFlow; srv4[3] = srvMask;
        Pass(rtvMidR[slot]!, 0, 0, rw, rh, psMid!, srv4);
        ctx4!.Signal(fence!, ++flow.Value); // the next model run may overwrite flow and mask
        ctx.Flush();
    }

    // Self-test only: wait until the GPU has finished everything submitted so far
    public void Sync()
    {
        // blocking wait on a fence event, so the self-test's CPU time counts the app's work, not a spin
        if (syncFence == null) { using var d5 = dev.QueryInterface<ID3D11Device5>(); syncFence = d5.CreateFence(0, FenceFlags.None); }
        var c4 = syncCtx ??= ctx.QueryInterface<ID3D11DeviceContext4>();
        c4.Signal(syncFence, ++syncValue);
        ctx.Flush();
        syncFence.SetEventOnCompletion(syncValue, syncDone.SafeWaitHandle.DangerousGetHandle());
        syncDone.WaitOne();
    }
    ID3D11Fence? syncFence; ID3D11DeviceContext4? syncCtx; ulong syncValue; readonly AutoResetEvent syncDone = new(false);

    // Self-test only (--fgtest): copy a full-size RGB texture (0 = previous, 1 = current, 2 = in-between) to dst
    public unsafe void ReadRgb(int which, byte[] dst)
    {
        var src = which switch { 0 => srvRgb[PrevReal], 1 => srvRgb[curReal], _ => srvMidR[which - 2] }; // 2.. = in-between slot 0..
        // the frames are 10-bit: a 1:1 point pass into an 8-bit copy gives the byte layout the tests read
        using var t8 = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8B8A8_UNorm, (uint)rw, (uint)rh, 1, 1, BindFlags.RenderTarget));
        using var r8 = dev.CreateRenderTargetView(t8);
        Pass(r8, 0, 0, rw, rh, psScPoint!, src);
        using var st = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8B8A8_UNorm, (uint)rw, (uint)rh, 1, 1, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
        ctx.CopyResource(st, t8);
        var map = ctx.Map(st, 0, MapMode.Read);
        try
        {
            fixed (byte* d = dst)
                for (int y = 0; y < rh; y++) Buffer.MemoryCopy((byte*)map.DataPointer + (long)y * map.RowPitch, d + (long)y * rw * 4, rw * 4, rw * 4);
        }
        finally { ctx.Unmap(st, 0); }
    }

    // Show the in-between frame (mid = true) or the current real frame, scaled to the window like the direct path
    void RgbBlit(ID3D11RenderTargetView target, int x, int y, int w, int h, ID3D11ShaderResourceView src, int mode)
    {
        if (LookActive()) src = LookPass(src); // same look on real and generated frames, before any scaler
        if (mode == 3) Fsr(target, x, y, w, h, src);
        else if (mode == 4) Cnn(target, x, y, w, h, src);
        else Pass(target, x, y, w, h, mode switch { 1 => psScPoint!, 2 => psScLinear!, _ => psScCubic! }, src);
    }

    // Show in-between slot 0 (mid = true) or the newest real frame
    public void PresentRgb(bool mid) => PresentImage(mid ? Ring : curReal);

    // Show a ring image (0..Ring-1 real, Ring.. in-between), scaled to the window like the direct path
    public void PresentImage(int image) { DrawImage(image); Flip(); }

    // Paced presents in two steps: draw into the back buffer a little early, then only Flip at the exact time (a short call)
    public void Flip() { lastPresent = Stopwatch.GetTimestamp(); sc.Present(Vsync ? 1u : 0u, Vsync ? PresentFlags.None : PresentFlags.AllowTearing); }

    // Idle presenting: when no frame has been presented for idleMs (no signal, the card stalled), show the last picture (or
    // black) again with the current overlay and settings, so the window and its overlay stay alive. Call under Gate.
    long lastPresent; int lastKind, lastFw, lastFh, lastImage = -1; bool lastYuy2;
    public bool Repaint(int idleMs)
    {
        if ((Stopwatch.GetTimestamp() - Volatile.Read(ref lastPresent)) * 1000 / Stopwatch.Frequency < idleMs) return false;
        if (lastKind == 1 && yTex != null) { lastPresent = Stopwatch.GetTimestamp(); Resize(); DirectBlit(rtv!, bw, bh, lastFw, lastFh, lastYuy2, Scaler); DrawOverlay(); sc.Present(Vsync ? 1u : 0u, Vsync ? PresentFlags.None : PresentFlags.AllowTearing); }
        else if (lastKind == 2 && lastImage >= 0) { DrawImage(lastImage); Flip(); }
        else Black();
        return true;
    }

    public void DrawImage(int image)
    {
        lastKind = 2; lastImage = image;
        Resize();
        float s = Math.Min((float)bw / rw, (float)bh / rh);
        int dw = (int)(rw * s), dh = (int)(rh * s);
        if (dw != bw || dh != bh) ctx.ClearRenderTargetView(rtv!, new Vortice.Mathematics.Color4(0f, 0f, 0f, 1f));
        RgbBlit(rtv!, (bw - dw) / 2, (bh - dh) / 2, dw, dh, (image < Ring ? srvRgb[image] : srvMidR[image - Ring])!, Scaler);
        DrawOverlay();
        ctx.Flush(); // start the GPU on it now, so it is done by the time of the flip
    }
}
