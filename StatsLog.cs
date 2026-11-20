// One line per second of frame generation stats in %APPDATA%\ElgatoPreview\stats.log, so pacing can be checked while the
// user plays without the stats window (which itself makes Windows compose the picture). Starts over past 2 MB.
static class StatsLog
{
    static readonly string File_ = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "ElgatoPreview", "stats.log");

    public static void Write(string line)
    {
        try
        {
            var fi = new FileInfo(File_);
            if (fi.Exists && fi.Length > 2_000_000) fi.Delete();
            File.AppendAllText(File_, $"{DateTime.Now:HH:mm:ss}  {line}{Environment.NewLine}");
        }
        catch { }
    }
}
