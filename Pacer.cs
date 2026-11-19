using System.Diagnostics;
using System.Runtime.InteropServices;

// Frame pacing clock: milliseconds on the QPC timeline, and a precise wait. A high-resolution waitable timer
// (CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, Windows 10 1803+) sleeps until just before the target, a short spin does the rest,
// so present times land within a few tens of microseconds without burning a core like a pure spin.
static class Pacer
{
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateWaitableTimerExW(IntPtr attrs, string? name, uint flags, uint access);
    [DllImport("kernel32.dll", SetLastError = true)] static extern bool SetWaitableTimer(IntPtr timer, ref long due, int period, IntPtr apc, IntPtr arg, bool resume);
    [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr h, uint ms);
    const uint HighResolution = 0x2, AllAccess = 0x1F0003;
    const double SpinMs = 0.35; // the high-resolution timer wakes up to ~0.3 ms late under load; spin the last bit

    [ThreadStatic] static IntPtr timer;
    static readonly double TickMs = 1000.0 / Stopwatch.Frequency;

    public static double Now => Stopwatch.GetTimestamp() * TickMs;
    public static double ToMs(long qpc) => qpc * TickMs;

    public static void WaitUntil(double ms)
    {
        double left = ms - Now;
        if (left <= 0) return;
        if (left > SpinMs)
        {
            if (timer == IntPtr.Zero) timer = CreateWaitableTimerExW(IntPtr.Zero, null, HighResolution, AllAccess);
            long due = -(long)((left - SpinMs) * 10000); // relative, 100 ns units
            if (timer != IntPtr.Zero && SetWaitableTimer(timer, ref due, 0, IntPtr.Zero, IntPtr.Zero, false)) WaitForSingleObject(timer, 1000);
            else while (ms - Now > 1.5) Thread.Sleep(1); // old Windows: coarse sleep, then spin
        }
        while (Now < ms) Thread.SpinWait(20);
    }
}

// Present cadence: planned vs actual present times. Jitter = |actual interval - planned interval| between consecutive presents.
sealed class Cadence
{
    readonly List<double> jitter = new(), error = new();
    double lastPlan = double.NaN, lastReal;

    public void Add(double plan, double real)
    {
        if (!double.IsNaN(lastPlan) && plan - lastPlan < 60) jitter.Add(Math.Abs((real - lastReal) - (plan - lastPlan)));
        error.Add(real - plan);
        lastPlan = plan; lastReal = real;
    }
    public void Break() => lastPlan = double.NaN; // a gap on purpose (hold, mode change): do not count it as jitter
    public int Count => error.Count;

    static double Pct(List<double> l, double p) { if (l.Count == 0) return 0; var c = l.ToArray(); Array.Sort(c); return c[Math.Min(c.Length - 1, (int)(c.Length * p))]; }
    public (double p50, double p99, double max) Jitter() => (Pct(jitter, 0.5), Pct(jitter, 0.99), jitter.Count == 0 ? 0 : jitter.Max());
    public (double p50, double p99) Error() => (Pct(error, 0.5), Pct(error, 0.99));
    public void Clear() { jitter.Clear(); error.Clear(); }
}

// Arrival time of each captured sample on the Pacer timeline. Two candidates: when ReadSample returned (USB and thread jitter)
// and the driver's capture timestamp (the card's own clock). Every 60 samples the steadier one is chosen (mean distance of
// the intervals from whole capture ticks). The capture time is shifted by the smallest read delay seen, so both sit on the
// same footing and switching between them moves the timeline by well under a millisecond.
sealed class ArrivalClock
{
    double lastRead = double.NaN, lastCap = double.NaN, tick = 1000.0 / 60, errRead, errCap, winMin = double.MaxValue, floor;
    int n;
    bool useCap;
    public string Source => useCap ? "capture" : "read";

    public double Arrival(double readMs, double ageMs)
    {
        if (double.IsNaN(ageMs)) { useCap = false; lastCap = double.NaN; lastRead = readMs; return readMs; }
        double cap = readMs - ageMs;
        winMin = Math.Min(winMin, ageMs);
        if (!double.IsNaN(lastCap))
        {
            double dc = cap - lastCap, dr = readMs - lastRead;
            if (dc > 10 && dc < 25) tick = tick * 0.98 + dc * 0.02;
            errCap += Math.Abs(dc - Math.Round(dc / tick) * tick);
            errRead += Math.Abs(dr - Math.Round(dr / tick) * tick);
            if (++n >= 60)
            {
                if (floor == 0 || !useCap) floor = winMin;
                else floor = floor * 0.8 + winMin * 0.2;
                useCap = errCap <= errRead;
                errCap = errRead = 0; n = 0; winMin = double.MaxValue;
            }
        }
        lastCap = cap; lastRead = readMs;
        return useCap ? cap + floor : readMs;
    }
}
