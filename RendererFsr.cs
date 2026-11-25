using System.Reflection;
using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

// AMD FidelityFX Super Resolution 1 (FSR 1): EASU (edge adaptive upscale) then RCAS (robust contrast adaptive sharpening).
// The official headers fsr/ffx_a.h and fsr/ffx_fsr1.h (v1.20210629, github.com/GPUOpen-Effects/FidelityFX-FSR) are embedded
// unchanged and compiled with the 32-bit float path. MIT licence:
//   Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
//   Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation
//   files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy,
//   modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
//   Software is furnished to do so, subject to the following conditions: The above copyright notice and this permission notice
//   shall be included in all copies or substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY
//   OF ANY KIND, EXPRESS OR IMPLIED. (Full text in NOTICE.)
sealed partial class Renderer
{
    const string FsrGlue = @"
Texture2D Src : register(t0);
SamplerState SL : register(s0);
cbuffer F : register(b0) { uint4 con0; uint4 con1; uint4 con2; uint4 con3; uint4 rcon; int4 org; }; // org.xy = viewport origin, org.zw = last source pixel
AF4 FsrEasuRF(AF2 p) { return Src.GatherRed(SL, p); }
AF4 FsrEasuGF(AF2 p) { return Src.GatherGreen(SL, p); }
AF4 FsrEasuBF(AF2 p) { return Src.GatherBlue(SL, p); }
AF4 FsrRcasLoadF(ASU2 p) { return Src.Load(int3(clamp(p, int2(0, 0), org.zw), 0)); }
void FsrRcasInputF(inout AF1 r, inout AF1 g, inout AF1 b) { }
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSEasu(V i) : SV_Target { AF3 c; FsrEasuF(c, AU2(int2(i.p.xy) - org.xy), con0, con1, con2, con3); return float4(c, 1); }
float4 PSRcas(V i) : SV_Target { AF1 r, g, b; FsrRcasF(r, g, b, AU2(int2(i.p.xy) - org.xy), rcon); return float4(r, g, b, 1); }";

    ID3D11PixelShader? psEasu, psRcas;
    ID3D11Buffer? cbFsr;
    ID3D11Texture2D? fsrTex;
    ID3D11ShaderResourceView? srvFsr;
    ID3D11RenderTargetView? rtvFsr;
    int fsrW, fsrH;
    // RCAS strength in stops: 0 = AMD's maximum, each stop halves it. Mild by default.
    public volatile float Sharpness = 1f;

    static string Embedded(string name)
    {
        using var s = Assembly.GetExecutingAssembly().GetManifestResourceStream("fsr." + name) ?? throw new InvalidOperationException("missing fsr/" + name);
        using var r = new StreamReader(s);
        return r.ReadToEnd();
    }

    void FsrInit(int w, int h)
    {
        if (psEasu == null)
        {
            string src = "#define A_GPU 1\n#define A_HLSL 1\n#define FSR_EASU_F 1\n#define FSR_RCAS_F 1\n"
                + Embedded("ffx_a.h") + "\n" + Embedded("ffx_fsr1.h") + "\n" + FsrGlue;
            psEasu = dev.CreatePixelShader(Compiler.Compile(src, "PSEasu", "fsr", "ps_5_0").Span);
            psRcas = dev.CreatePixelShader(Compiler.Compile(src, "PSRcas", "fsr", "ps_5_0").Span);
            cbFsr = dev.CreateBuffer(new BufferDescription(96, BindFlags.ConstantBuffer));
        }
        if (fsrTex != null && fsrW == w && fsrH == h) return;
        srvFsr?.Dispose(); rtvFsr?.Dispose(); fsrTex?.Dispose();
        // RCAS reads neighbours of the EASU result, so EASU goes to an intermediate texture at output size
        fsrTex = dev.CreateTexture2D(new Texture2DDescription(RgbFormat, (uint)w, (uint)h, 1, 1, BindFlags.ShaderResource | BindFlags.RenderTarget));
        srvFsr = dev.CreateShaderResourceView(fsrTex); rtvFsr = dev.CreateRenderTargetView(fsrTex);
        fsrW = w; fsrH = h;
    }

    static uint Bits(float f) => BitConverter.SingleToUInt32Bits(f);

