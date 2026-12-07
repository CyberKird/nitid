using NAudio.CoreAudioApi;

// The audio device names for the settings window, read once off the UI thread (NAudio's endpoint enumeration takes ~0.7 s,
// it also touches the capture card's audio endpoint) and kept. F2 never waits for it: the lists fill in when it is done.
static class AudioNames
{
    static readonly object gate = new();
    static Task? job;
    public static string[] In { get; private set; } = [];
    public static string[] Out { get; private set; } = [];
    public static volatile bool Ready;
    public static event Action? Loaded; // raised on a pool thread

    // Starts the read (once). `after` lets the caller hold it back, e.g. until the video has been arriving for a while.
    public static void Start(Func<bool>? waitFor = null)
    {
        lock (gate)
        {
            if (job != null) return;
            job = Task.Run(() =>
            {
                if (waitFor != null) for (int i = 0; i < 150 && !waitFor(); i++) Thread.Sleep(200);
                try { In = AudioBridge.Names(DataFlow.Capture); Out = AudioBridge.Names(DataFlow.Render); } catch { }
                Ready = true; Loaded?.Invoke();
            });
        }
    }
}
