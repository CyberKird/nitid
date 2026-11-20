using System.Runtime.InteropServices;

// Match refresh: while the preview runs fullscreen, the monitor is set to a refresh that is a whole multiple of the output
// rate (144 Hz -> 120 Hz for 120 or 60 fps; without frame generation 60, so a 30 fps game gets exactly 4 refreshes a frame). Live, Windows composed the preview most of the evening (FreeSync off, the screen
// fixed at 144 Hz), and 120 fps on 144 refreshes shows one frame in five twice as long: "looks like 120 but feels odd".
// On a matching refresh every frame gets the same time on screen with or without FreeSync. CDS_FULLSCREEN makes the change
// temporary: Windows puts the saved mode back when the app exits, even after a crash.
static class DisplayMode
{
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
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettingsExW(string device, ref DEVMODE dm, IntPtr hwnd, int flags, IntPtr param);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettingsExW(string device, IntPtr dm, IntPtr hwnd, int flags, IntPtr param);
    const int CurrentMode = -1, RegistryMode = -2, CdsFullscreen = 4, FieldsFreq = 0x400000;

    static string? changed;   // device we set a temporary mode on
    static string key = "";
    public static string Note { get; private set; } = "";
    // The monitor runs at a refresh we set to match the rate: pacing Auto then always sits on the refreshes. Its direct/composed
    // signal (present-to-screen time) no longer tells the two apart at a fixed 120 Hz (6-12 ms both, live), so it flipped
    // between the free and locked grid, and each switch moved the picture's timeline (felt as rubber banding); a free 120 fps
    // grid also slides against a fixed 120 Hz and doubles a frame now and then.
    public static bool Active => changed != null;

    // fps 0: put the saved mode back (if we changed it). Called on every settings change; acts only when the wish changes.
    public static void Match(string device, int fps)
    {
        string k = device + "|" + fps;
        if (k == key) return;
        key = k;
        try
        {
            if (changed != null && (fps <= 0 || changed != device)) { ChangeDisplaySettingsExW(changed, IntPtr.Zero, IntPtr.Zero, 0, IntPtr.Zero); Note = ""; changed = null; }
            if (fps <= 0) return;
            var saved = Get(device, RegistryMode);
            if (saved.dmDisplayFrequency <= 0) return;
            int best = 0;
            foreach (var m in Modes(device))
                if (m.dmPelsWidth == saved.dmPelsWidth && m.dmPelsHeight == saved.dmPelsHeight && m.dmDisplayFrequency % fps == 0
                    && m.dmDisplayFrequency <= saved.dmDisplayFrequency && m.dmDisplayFrequency > best) best = m.dmDisplayFrequency;
            if (best == 0) { Note = $"no {fps}-multiple refresh at {saved.dmPelsWidth}x{saved.dmPelsHeight}"; return; }
            var cur = Get(device, CurrentMode);
            if (cur.dmDisplayFrequency == best) { Note = changed != null ? $"monitor at {best} Hz while playing" : ""; return; }
            var dm = saved; dm.dmDisplayFrequency = best; dm.dmFields |= FieldsFreq;
            int r = ChangeDisplaySettingsExW(device, ref dm, IntPtr.Zero, CdsFullscreen, IntPtr.Zero);
            if (r == 0) { changed = device; Note = $"monitor at {best} Hz while playing (back to {saved.dmDisplayFrequency} on exit)"; }
            else Note = $"could not set {best} Hz (code {r})";
        }
        catch (Exception e) { Note = "refresh match failed: " + e.Message; }
    }

    static DEVMODE Get(string device, int mode)
    {
        var dm = new DEVMODE { dmSize = (short)Marshal.SizeOf<DEVMODE>() };
        return EnumDisplaySettingsW(device, mode, ref dm) ? dm : default;
    }

    static IEnumerable<DEVMODE> Modes(string device)
    {
        var dm = new DEVMODE { dmSize = (short)Marshal.SizeOf<DEVMODE>() };
        for (int i = 0; EnumDisplaySettingsW(device, i, ref dm); i++) yield return dm;
    }

    // --modes <device>: list the refresh rates at the current size (diagnostics)
    public static int List(string device)
    {
        var cur = Get(device, CurrentMode);
        Console.WriteLine($"{device}: now {cur.dmPelsWidth}x{cur.dmPelsHeight} @ {cur.dmDisplayFrequency} Hz");
        foreach (var f in Modes(device).Where(m => m.dmPelsWidth == cur.dmPelsWidth && m.dmPelsHeight == cur.dmPelsHeight).Select(m => m.dmDisplayFrequency).Distinct().Order())
            Console.WriteLine($"  {f} Hz");
        return 0;
    }
}
