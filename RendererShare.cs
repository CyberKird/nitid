using Vortice.D3DCompiler;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Frame generation, the renderer's side of the hand-off to the model (see FgShare): the half frames are rendered straight into
// shared textures, the warp samples the shared flow texture, and a shared fence orders this device and the model's D3D12
// queue on the GPU, so the CPU never waits for the model.
sealed partial class Renderer
{
    // Cut: sum of |a - b| over every 13th pixel's RGB of the two half frames (exact bytes). Unmask: the model's fp16 mask,
    // packed 4 per RGBA16F texel in tensor order, back to one value per pixel (same values, so filtering is unchanged).
    const string ShareHlsl = @"
Texture2D<float4> A : register(t0); Texture2D<float4> B : register(t1);
RWBuffer<uint> Sum : register(u0);
groupshared uint gs;
[numthreads(16, 16, 1)] void Cut(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi == 0) gs = 0;
    GroupMemoryBarrierWithGroupSync();
    if (id.x < 960 && id.y < 544 && (id.y * 960 + id.x) % 13 == 0) {
        int3 d = abs((int3)round(A.Load(int3(id.xy, 0)).rgb * 255.0) - (int3)round(B.Load(int3(id.xy, 0)).rgb * 255.0));
        InterlockedAdd(gs, (uint)(d.r + d.g + d.b));
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0) InterlockedAdd(Sum[0], gs);
}
Texture2D<float4> Packed : register(t0); RWTexture2D<float> Mask : register(u0);
[numthreads(16, 16, 1)] void Unmask(uint3 id : SV_DispatchThreadID) {
    if (id.x >= 960 || id.y >= 544) return;
    float4 t = Packed.Load(int3((id.y & 1) * 240 + (id.x >> 2), id.y >> 1, 0));
    uint c = id.x & 3;
    Mask[id.xy] = c == 0 ? t.x : c == 1 ? t.y : c == 2 ? t.z : t.w;
}";

    ID3D11ComputeShader? csCut, csUnmask;
    ID3D11Buffer? sumBuf, sumStage;
    ID3D11UnorderedAccessView? uavSum, uavMask;
    ID3D11DeviceContext4? ctx4;
    Func<long>? readDiff;
    // opened from the current FgLink
    FgLink? link;
    ID3D11Fence? fence;
    ID3D11ShaderResourceView? srvFlow, srvPacked;
    readonly ID3D11RenderTargetView?[] rtvHalf = new ID3D11RenderTargetView?[2];
    readonly ID3D11ShaderResourceView?[] srvHalf = new ID3D11ShaderResourceView?[2];
    readonly List<IDisposable> shared = [];
    // reused argument arrays: nothing is allocated per frame
    readonly ID3D11ShaderResourceView?[] none = new ID3D11ShaderResourceView?[4], srv1 = new ID3D11ShaderResourceView?[1],
        srv2 = new ID3D11ShaderResourceView?[2], srv4 = new ID3D11ShaderResourceView?[4];
    readonly ID3D11UnorderedAccessView?[] uav1 = new ID3D11UnorderedAccessView?[1], noUav = new ID3D11UnorderedAccessView?[1];
    readonly ID3D11SamplerState[] linear2 = new ID3D11SamplerState[2];

    void ShareResources(ID3D11Texture2D maskTex)
    {
        csCut = dev.CreateComputeShader(Compiler.Compile(ShareHlsl, "Cut", "share", "cs_5_0").Span);
        csUnmask = dev.CreateComputeShader(Compiler.Compile(ShareHlsl, "Unmask", "share", "cs_5_0").Span);
        sumBuf = dev.CreateBuffer(new BufferDescription(16, BindFlags.UnorderedAccess));
        uavSum = dev.CreateUnorderedAccessView(sumBuf, new UnorderedAccessViewDescription(sumBuf, Format.R32_UInt, 0, 4));
        sumStage = dev.CreateBuffer(new BufferDescription(16, BindFlags.None, ResourceUsage.Staging, CpuAccessFlags.Read));
        uavMask = dev.CreateUnorderedAccessView(maskTex);
        linear2[0] = linear2[1] = linear;
        ctx4 = ctx.QueryInterface<ID3D11DeviceContext4>();
        readDiff = ReadDiff;
    }

    // Opens frame generation's shared textures and fence on this device (once per FrameGen)
    void Link(FgLink l)
    {
        if (l == link) return;
        foreach (var d in shared) d.Dispose();
        shared.Clear();
        using var d1 = dev.QueryInterface<ID3D11Device1>();
        using var d5 = dev.QueryInterface<ID3D11Device5>();
        T Keep<T>(T o) where T : IDisposable { shared.Add(o); return o; }
        ID3D11Texture2D Open(IntPtr h) => Keep(d1.OpenSharedResource1<ID3D11Texture2D>(h));
        for (int k = 0; k < 2; k++)
        {
            var t = Open(l.Half(k));
            rtvHalf[k] = Keep(dev.CreateRenderTargetView(t));
            srvHalf[k] = Keep(dev.CreateShaderResourceView(t));
        }
        srvFlow = Keep(dev.CreateShaderResourceView(Open(l.FlowTex)));
        srvPacked = Keep(dev.CreateShaderResourceView(Open(l.MaskTex)));
        fence = Keep(d5.OpenSharedFence<ID3D11Fence>(l.Fence));
        link = l;
        l.ReadDiff = readDiff;
    }

    void Compute(ID3D11ComputeShader cs, ID3D11ShaderResourceView?[] inputs, ID3D11UnorderedAccessView? output)
    {
        uav1[0] = output;
        ctx.CSSetShader(cs);
        ctx.CSSetShaderResources(0, inputs);
        ctx.CSSetUnorderedAccessViews(0, uav1);
        ctx.Dispatch((HalfW + 15) / 16, (HalfH + 15) / 16, 1);
        ctx.CSSetShaderResources(0, none);
        ctx.CSSetUnorderedAccessViews(0, noUav);
    }

    // After the half pass: the cut sum against the other half frame, into a staging buffer for ReadDiff
    void CutSum(FgLink l)
    {
        ctx.OMSetRenderTargets(rtv!); // release the half texture so it can be read
        ctx.ClearUnorderedAccessView(uavSum!, new Vortice.Mathematics.Int4(0, 0, 0, 0));
        srv2[0] = srvHalf[l.Cur]; srv2[1] = srvHalf[l.Cur ^ 1];
        Compute(csCut!, srv2, uavSum);
        ctx.CopyResource(sumStage!, sumBuf!);
    }

    // Before the warp: the GPU waits for the model (flow + mask copied out), then unpacks the mask
    void UnpackMask(FgLink l)
    {
        ctx4!.Wait(fence!, l.Value);
        srv1[0] = srvPacked;
        Compute(csUnmask!, srv1, uavMask);
    }

    // Cut sum of the last NewFrame. Waits for that frame's upload + half pass on the GPU (the model runs after it anyway).
    unsafe long ReadDiff()
    {
        var map = ctx.Map(sumStage!, 0, MapMode.Read);
        long v = *(uint*)map.DataPointer;
        ctx.Unmap(sumStage!, 0);
        return v;
    }
}
