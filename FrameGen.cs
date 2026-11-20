using Microsoft.ML.OnnxRuntime;
using Vortice.Direct3D12;

// RIFE 4.22 lite (MIT, hzwer / vs-rife weights) on DirectML: two half-size RGBA frames and a timestep in, flow + blend mask out.
// The picture itself is warped and blended at full size by Renderer.Interpolate. All data stays on the GPU (FgShare).
sealed class FrameGen : IDisposable
{
    public const string ModelFile = "rife422lite_flowt_960x544.onnx"; // export: rife-bench scripts\export_flowt.py
    const int W = Renderer.HalfW, H = Renderer.HalfH;
    readonly InferenceSession session;
    readonly RunOptions run = new();
    readonly ID3D12CommandQueue queue;
    readonly FgShare share;
    readonly OrtIoBinding[] bindings = new OrtIoBinding[2]; // [k]: the newest half frame is input k
    double diffAvg = -1;
    // Timestep: a 2-byte CPU tensor, bound again before every run (ORT takes its value at bind time; ~32 B allocated per run)
    readonly Float16[] step = new Float16[1];
    readonly OrtValue stepIn;

    public FrameGen(int adapterIndex)
    {
        string path = Path.Combine(AppContext.BaseDirectory, "models", ModelFile);
        if (!File.Exists(path)) throw new FileNotFoundException("frame generation model missing: models\\" + ModelFile);
        using var so = new SessionOptions { EnableMemoryPattern = false, ExecutionMode = ExecutionMode.ORT_SEQUENTIAL, GraphOptimizationLevel = GraphOptimizationLevel.ORT_ENABLE_ALL };
        so.AppendExecutionProvider_DML(adapterIndex);
        queue = new ID3D12CommandQueue(Dml.Queue(so)); // ORT's own D3D12 queue: our copies and fences go on it, in order
        session = new InferenceSession(path, so);
        share = new FgShare(queue);
        stepIn = OrtValue.CreateTensorValueFromMemory(step, [1, 1, 1, 1]);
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
    public long Pair { get; private set; } // counts real frames: a new pair starts with every Next()
    public FgLink Next() { Pair++; share.Link.Cur ^= 1; return share.Link; }
    public FgLink Flow => share.Link;
    public FgLink Mask => share.Link;

    public void Run() => Run(0.5f);

    // Queues the model at time t of the pair (previous, newest) after the renderer's last GPU work and returns once submitted;
    // Renderer.Interpolate waits for it on the GPU. 1/2 for 60 fps output, 1/3 2/3 for 90, 1/4 1/2 3/4 for 120. Several runs
    // per pair are fine: each one waits on the GPU for the Interpolate before it (shared fence), which reads flow and mask.
    public void Run(float t)
    {
        step[0] = (Float16)Math.Clamp(t, 0f, 1f);
        var b = bindings[share.Link.Cur];
        b.BindInput("t", stepIn); // a CPU input is copied when bound (bound once it stays at that value): bind every run
        share.BeforeRun();
        session.RunWithBinding(run, b);
        share.AfterRun();
    }

    // Scene cut: a sudden jump in frame difference (fast camera motion is large but not sudden). Mean absolute difference
    // of every 13th pixel's RGB, 0-255 (summed on the GPU by the renderer), against a running average of recent pairs.
    // (The model is no longer queued before the sum: with several timesteps per pair the first one is not known here.)
    public bool IsCut()
    {
        double d = share.Link.ReadDiff!() / (3.0 * ((W * H + 12) / 13));
        bool cut = diffAvg >= 0 && d > 40 && d > diffAvg * 4;
        if (!cut) diffAvg = diffAvg < 0 ? d : diffAvg * 0.8 + d * 0.2;
        return cut;
    }

    public void Dispose()
    {
        foreach (var b in bindings) b.Dispose();
        share.Dispose();
        session.Dispose(); run.Dispose(); stepIn.Dispose();
    }
}
