using System.Runtime.InteropServices;
using Microsoft.ML.OnnxRuntime;
using Microsoft.ML.OnnxRuntime.Tensors;
using Vortice.Direct3D12;
using Vortice.DXGI;

// GPU plumbing between the renderer (D3D11) and the model (DirectML on ONNX Runtime's D3D12 queue). Nothing goes through the CPU.
// The model's tensors are D3D12 buffers wrapped as DirectML allocations. The renderer cannot open shared buffers (the driver
// refuses, both ways) and only opens shared RGBA textures, so the hand-off goes through shared textures and two command lists
// recorded once and replayed on ORT's queue: half frame textures -> input tensors before the model, flow + mask tensors ->
// textures after it. Byte-exact copies: the uint8 tensor is the RGBA8 texture's bytes, flow is one fp16 RGBA texel per pixel,
// and the fp16 mask is packed 4 values per RGBA16F texel (480x272, rows stay 256-byte aligned), unpacked by the renderer.
// One shared fence orders the two APIs on the GPU (FgLink.Value).
sealed class FgShare : IDisposable
{
    const int W = Renderer.HalfW, H = Renderer.HalfH;
    readonly ID3D12CommandQueue queue;
    readonly ID3D12Fence fence;
    readonly ID3D12Resource[] bufs, texs; // tensors: in0, in1, flow, mask; textures: half0, half1, flow, mask
    readonly IntPtr[] dmlAllocs = new IntPtr[4];
    readonly ID3D12CommandAllocator alloc;
    readonly ID3D12GraphicsCommandList toModel, fromModel;
    public readonly OrtValue[] Values = new OrtValue[4]; // a/b candidates (in0, in1), flow, mask
    public readonly FgLink Link;

    public FgShare(ID3D12CommandQueue queue)
    {
        this.queue = queue;
        using var dev = queue.GetDevice<ID3D12Device>();
        ulong[] sizes = [W * H * 4, W * H * 4, W * H * 8, W * H * 2];
        long[][] shapes = [[1, H, W, 4], [1, H, W, 4], [1, H, W, 4], [1, H, W, 1]];
        var types = new[] { TensorElementType.UInt8, TensorElementType.UInt8, TensorElementType.Float16, TensorElementType.Float16 };
        // shared textures need ALLOW_RENDER_TARGET for the renderer to open them
        var texFmt = new[] { Format.R8G8B8A8_UNorm, Format.R8G8B8A8_UNorm, Format.R16G16B16A16_Float, Format.R16G16B16A16_Float };
        uint[] texW = [W, W, W, W / 2], texH = [H, H, H, H / 2];
        bufs = new ID3D12Resource[4]; texs = new ID3D12Resource[4];
        var handles = new IntPtr[5];
        using var mem = new OrtMemoryInfo("DML", OrtAllocatorType.DeviceAllocator, 0, OrtMemType.Default);
        for (int i = 0; i < 4; i++)
        {
            bufs[i] = dev.CreateCommittedResource(new HeapProperties(HeapType.Default), HeapFlags.None,
                ResourceDescription.Buffer(sizes[i], ResourceFlags.AllowUnorderedAccess), ResourceStates.Common);
            dmlAllocs[i] = Dml.Wrap(bufs[i].NativePointer);
            Values[i] = OrtValue.CreateTensorValueWithData(mem, types[i], shapes[i], dmlAllocs[i], (long)sizes[i]);
            texs[i] = dev.CreateCommittedResource(new HeapProperties(HeapType.Default), HeapFlags.Shared,
                ResourceDescription.Texture2D(texFmt[i], texW[i], texH[i], 1, 1, 1, 0, ResourceFlags.AllowRenderTarget), ResourceStates.Common);
            handles[i] = dev.CreateSharedHandle(texs[i], null, null);
        }
        fence = dev.CreateFence(0, FenceFlags.Shared);
        handles[4] = dev.CreateSharedHandle(fence, null, null);
        Link = new FgLink(handles);

        var type = queue.GetDescription().Type;
        alloc = dev.CreateCommandAllocator(type);
        toModel = dev.CreateCommandList<ID3D12GraphicsCommandList>(0, type, alloc, null);
        Copy(toModel, 0, true); Copy(toModel, 1, true);
        toModel.Close();
        fromModel = dev.CreateCommandList<ID3D12GraphicsCommandList>(0, type, alloc, null);
        Copy(fromModel, 2, false); Copy(fromModel, 3, false);
        fromModel.Close();

        void Copy(ID3D12GraphicsCommandList l, int i, bool texToBuf)
        {
            var fp = new PlacedSubresourceFootPrint { Offset = 0, Footprint = new SubresourceFootPrint(texFmt[i], texW[i], texH[i], 1, (uint)(sizes[i] / texH[i])) };
            var state = texToBuf ? ResourceStates.CopySource : ResourceStates.CopyDest;
            l.ResourceBarrierTransition(texs[i], ResourceStates.Common, state);
            if (texToBuf) l.CopyTextureRegion(new TextureCopyLocation(bufs[i], fp), 0, 0, 0, new TextureCopyLocation(texs[i], 0), null);
            else l.CopyTextureRegion(new TextureCopyLocation(texs[i], 0), 0, 0, 0, new TextureCopyLocation(bufs[i], fp), null);
            l.ResourceBarrierTransition(texs[i], state, ResourceStates.Common); // the renderer expects COMMON
        }
    }