    // src (rw x rh RGB) upscaled to the w x h rectangle at (x, y) of target
    unsafe void Fsr(ID3D11RenderTargetView target, int x, int y, int w, int h, ID3D11ShaderResourceView src)
    {
        FsrInit(w, h);
        // FsrEasuCon and FsrRcasCon from ffx_fsr1.h, computed here (viewport = whole source)
        float iw = rw, ih = rh, rx = 1f / iw, ry = 1f / ih;
        uint* c = stackalloc uint[24];
        c[0] = Bits(iw / w); c[1] = Bits(ih / h); c[2] = Bits(0.5f * iw / w - 0.5f); c[3] = Bits(0.5f * ih / h - 0.5f);
        c[4] = Bits(rx); c[5] = Bits(ry); c[6] = Bits(rx); c[7] = Bits(-ry);
        c[8] = Bits(-rx); c[9] = Bits(2f * ry); c[10] = Bits(rx); c[11] = Bits(2f * ry);
        c[12] = Bits(0f); c[13] = Bits(4f * ry); c[14] = 0; c[15] = 0;
        float sharp = MathF.Pow(2f, -Math.Max(0f, Sharpness));
        c[16] = Bits(sharp); uint hs = BitConverter.HalfToUInt16Bits((Half)sharp); c[17] = hs | (hs << 16); c[18] = 0; c[19] = 0;
        c[20] = 0; c[21] = 0; c[22] = (uint)(rw - 1); c[23] = (uint)(rh - 1);
        ctx.UpdateSubresource(cbFsr!, 0u, null, (IntPtr)c, 0u, 0u);
        FsrPass(rtvFsr!, 0, 0, w, h, psEasu!, src);
        c[20] = (uint)x; c[21] = (uint)y; c[22] = (uint)(w - 1); c[23] = (uint)(h - 1);
        ctx.UpdateSubresource(cbFsr!, 0u, null, (IntPtr)c, 0u, 0u);
        FsrPass(target, x, y, w, h, psRcas!, srvFsr!);
    }

    void FsrPass(ID3D11RenderTargetView target, int x, int y, int w, int h, ID3D11PixelShader ps, ID3D11ShaderResourceView input)
    {
        ctx.OMSetRenderTargets(target);
        ctx.RSSetViewport(x, y, w, h);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(ps);
        ctx.PSSetShaderResources(0, [input]);
        ctx.PSSetSamplers(0, [linear]);
        ctx.PSSetConstantBuffer(0, cbFsr);
        ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, new ID3D11ShaderResourceView?[1]); // the next pass binds its target first, so EASU's output is free to read
    }

    // ---------------- self-test hooks (--scaletest, ScaleTest.cs) ----------------
    ID3D11Texture2D? testTex;
    ID3D11RenderTargetView? testRtv;
    ID3D11Query? tsDisjoint, tsBegin, tsEnd;

    public void TestFrame(IntPtr data, int pitch, int fw, int fh, bool yuy2)
    {
        Textures(fw, fh, yuy2);
        FgResources(fw, fh);
        Upload(data, pitch, fh, yuy2);
        DenoiseFrame(fw, fh, yuy2);
        ToRgb(fw, fh, yuy2);
    }

    // One scaling pass into an offscreen tw x th target; direct = from the uploaded YUY2 like Draw, else from the RGB frame like
    // PresentRgb. Returns the GPU time of the pass in ms (timestamp queries).
    public unsafe double TestScale(int mode, bool direct, int tw, int th, int fw, int fh, bool yuy2)
    {
        if (testTex == null)
        {
            testTex = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8B8A8_UNorm, (uint)tw, (uint)th, 1, 1, BindFlags.RenderTarget));
            testRtv = dev.CreateRenderTargetView(testTex);
            tsDisjoint = dev.CreateQuery(new QueryDescription(QueryType.TimestampDisjoint));
            tsBegin = dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
            tsEnd = dev.CreateQuery(new QueryDescription(QueryType.Timestamp));
        }
        ctx.Begin(tsDisjoint!);
        ctx.End(tsBegin!);
        if (direct) DirectBlit(testRtv!, tw, th, fw, fh, yuy2, mode);
        else RgbBlit(testRtv!, 0, 0, tw, th, srvCur!, mode);
        ctx.End(tsEnd!);
        ctx.End(tsDisjoint!);
        ulong* d = stackalloc ulong[2]; ulong t0, t1;
        while (ctx.GetData(tsDisjoint!, (IntPtr)d, 16, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(tsBegin!, (IntPtr)(&t0), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        while (ctx.GetData(tsEnd!, (IntPtr)(&t1), 8, AsyncGetDataFlags.None).Code != 0) Thread.SpinWait(20);
        return ((uint*)d)[2] != 0 ? double.NaN : (t1 - t0) * 1000.0 / d[0];
    }

    public unsafe void TestRead(byte[] dst, int tw, int th)
    {
        using var st = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8B8A8_UNorm, (uint)tw, (uint)th, 1, 1, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
        ctx.CopyResource(st, testTex!);
        var map = ctx.Map(st, 0, MapMode.Read);
        try
        {
            fixed (byte* p = dst)
                for (int y = 0; y < th; y++) Buffer.MemoryCopy((byte*)map.DataPointer + (long)y * map.RowPitch, p + (long)y * tw * 4, tw * 4, tw * 4);
        }
        finally { ctx.Unmap(st, 0); }
    }
}
