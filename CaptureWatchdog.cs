using System.Runtime.InteropServices;
using Vortice.MediaFoundation;

// ReadSample blocks for ever when the card hands out nothing, which happened live after a quick close and reopen (the HD60 S
// was still being released): the preview stayed black with no message. If no sample comes for 3 s, shut the source down
// from here; ReadSample then fails and the capture loop reopens the device.
static class CaptureWatchdog
{
    static IMFMediaSource? source;
    static long lastTick;
    static Thread? thread;
    static readonly object gate = new();
    public static int Restarts;

    public static void Opened(IMFMediaSource s)
    {
        lock (gate) { source = s; lastTick = Environment.TickCount64; }
        if (thread != null) return;
        thread = new Thread(Loop) { IsBackground = true, Name = "capture watchdog" };
        thread.Start();
    }

    public static void Sample() => Volatile.Write(ref lastTick, Environment.TickCount64);

    // Keep the screen on while the preview runs: the controller talks to the console, not the PC, so Windows saw no input
    // and turned the display off mid-game after its idle time (SmoovPlay found the same). Held by this long-lived thread,
    // released when the app exits.
    [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint flags);
    const uint EsContinuous = 0x80000000, EsSystemRequired = 0x1, EsDisplayRequired = 0x2;

    static void Loop()
    {
        SetThreadExecutionState(EsContinuous | EsSystemRequired | EsDisplayRequired);
        while (true)
        {
            Thread.Sleep(500);
            lock (gate)
            {
                if (source == null || Environment.TickCount64 - Volatile.Read(ref lastTick) < 3000) continue;
                try { source.Shutdown(); } catch { }
                source = null; Restarts++;
            }
        }
    }
}
