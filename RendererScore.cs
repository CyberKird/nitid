using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Frame generation test mode (score) and present timing. A dropped real frame becomes the "truth"; the in-between frame made for
// the same moment is compared with it on the GPU: squared error summed per 8x8 block into a small float texture, read back a
// frame later (no stall), PSNR on the CPU. The previous real frame is scored the same way: what a 30 fps game would show.
sealed partial class Renderer
{
    const string ScoreHlsl = @"
Texture2D T0 : register(t0); Texture2D T1 : register(t1);
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float PSErr(V i) : SV_Target {
    int2 q = int2(i.p.xy) * 8; float s = 0;
    [loop] for (int y = 0; y < 8; y++) [unroll] for (int x = 0; x < 8; x++) {
        float3 d = T0.Load(int3(q + int2(x, y), 0)).rgb - T1.Load(int3(q + int2(x, y), 0)).rgb;
        s += dot(d, d);
    }
    return s / 192.0; // mean over 64 pixels x 3 channels
}";
    ID3D11PixelShader? psErr;
    ID3D11Texture2D? truthTex;
    ID3D11ShaderResourceView? srvTruth;
    ID3D11RenderTargetView? rtvTruth;
    readonly ID3D11Texture2D?[] errTex = new ID3D11Texture2D?[2], errStage = new ID3D11Texture2D?[2];
    readonly ID3D11RenderTargetView?[] rtvErr = new ID3D11RenderTargetView?[2];
    bool scorePending;

    // Test mode: convert a captured frame into the truth texture (the real frame the in-between one must match)
    public void Truth(IntPtr data, int pitch, int fw, int fh, bool yuy2)
    {
        Textures(fw, fh, yuy2);
        FgResources(fw, fh);
        if (truthTex == null || truthTex.Description.Width != (uint)fw || truthTex.Description.Height != (uint)fh)
        {
            srvTruth?.Dispose(); rtvTruth?.Dispose(); truthTex?.Dispose();
            truthTex = dev.CreateTexture2D(new Texture2DDescription(Format.R8G8B8A8_UNorm, (uint)fw, (uint)fh, 1, 1, BindFlags.ShaderResource | BindFlags.RenderTarget));
            srvTruth = dev.CreateShaderResourceView(truthTex); rtvTruth = dev.CreateRenderTargetView(truthTex);
            for (int k = 0; k < 2; k++)
            {
                rtvErr[k]?.Dispose(); errTex[k]?.Dispose(); errStage[k]?.Dispose();
                errTex[k] = dev.CreateTexture2D(new Texture2DDescription(Format.R32_Float, (uint)fw / 8, (uint)fh / 8, 1, 1, BindFlags.RenderTarget));
                rtvErr[k] = dev.CreateRenderTargetView(errTex[k]);
                errStage[k] = dev.CreateTexture2D(new Texture2DDescription(Format.R32_Float, (uint)fw / 8, (uint)fh / 8, 1, 1, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
            }
            scorePending = false;
        }
        Upload(data, pitch, fh, yuy2);
        samplers[0] = linear;
        ctx.PSSetSamplers(0, samplers);
        ctx.OMSetRenderTargets(rtvTruth!); ctx.RSSetViewport(0, 0, fw, fh);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList); ctx.VSSetShader(vs);
        ctx.PSSetShader(yuy2 ? psYuyCubic : psNv12); ctx.PSSetShaderResources(0, srvs!); ctx.Draw(3u, 0u);
        ctx.PSSetShaderResources(0, none);
    }

    // Queue the error passes: in-between slot `slot` vs truth, and the real frame `real` vs truth. Results come from ReadScore.
    public void Score(int slot, int real)
    {
        if (truthTex == null) return;
        psErr ??= dev.CreatePixelShader(Compiler.Compile(ScoreHlsl, "PSErr", "score", "ps_5_0").Span);
        int ew = rw / 8, eh = rh / 8;
        srv2[0] = srvMidR[slot]; srv2[1] = srvTruth; Pass(rtvErr[0]!, 0, 0, ew, eh, psErr, srv2);
        srv2[0] = srvRgb[real]; srv2[1] = srvTruth; Pass(rtvErr[1]!, 0, 0, ew, eh, psErr, srv2);
        ctx.CopyResource(errStage[0]!, errTex[0]!);
        ctx.CopyResource(errStage[1]!, errTex[1]!);
        scorePending = true;
    }

    // PSNR (dB) of the last queued score: (in-between, repeat). Null while the GPU is not done yet (wait = false) or nothing queued.
    public unsafe (double gen, double rep)? ReadScore(bool wait)
    {
        if (!scorePending) return null;
        var r = new double[2];
        for (int k = 0; k < 2; k++)
        {
            MappedSubresource map;
            if (wait) map = ctx.Map(errStage[k]!, 0, MapMode.Read);
            else if (ctx.Map(errStage[k]!, 0, MapMode.Read, Vortice.Direct3D11.MapFlags.DoNotWait, out map).Failure) return null;
            try
            {
                int ew = rw / 8, eh = rh / 8; double sum = 0; int n = 0;
                for (int y = 2; y < eh - 2; y++) // 16 px border ignored, like FgTest
                {
                    float* row = (float*)((byte*)map.DataPointer + (long)y * map.RowPitch);
                    for (int x = 2; x < ew - 2; x++) { sum += row[x]; n++; }
                }
                r[k] = 10 * Math.Log10(1.0 / Math.Max(sum / Math.Max(n, 1), 1e-10));
            }
            finally { ctx.Unmap(errStage[k]!, 0); }
        }
        scorePending = false;
        return (r[0], r[1]);
    }

    // A GPU mark: everything submitted so far signals the returned value (call under Gate), WaitMark blocks until the GPU got
    // there (call outside Gate). The scheduler uses it to know when an in-between frame is really done, now that the model and
    // the warp are only queued.
    public ulong Mark()
    {
        if (markFence == null) { using var d5 = dev.QueryInterface<ID3D11Device5>(); markFence = d5.CreateFence(0, FenceFlags.None); markCtx = ctx.QueryInterface<ID3D11DeviceContext4>(); }
        markCtx!.Signal(markFence, ++markValue);
        ctx.Flush();
        return markValue;
    }
    public void WaitMark(ulong v)
    {
        if (markFence == null || markFence.CompletedValue >= v) return;
        markFence.SetEventOnCompletion(v, markDone.SafeWaitHandle.DangerousGetHandle());
        markDone.WaitOne(100);
    }
    ID3D11Fence? markFence; ID3D11DeviceContext4? markCtx; ulong markValue; readonly AutoResetEvent markDone = new(false);

    // Number DXGI gave the last Present call (matches FrameStatistics.PresentCount)
    public uint LastPresentCount { get { try { return sc.LastPresentCount; } catch { return 0; } } }

    // When the last present was really shown (DXGI frame statistics, QPC ms), if the driver reports it (flip model, not occluded)
    public (uint count, double qpcMs)? Shown()
    {
        try
        {
            if (sc.GetFrameStatistics(out var st).Failure || st.SyncQPCTime == 0) return null;
            return (st.PresentCount, Pacer.ToMs(st.SyncQPCTime));
        }
        catch { return null; }
    }
}
