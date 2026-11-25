using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Light temporal denoise for the capture card's own noise (the HD60 S adds about +-1..2 code values to ~half the samples,
// different in every frame). Runs once per new real frame on the packed YUY2 texture (Y0 U Y1 V per texel), before the
// YUV to RGB conversion, so everything after it (direct scaling, frame generation, FSR, AI 2x) sees the cleaner frame.
// Motion-gated recursive filter: where the frame did not change beyond the noise (3x3 mean absolute difference and the
// sample's own difference both small), the output moves only part of the way from the previous output to the new sample;
// anything that really changed passes straight through. The pull toward the previous output is also clamped to a couple of
// code values, so the result is never further than that from the frame the card sent: no smear, no ghost trails.
sealed partial class Renderer
{
    public volatile bool Denoise;
    // tuning (code values of 8-bit video): blend weight of the new sample in still areas, the still/moving ramps, the clamp
    public float DnAlpha = 0.3f, DnMean0 = 1.25f, DnMean1 = 2.5f, DnAbs0 = 3f, DnAbs1 = 6f, DnClamp = 2f;

    const string DnHlsl = @"
Texture2D Cur : register(t0); Texture2D Hist : register(t1);
cbuffer D : register(b0) { float4 k0; float4 k1; }; // k0: alpha, reset, mean ramp start, mean ramp end; k1: abs ramp start, end, clamp
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSDn(V i) : SV_Target {
    int2 q = int2(i.p.xy); uint w, h; Cur.GetDimensions(w, h);
    float4 c = Cur.Load(int3(q, 0)) * 255.0;
    if (k0.y > 0.5) return c / 255.0;
    float4 hs = Hist.Load(int3(q, 0)) * 255.0;
    float4 m = 0;
    [unroll] for (int y = -1; y <= 1; y++) [unroll] for (int x = -1; x <= 1; x++) {
        int2 r = clamp(q + int2(x, y), int2(0, 0), int2(w - 1, h - 1));
        m += abs(Cur.Load(int3(r, 0)) - Hist.Load(int3(r, 0)));
    }
    m *= 255.0 / 9.0;
    float4 a = abs(c - hs);
    // one decision per texel (two luma pixels and their shared chroma): mean over luma (18 samples) and each chroma channel
    float mean = max(max((m.x + m.z) * 0.5, m.y), m.w);
    float big = max(max(a.x, a.z), max(a.y, a.w));
    float still = saturate((k0.w - mean) / (k0.w - k0.z)) * saturate((k1.y - big) / (k1.y - k1.x));
    float4 o = c + clamp((hs - c) * (1.0 - k0.x), -k1.z, k1.z) * still;
    return o / 255.0;
}";

    ID3D11PixelShader? psDn;
    ID3D11Buffer? cbDn;
    readonly ID3D11Texture2D?[] dnTex = new ID3D11Texture2D?[2];
    readonly ID3D11ShaderResourceView?[] dnSrv = new ID3D11ShaderResourceView?[2];
    readonly ID3D11RenderTargetView?[] dnRtv = new ID3D11RenderTargetView?[2];
    readonly ID3D11ShaderResourceView?[] srvsDn = new ID3D11ShaderResourceView?[2], dnIn = new ID3D11ShaderResourceView?[2];
    int dnCur, dnW, dnH;
    bool dnUsed, dnReset = true;

    // What the YUV to RGB passes read: the filtered frame when the filter ran on the last upload, else the upload itself
    ID3D11ShaderResourceView?[] Src => dnUsed ? srvsDn : srvs;

    // After Upload of a new real frame. NV12 is not filtered (the HD60 S only sends YUY2).
    unsafe void DenoiseFrame(int fw, int fh, bool yuy2)
    {
        if (!Denoise || !yuy2) { dnUsed = false; dnReset = true; return; }
        int w = fw / 2;
        if (psDn == null)
        {
            psDn = dev.CreatePixelShader(Compiler.Compile(DnHlsl, "PSDn", "dn", "ps_5_0").Span);
            cbDn = dev.CreateBuffer(new BufferDescription(32, BindFlags.ConstantBuffer));
        }
        if (dnTex[0] == null || dnW != w || dnH != fh)
        {
            for (int i = 0; i < 2; i++)
            {
                dnSrv[i]?.Dispose(); dnRtv[i]?.Dispose(); dnTex[i]?.Dispose();
                // 16 bits per channel: the filtered values keep their fractions between code values
                dnTex[i] = dev.CreateTexture2D(new Texture2DDescription(Format.R16G16B16A16_UNorm, (uint)w, (uint)fh, 1, 1, BindFlags.ShaderResource | BindFlags.RenderTarget));
                dnSrv[i] = dev.CreateShaderResourceView(dnTex[i]); dnRtv[i] = dev.CreateRenderTargetView(dnTex[i]);
            }
            dnW = w; dnH = fh; dnReset = true;
        }
        float* c = stackalloc float[8];
        c[0] = DnAlpha; c[1] = dnReset ? 1f : 0f; c[2] = DnMean0; c[3] = DnMean1; c[4] = DnAbs0; c[5] = DnAbs1; c[6] = DnClamp; c[7] = 0;
        ctx.UpdateSubresource(cbDn!, 0u, null, (IntPtr)c, 0u, 0u);
        int next = dnCur ^ 1;
        dnIn[0] = srvs[0]; dnIn[1] = dnSrv[dnCur];
        ctx.OMSetRenderTargets(dnRtv[next]!);
        ctx.RSSetViewport(0, 0, w, fh);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(psDn);
        ctx.PSSetShaderResources(0, dnIn);
        ctx.PSSetConstantBuffer(0, cbDn);
        ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, none);
        dnCur = next; srvsDn[0] = dnSrv[next]; srvsDn[1] = null;
        dnUsed = true; dnReset = false;
    }
}
