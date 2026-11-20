using Vortice;
using Vortice.DXGI;

enum GpuVendor { Unknown, Nvidia, Amd, Intel }

// One graphics adapter as DXGI reports it
sealed record GpuInfo(int Index, string Name, GpuVendor Vendor, ulong VramBytes, bool Software, Luid Luid)
{
    public string VendorName => Vendor switch { GpuVendor.Nvidia => "NVIDIA", GpuVendor.Amd => "AMD", GpuVendor.Intel => "Intel", _ => "unknown vendor" };
    public string Label => VramBytes > 0 ? $"{Name} ({VramBytes / 1073741824.0:0.#} GB)" : Name;
    // A real graphics card: not Microsoft's software renderer and not a virtual display adapter without video memory
    public bool Usable => !Software && VramBytes >= 256UL * 1024 * 1024;
}

// Finds the graphics card at start-up, whatever its maker: the renderer (D3D11) and frame generation (DirectML) both run on it.
// Nothing to set up. --gpu <part of the name> picks another one on a PC with several.
static class Adapters
{
    public static string? Wanted;
    public static GpuInfo? Current { get; private set; }

    static GpuVendor VendorOf(uint id) => id switch
    {
        0x10DE => GpuVendor.Nvidia,
        0x1002 or 0x1022 => GpuVendor.Amd,
        0x8086 or 0x8087 => GpuVendor.Intel,
        _ => GpuVendor.Unknown,
    };

    public static GpuInfo[] List()
    {
        using var f = DXGI.CreateDXGIFactory1<IDXGIFactory1>();
        return List(f);
    }

    static GpuInfo[] List(IDXGIFactory1 f)
    {
        var all = new List<GpuInfo>();
        for (uint i = 0; f.EnumAdapters1(i, out var a).Success; i++)
            using (a)
            {
                var d = a.Description1;
                all.Add(new GpuInfo((int)i, d.Description.TrimEnd('\0', ' '), VendorOf(d.VendorId), (ulong)d.DedicatedVideoMemory,
                    d.Flags.HasFlag(AdapterFlags.Software), d.Luid));
            }
        return all.ToArray();
    }

    // The adapter to render on: the one asked for with --gpu, else the one Windows calls high performance (the discrete card on a
    // laptop that also has an integrated one), unless that is a software or virtual adapter; then the real card with most video memory.
    public static IDXGIAdapter1 Open(IDXGIFactory6 factory)
    {
        var all = List(factory);
        GpuInfo? pick = null;
        if (!string.IsNullOrEmpty(Wanted)) pick = all.FirstOrDefault(g => g.Usable && g.Name.Contains(Wanted, StringComparison.OrdinalIgnoreCase));
        if (pick == null && factory.EnumAdapterByGpuPreference(0, GpuPreference.HighPerformance, out IDXGIAdapter1? pref).Success && pref != null)
        {
            using (pref) { var luid = pref.Description1.Luid; pick = all.FirstOrDefault(g => g.Usable && g.Luid.Equals(luid)); }
        }
        pick ??= all.Where(g => g.Usable).OrderByDescending(g => g.VramBytes).FirstOrDefault() ?? all.FirstOrDefault();
        if (pick == null) throw new InvalidOperationException("No graphics adapter found.");
        Current = pick;
        factory.EnumAdapters1((uint)pick.Index, out var a).CheckError();
        return a;
    }
}