    // Around each model run, on the model's queue: wait for the renderer, copy both half frames in; afterwards copy flow +
    // mask out and signal the renderer. Buffers are promoted from and decay to COMMON implicitly.
    public void BeforeRun()
    {
        queue.Wait(fence, Link.Value);
        queue.ExecuteCommandList(toModel);
    }

    public void AfterRun()
    {
        queue.ExecuteCommandList(fromModel);
        queue.Signal(fence, ++Link.Value);
    }

    public void Dispose()
    {
        // let queued GPU work finish before anything goes away
        using (var done = new ManualResetEvent(false)) { fence.SetEventOnCompletion(Link.Value, done.SafeWaitHandle.DangerousGetHandle()); done.WaitOne(2000); }
        foreach (var v in Values) v.Dispose();
        foreach (var a in dmlAllocs) Dml.Free(a);
        foreach (var r in bufs) r.Dispose();
        foreach (var r in texs) r.Dispose();
        toModel.Dispose(); fromModel.Dispose(); alloc.Dispose();
        Link.Close();
        fence.Dispose();
    }
}

// What the renderer needs from frame generation: NT handles of the shared textures (half0, half1, flow, packed mask) and the
// fence, which half texture is newest, and the last fence value signalled by either side. Each side waits on the GPU for
// Value before touching the shared textures and signals Value + 1 when done, so D3D11 and D3D12 use them strictly in turn.
sealed class FgLink(IntPtr[] handles)
{
    public IntPtr Half(int k) => handles[k];
    public IntPtr FlowTex => handles[2];
    public IntPtr MaskTex => handles[3];
    public IntPtr Fence => handles[4];
    public int Cur;       // the newest half frame: Half(Cur)
    public ulong Value;
    public Func<long>? ReadDiff; // set by the renderer: sum of |a - b| over the sampled pixels of the two half frames

    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    public void Close() { foreach (var h in handles) CloseHandle(h); }
}

// OrtDmlApi through the C API (the C# package does not wrap it). Slots from onnxruntime_c_api.h / dml_provider_factory.h 1.24.
static unsafe class Dml
{
    const uint ApiVersion = 24;
    [DllImport("onnxruntime")] static extern IntPtr OrtGetApiBase();
    static readonly IntPtr* ort, dml;
    static Dml()
    {
        var getApi = (delegate* unmanaged<uint, IntPtr*>)*(IntPtr*)OrtGetApiBase();
        ort = getApi(ApiVersion);
        if (ort == null) throw new InvalidOperationException("onnxruntime C API 24 missing");
        IntPtr p;
        fixed (byte* name = "DML\0"u8) Check(((delegate* unmanaged<byte*, uint, IntPtr*, IntPtr>)ort[195])(name, ApiVersion, &p)); // GetExecutionProviderApi
        dml = (IntPtr*)p;
    }
    static void Check(IntPtr status)
    {
        if (status == IntPtr.Zero) return;
        string msg = Marshal.PtrToStringAnsi(((delegate* unmanaged<IntPtr, IntPtr>)ort[2])(status)) ?? "?"; // GetErrorMessage
        ((delegate* unmanaged<IntPtr, void>)ort[93])(status); // ReleaseStatus
        throw new InvalidOperationException("DirectML: " + msg);
    }
    // ORT's D3D12 queue for these session options (after AppendExecutionProvider_DML); GetDMLCommandQueue
    public static IntPtr Queue(SessionOptions so)
    {
        IntPtr q;
        Check(((delegate* unmanaged<IntPtr, IntPtr*, IntPtr>)dml[7])(so.DangerousGetHandle(), &q));
        return q;
    }
    // CreateGPUAllocationFromD3DResource / FreeGPUAllocation
    public static IntPtr Wrap(IntPtr resource)
    {
        IntPtr a;
        Check(((delegate* unmanaged<IntPtr, IntPtr*, IntPtr>)dml[2])(resource, &a));
        return a;
    }
    public static void Free(IntPtr a) => Check(((delegate* unmanaged<IntPtr, IntPtr>)dml[3])(a));
}
