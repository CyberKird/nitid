// Pace mode (K): Auto decides live whether frame generation must sit on the monitor's refreshes. With independent flip
// (FreeSync works) any rate is shown evenly as it is, so the grid stays free (60/90/120 exactly). When the desktop
// compositor takes the frames (an overlay on top, the stats window, notifications) the monitor stays at its fixed refresh
// and 60 or 120 fps judder, so the grid moves onto whole refreshes (2 per frame at 144 Hz = 72 fps; every refresh was
// measured too heavy). The signal is FgPresenter.Latency: ~1 ms direct, ~9 ms composed.
sealed class PaceAuto
{
    public const int Auto = 0, On = 1, Off = 2;
    public static readonly string[] Names = ["auto", "on", "off"];
    bool composed;
    double seen = double.NaN, pendingSince = double.NaN, lastSwitch = double.NegativeInfinity;
    public bool Composed => composed;
    public double Latency => seen;

    // Lock or not for this mode and the latest latency (hysteresis 3..5 ms; no data keeps the last decision)
    public bool Lock(int mode, double latency)
    {
        if (!double.IsNaN(latency))
        {
            // Live the median moved between ~1.8 (direct) and ~5.8 ms within a second, and each switch restarts the frame grid
            // (felt as lag). So: wide band (direct under 3.5, composed over 6.5), the new state must hold 3 s, at most one switch
            // every 10 s.
            bool first = double.IsNaN(seen);
            seen = latency;
            double now = Pacer.Now;
            bool want = latency > 6.5 ? true : latency < 3.5 ? false : composed;
            if (first) { composed = want; lastSwitch = now; Log($"{(composed ? "composed" : "direct")}, {latency:F1} ms to screen, mode {Names[Math.Clamp(mode, 0, 2)]}"); }
            else if (want == composed) pendingSince = double.NaN;
            else
            {
                if (double.IsNaN(pendingSince)) pendingSince = now;
                if (now - pendingSince >= 3000 && now - lastSwitch >= 10000)
                {
                    composed = want; lastSwitch = now; pendingSince = double.NaN;
                    Log($"{(composed ? "composed" : "direct")}, {latency:F1} ms to screen, mode {Names[Math.Clamp(mode, 0, 2)]}");
                }
            }
        }
        return mode == On || (mode == Auto && composed);
    }

    // Changes only, so it can be checked without the stats window (which itself makes Windows compose the picture)
    static readonly string LogFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "pacing.log");
    static void Log(string s) { try { File.AppendAllText(LogFile, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss}  {s}{Environment.NewLine}"); } catch { } }

    public string Note(int mode) => mode == Auto
        ? $"pacing auto: {(double.IsNaN(seen) ? "measuring" : composed ? "composed by Windows, on refreshes" : "direct (FreeSync), free rate")}{(double.IsNaN(seen) ? "" : $", {seen:F1} ms to screen")}"
        : $"pacing {Names[mode]}{(double.IsNaN(seen) ? "" : $" ({(composed ? "composed" : "direct")}, {seen:F1} ms to screen)")}";
}
