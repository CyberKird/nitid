using System.Runtime.InteropServices;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Latency options of the swap chain: the waitable chain (A/B against the plain one) and the frame marker for the 240 fps
// camera method. Both are off by default and then change nothing.
sealed partial class Renderer
{
    // Waitable swap chain (DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, maximum frame latency 1). Set before the
    // renderer is created: the flag cannot be added to a chain that exists. The present thread waits on the handle before it
    // draws a frame, so the CPU never runs ahead of what Windows can take.
    public static bool Waitable;
    static SwapChainFlags ScFlags => SwapChainFlags.AllowTearing | (Waitable ? SwapChainFlags.FrameLatencyWaitableObject : 0);

    IDXGISwapChain2? sc2;
    IntPtr waitH;
    public bool WaitableOn => waitH != IntPtr.Zero;
    [DllImport("kernel32.dll")] static extern uint WaitForSingleObjectEx(IntPtr h, uint ms, bool alertable);

    IDXGISwapChain1 CreateSwapChain(IDXGIFactory2 factory, IntPtr hwnd)
    {
        for (; ; Waitable = false)
        {
            try
            {
                return factory.CreateSwapChainForHwnd(dev, hwnd, new SwapChainDescription1
                {
                    Width = (uint)bw, Height = (uint)bh, Format = RgbFormat,
                    BufferUsage = Usage.RenderTargetOutput, BufferCount = 2, SampleDescription = new(1, 0),
                    SwapEffect = SwapEffect.FlipDiscard, Flags = ScFlags,
                });
            }
            catch when (Waitable) { } // the driver refused the waitable flag: the plain chain, as before
        }
    }

    void InitWaitable()
    {
        if (!Waitable) return;
        try { sc2 = sc.QueryInterface<IDXGISwapChain2>(); sc2.MaximumFrameLatency = 1; waitH = sc2.FrameLatencyWaitableObject; }
        catch { waitH = IntPtr.Zero; }
    }

    // After ResizeBuffers: the latency setting is per buffer set, say it again
    void ResetWaitable() { if (sc2 != null) try { sc2.MaximumFrameLatency = 1; } catch { } }

    // Blocks until Windows can take another frame, at most ms. Returns the time waited (0 when the option is off).
    public double WaitFrame(int ms)
    {
        if (waitH == IntPtr.Zero) return 0;
        double t0 = Pacer.Now;
        WaitForSingleObjectEx(waitH, (uint)ms, false);
        return Pacer.Now - t0;
    }

    // Marker: 16 squares in the top-left corner with the number of the frame being presented in binary (bit 15 first, white = 1),
    // so a camera filming the screen can tie a picture to its row in latency.csv. Drawn last, over the stats text.
    public long MarkerSeq;
    ID3D11DeviceContext1? ctx1;
    public void DrawMarker(long seq)
    {
        if (!LatLog.Marker || rtv == null) return;
        try
        {
            ctx1 ??= ctx.QueryInterface<ID3D11DeviceContext1>();
            foreach (bool ones in new[] { true, false })
            {
                var r = LatLog.MarkerRects(seq, bw, bh, ones).Select(m => new Vortice.RawRect(m.x, m.y, m.x + m.w, m.y + m.h)).ToArray();
                if (r.Length > 0) ctx1.ClearView(rtv, ones ? new Vortice.Mathematics.Color4(1f, 1f, 1f, 1f) : new Vortice.Mathematics.Color4(0f, 0f, 0f, 1f), r);
            }
        }
        catch { }
    }
}
