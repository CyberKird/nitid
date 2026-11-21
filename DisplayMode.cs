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
    // The monitor runs at a refresh matched to the rate: pacing Auto then uses the vblank-aligned grid (FgScheduler.VblankAlign)
    // and ignores its direct/composed signal, which no longer tells the two apart at a fixed 120 Hz (6-12 ms both, live): it
    // flipped between grids, and each switch moved the picture's timeline (felt as rubber banding).
    public static bool Active => matched;
    static bool matched;
    static System.Threading.Timer? recheck;

    // fps 0: put the saved mode back (if we changed it). Called on every settings change; acts only when the wish changes.
    public static void Match(string device, int fps)
    {
        string k = device + "|" + fps;
        if (k == key) return;
        key = k;
        // A quick restart set the mode while the previous copy still held it, then its exit put 144 Hz back (seen live): look
        // again every 3 s and set the mode once more if the monitor is not where it should be.
        recheck ??= new System.Threading.Timer(_ => { lock (gate) { string w = key; key = ""; Apply(w); } }, null, 3000, 3000);
        lock (gate) Apply(k);
    }
    static readonly object gate = new();

    static void Apply(string k)
    {
        key = k;
        int bar = k.LastIndexOf('|');
        string device = k[..bar]; int fps = int.Parse(k[(bar + 1)..]);
        bool ok = false; // published at the end only: the 3 s re-check briefly read "not matched" mid-way and the pacing
                         // switched grids and back every 3 s (each a jump), live
        try
        {
            if (changed != null && (fps <= 0 || changed != device)) { ChangeDisplaySettingsExW(changed, IntPtr.Zero, IntPtr.Zero, 0, IntPtr.Zero); Note = ""; changed = null; }
            if (fps <= 0) return;
            var saved = Get(device, RegistryMode);
            if (saved.dmDisplayFrequency <= 0) return;
            // The highest whole multiple of the rate the monitor offers (120 for 60 and 120 fps, so toggling frame generation
            // never changes the mode), and its 1000/1001 twin (119 = 119.88 Hz) instead when the measured capture is 59.94
            // (a PS5): then the frame grid never slides against the monitor. The capture rate is measured once per run
            // (FgScheduler), so this switches at most once; switching 119/120 on every wobble crashed the PC live.
            int top = 0; bool hasTwin = false;
            var all = Modes(device).Where(m => m.dmPelsWidth == saved.dmPelsWidth && m.dmPelsHeight == saved.dmPelsHeight).Select(m => m.dmDisplayFrequency).ToHashSet();
            foreach (int f in all) if (f % fps == 0 && f <= saved.dmDisplayFrequency && f > top) top = f;
            hasTwin = top > 0 && all.Contains(top - 1);
            // the last run's capture rate until this run has measured its own, so a restart goes straight to the right mode
            // (each mode change blanks the screen; a restart used to cost three: back to 144, 120, then 119.88)
            double cap = FgScheduler.CaptureHz;
            try
            {
                if (cap > 20) { if (Math.Abs(cap - lastCap) > 0.005) { File.WriteAllText(CapFile, cap.ToString("F3", System.Globalization.CultureInfo.InvariantCulture)); lastCap = cap; } }
                else { if (lastCap == 0 && File.Exists(CapFile)) lastCap = double.Parse(File.ReadAllText(CapFile), System.Globalization.CultureInfo.InvariantCulture); cap = lastCap; }
            }
            catch { }
            bool ntsc = cap > 20 && Math.Abs(cap * 1.001 - Math.Round(cap * 1.001)) < Math.Abs(cap - Math.Round(cap)) && Math.Abs(cap * 1.001 - Math.Round(cap * 1.001)) < 0.02;
            int best = hasTwin && ntsc ? top - 1 : top;
            if (best == 0) { Note = $"no {fps}-multiple refresh at {saved.dmPelsWidth}x{saved.dmPelsHeight}"; return; }
            var cur = Get(device, CurrentMode);
            // already there and either ours or the user's own setting: nothing to do (a mode left by a closing copy is not ours,
            // so it is set again below and stays after that copy's exit)
            if (cur.dmDisplayFrequency == best && (changed == device || saved.dmDisplayFrequency == best)) { ok = true; if (changed == null) Note = ""; return; }
            var dm = saved; dm.dmDisplayFrequency = best; dm.dmFields |= FieldsFreq;
            int r = ChangeDisplaySettingsExW(device, ref dm, IntPtr.Zero, CdsFullscreen, IntPtr.Zero);
            if (r == 0) { changed = device; ok = true; Note = $"monitor at {best} Hz while playing (capture {cap:F2} Hz; back to {saved.dmDisplayFrequency} on exit)"; }
            else Note = $"could not set {best} Hz (code {r})";
        }
        catch (Exception e) { Note = "refresh match failed: " + e.Message; }
        finally { matched = ok; Log(k); }
    }
    static void Log(string k)
    {
        if (Note != logged) { logged = Note; try { File.AppendAllText(LogFile, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss}  refresh: {(Note == "" ? "as set in Windows" : Note)} ({k}){Environment.NewLine}"); } catch { } }
    }
    static string logged = "-";
    static double lastCap;
    static readonly string CapFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "capture-hz.txt");
    static readonly string LogFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "pacing.log");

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
