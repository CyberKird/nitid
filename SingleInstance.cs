using System.Diagnostics;
using System.Runtime.InteropServices;

// One preview at a time: a second copy cannot open the capture card and only shows black (seen live after a crash left the
// first copy running). A second start brings the running window to the front and exits.
static class SingleInstance
{
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int cmd);
    static Mutex? mutex;

    public static bool Claim()
    {
        mutex = new Mutex(true, @"Local\ElgatoPreview.SingleInstance", out bool first);
        if (first) return true;
        var me = Process.GetCurrentProcess();
        foreach (var p in Process.GetProcessesByName(me.ProcessName))
            if (p.Id != me.Id && p.MainWindowHandle != IntPtr.Zero) { ShowWindow(p.MainWindowHandle, 9); SetForegroundWindow(p.MainWindowHandle); }
        return false;
    }
}
