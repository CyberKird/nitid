using System.Diagnostics;
using System.Runtime.InteropServices;

// Wait until a Stopwatch timestamp with little CPU: sleep on a high-resolution waitable timer (Windows 10 1803+, no global
// timer resolution needed) until SpinMs before the target, then spin the rest. Falls back to Sleep(1) when the timer is
// not available. One timer per thread.
static class PreciseWait
{
    public const double SpinMs = 0.7; // measured (FgTest): the timer wakes up to ~0.5 ms late; with 0.7 the lateness equals a pure spin
    [DllImport("kernel32.dll")] static extern IntPtr CreateWaitableTimerExW(IntPtr attributes, IntPtr name, uint flags, uint access);
    [DllImport("kernel32.dll")] static extern bool SetWaitableTimerEx(IntPtr timer, in long due, int period, IntPtr completion, IntPtr arg, IntPtr wake, uint tolerableDelay);
    [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr handle, uint ms);
    const uint HighResolution = 0x2, TimerAllAccess = 0x1F0003;
    [ThreadStatic] static IntPtr timer;
    [ThreadStatic] static bool tried;

    public static void Until(long until)
    {
        if (!tried) { tried = true; timer = CreateWaitableTimerExW(IntPtr.Zero, IntPtr.Zero, HighResolution, TimerAllAccess); }
        while (true)
        {
            double left = (until - Stopwatch.GetTimestamp()) * 1000.0 / Stopwatch.Frequency;
            if (left <= 0) return;
            if (left > SpinMs)
            {
                if (timer == IntPtr.Zero) { if (left > 1.5) Thread.Sleep(1); else Thread.SpinWait(50); continue; }
                long due = -(long)((left - SpinMs) * 10_000); // relative, 100 ns units
                if (SetWaitableTimerEx(timer, due, 0, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, 0)) WaitForSingleObject(timer, uint.MaxValue);
            }
            else Thread.SpinWait(50);
        }
    }
}
