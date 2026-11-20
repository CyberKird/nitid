using System.Runtime.InteropServices;
using Vortice.DXGI;

// The refresh clock of the monitor the window is on: a background thread waits for its vblanks (IDXGIOutput.WaitForVBlank)
// and keeps the last one and the period. When the window is composed (no independent flip, so no FreeSync), a frame only
// reaches the screen on one of these refreshes. Presenting on a fixed multiple of the refresh (72 fps = every 2nd refresh at
// 144 Hz) gives every frame the same time on screen; 60 fps on 144 Hz alternates 2 and 3 refreshes (13.9 / 20.8 ms), the
// judder seen live (PresentMon: "Composed: Flip", display p99 19 ms). DwmGetCompositionTimingInfo was tried first: with
// two monitors it reported the other one's 165 Hz.
static class DisplayClock
{
    static Func<IDXGIOutput?>? source;
    static Thread? thread;
    static volatile string device = "";
    static double vblank = double.NaN, refresh = double.NaN;
    static readonly object gate = new();

    // The monitor's set refresh rate (Windows display settings). Under FreeSync the vblank spacing follows the presents, so
    // learning the period from vblanks gave 86-91 fps "locked" output live; only the phase comes from the vblanks.
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct DEVMODE
    {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string dmDeviceName;
        public short dmSpecVersion, dmDriverVersion, dmSize, dmDriverExtra; public int dmFields;
        public int dmPositionX, dmPositionY, dmDisplayOrientation, dmDisplayFixedOutput;
        public short dmColor, dmDuplex, dmYResolution, dmTTOption, dmCollate;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string dmFormName;
        public short dmLogPixels; public int dmBitsPerPel, dmPelsWidth, dmPelsHeight, dmDisplayFlags, dmDisplayFrequency;
        public int dmICMMethod, dmICMIntent, dmMediaType, dmDitherType, dmReserved1, dmReserved2, dmPanningWidth, dmPanningHeight;
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string device, int mode, ref DEVMODE dm);
    static double Nominal(string device)
    {
        var dm = new DEVMODE { dmSize = (short)Marshal.SizeOf<DEVMODE>() };
        if (!EnumDisplaySettingsW(device, -1, ref dm) || dm.dmDisplayFrequency <= 20) return double.NaN;
        int f = dm.dmDisplayFrequency; // 59, 119 ... are the 1000/1001 rates (59.94, 119.88)
        return (f + 1) % 30 == 0 ? 1000.0 * 1.001 / (f + 1) : 1000.0 / f;
    }

    // Starts (once) the vblank thread; output() returns the output the window is on now (checked every 2 s)
    public static void Start(Func<IDXGIOutput?> output)
    {
        source = output;
        if (thread != null) return;
        thread = new Thread(Loop) { IsBackground = true, Name = "vblank", Priority = ThreadPriority.AboveNormal };
        thread.Start();
    }

    public static bool Ok { get { lock (gate) return !double.IsNaN(refresh) && !double.IsNaN(vblank); } }
    public static double Refresh { get { lock (gate) return refresh; } }
    public static string Device => device;

    // The refresh moment nearest to t (extrapolated from the last vblank)
    public static double Nearest(double t)
    {
        lock (gate)
        {
            if (double.IsNaN(refresh) || double.IsNaN(vblank)) return t;
            return vblank + Math.Round((t - vblank) / refresh) * refresh;
        }
    }

    static void Loop()
    {
        IDXGIOutput? o = null;
        double checkAt = 0, last = double.NaN;
        while (true)
        {
            try
            {
                double now = Pacer.Now;
                if (o == null || now >= checkAt)
                {
                    checkAt = now + 2000;
                    var n = source?.Invoke();
                    if (n != null)
                    {
                        string name = n.Description.DeviceName;
                        if (o == null || name != device) { o?.Dispose(); o = n; device = name; last = double.NaN; lock (gate) { refresh = Nominal(name); vblank = double.NaN; } }
                        else { n.Dispose(); double nom = Nominal(name); if (!double.IsNaN(nom)) lock (gate) refresh = nom; } // the rate may change
                    }
                }
                if (o == null) { Thread.Sleep(200); continue; }
                o.WaitForVBlank();
                double t = Pacer.Now;
                if (!double.IsNaN(last))
                {
                    double dt = t - last;
                    lock (gate)
                    {
                        if (double.IsNaN(refresh) && dt > 3 && dt < 50) refresh = dt; // only when Windows gave no rate; else the set rate
                        vblank = t;
                    }
                }
                last = t;
            }
            catch { o?.Dispose(); o = null; Thread.Sleep(500); }
        }
    }
}
