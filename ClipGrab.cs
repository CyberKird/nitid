// F9: saves the last 32 real (new) frames from the card, about one second of a 30 fps game, as raw YUY2 1920x1080 in
// %APPDATA%\ElgatoPreview\clips\clip_<time>.yuv (frames in order), so frame generation can be tuned on real footage.
static class ClipGrab
{
    const int N = 32;
    static readonly byte[]?[] ring = new byte[]?[N];
    static int next, count;
    static readonly object gate = new();
    public static string LastSaved = "";

    public static void Add(ReadOnlySpan<byte> frame)
    {
        lock (gate)
        {
            var b = ring[next];
            if (b == null || b.Length != frame.Length) ring[next] = b = new byte[frame.Length];
            frame.CopyTo(b);
            next = (next + 1) % N; count = Math.Min(count + 1, N);
        }
    }

    public static void Save()
    {
        byte[][] frames;
        lock (gate)
        {
            frames = new byte[count][];
            for (int i = 0; i < count; i++) frames[i] = (byte[])ring[(next - count + i + N) % N]!.Clone();
        }
        if (frames.Length == 0) return;
        Task.Run(() =>
        {
            try
            {
                string dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "clips");
                Directory.CreateDirectory(dir);
                string path = Path.Combine(dir, $"clip_{DateTime.Now:yyyyMMdd_HHmmss}.yuv");
                using var f = File.Create(path);
                foreach (var fr in frames) f.Write(fr);
                LastSaved = path;
            }
            catch { }
        });
    }
}
