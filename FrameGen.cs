using Microsoft.ML.OnnxRuntime;
using Vortice.Direct3D12;

// RIFE 4.22 lite (MIT, hzwer / vs-rife weights) on DirectML: two half-size RGBA frames in, flow + blend mask out.
// The picture itself is warped and blended at full size by Renderer.Interpolate. All data stays on the GPU (FgShare).
sealed class FrameGen : IDisposable
{
    public const string ModelFile = "rife422lite_flow_960x544.onnx";
    const int W = Renderer.HalfW, H = Renderer.HalfH;
    readonly InferenceSession session;
    readonly RunOptions run = new();
    readonly ID3D12CommandQueue queue;
    readonly FgShare share;
    readonly OrtIoBinding[] bindings = new OrtIoBinding[2]; // [k]: the newest half frame is input k
    double diffAvg = -1;
    bool queued; // the model for the newest pair is already on the GPU (IsCut queues it before reading the cut sum)

    public FrameGen(int adapterIndex)
    {
        string path = Path.Combine(AppContext.BaseDirectory, "models", ModelFile);
        if (!File.Exists(path)) throw new FileNotFoundException("frame generation model missing: models\\" + ModelFile);
        using var so = new SessionOptions { EnableMemoryPattern = false, ExecutionMode = ExecutionMode.ORT_SEQUENTIAL, GraphOptimizationLevel = GraphOptimizationLevel.ORT_ENABLE_ALL };
        so.AppendExecutionProvider_DML(adapterIndex);
        queue = new ID3D12CommandQueue(Dml.Queue(so)); // ORT's own D3D12 queue: our copies and fences go on it, in order
        session = new InferenceSession(path, so);
        share = new FgShare(queue);
        var v = share.Values;
        for (int k = 0; k < 2; k++)
        {
            var b = session.CreateIoBinding();
            b.BindInput("a", v[k ^ 1]); b.BindInput("b", v[k]);
            b.BindOutput("flow", v[2]); b.BindOutput("mask", v[3]);
            bindings[k] = b;
        }
        for (int i = 0; i < 3; i++) Run(); // first runs compile the DirectML graph
    }

    // The renderer's view of the shared textures; Next() flips which half texture the next real frame goes to (the newest)
    public FgLink Next() { queued = false; share.Link.Cur ^= 1; return share.Link; }
    public FgLink Flow => share.Link;
    public FgLink Mask => share.Link;

    // Queues the model after the renderer's last frame and returns once submitted; Renderer.Interpolate waits for it on the GPU.
    // A no-op when IsCut already queued it for this pair.
    public void Run()
    {
        if (queued) { queued = false; return; }
        Queue();
    }

    void Queue()
    {
        share.BeforeRun();
        session.RunWithBinding(run, bindings[share.Link.Cur]);
        share.AfterRun();
    }

    // Scene cut: a sudden jump in frame difference (fast camera motion is large but not sudden). Mean absolute difference
    // of every 13th pixel's RGB, 0-255 (summed on the GPU by the renderer), against a running average of recent pairs.
    // The model is queued first, so the GPU starts it right after the half frame while the CPU waits for the sum; on a cut
    // its result is simply not used.
    public bool IsCut()
    {
        if (!queued) { Queue(); queued = true; }
        double d = share.Link.ReadDiff!() / (3.0 * ((W * H + 12) / 13));
        bool cut = diffAvg >= 0 && d > 40 && d > diffAvg * 4;
        if (!cut) diffAvg = diffAvg < 0 ? d : diffAvg * 0.8 + d * 0.2;
        return cut;
    }

    public void Dispose()
    {
        foreach (var b in bindings) b.Dispose();
        share.Dispose();
        session.Dispose(); run.Dispose();
    }
}
