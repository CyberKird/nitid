using NAudio.CoreAudioApi;
using NAudio.Wave;

// Capture card audio -> speakers/headphones through WASAPI shared mode, delayed by the video delay (DelayLine) so sound and
// picture line up. Played by this process, so Discord window share can carry it as application audio.
sealed class AudioBridge : IDisposable
{
    readonly WasapiCapture cap;
    readonly WasapiOut output;
    readonly MMDevice inDev, outDev;
    readonly DelayLine line;
    volatile float peak;
    public double DelayMs => line.CurrentMs;
    public float TargetMs => line.DelayMs;
    public int Underruns => line.Underruns;
    public double CushionMs => line.CushionMs;
    public float PeakDb => peak <= 0.00001f ? -99f : 20f * MathF.Log10(peak);
    public string Label => $"{inDev.FriendlyName} -> {outDev.FriendlyName}";

    public static string[] Names(DataFlow flow)
    {
        using var e = new MMDeviceEnumerator();
        return e.EnumerateAudioEndPoints(flow, DeviceState.Active).Select(d => d.FriendlyName).ToArray();
    }

    // The measured video delay (ms); DelayLine.Follow decides when to move (at most once a second, only for changes over 2 ms)
    public void SetVideoDelay(double ms) => line.Follow(ms, Environment.TickCount64);

    // name = part of the endpoint's friendly name; "" output = Windows default
    public AudioBridge(string inName, string outName, double videoDelayMs)
    {
        using var e = new MMDeviceEnumerator();
        inDev = e.EnumerateAudioEndPoints(DataFlow.Capture, DeviceState.Active).FirstOrDefault(d => d.FriendlyName.Contains(inName, StringComparison.OrdinalIgnoreCase))
            ?? throw new InvalidOperationException($"No audio input matching '{inName}'.");
        outDev = outName == "" ? e.GetDefaultAudioEndpoint(DataFlow.Render, Role.Multimedia)
            : e.EnumerateAudioEndPoints(DataFlow.Render, DeviceState.Active).FirstOrDefault(d => d.FriendlyName.Contains(outName, StringComparison.OrdinalIgnoreCase))
            ?? throw new InvalidOperationException($"No audio output matching '{outName}'.");

        cap = new WasapiCapture(inDev, true, 20);
        var fmt = cap.WaveFormat;
        bool flt = fmt.Encoding == WaveFormatEncoding.IeeeFloat || (fmt is WaveFormatExtensible x && x.SubFormat == NAudio.Dmo.AudioMediaSubtypes.MEDIASUBTYPE_IEEE_FLOAT);
        if (!(flt && fmt.BitsPerSample == 32) && fmt.BitsPerSample != 16) throw new InvalidOperationException($"Unsupported audio format {fmt}.");
        line = new DelayLine(fmt.Channels, fmt.SampleRate) { DelayMs = (float)Math.Clamp(videoDelayMs, 0, 250) };
        float[] tmp = [];
        cap.DataAvailable += (_, a) =>
        {
            int n = a.BytesRecorded / (flt ? 4 : 2);
            if (tmp.Length < n) tmp = new float[n];
            float m = 0;
            for (int i = 0; i < n; i++)
            {
                float v = flt ? BitConverter.ToSingle(a.Buffer, i * 4) : BitConverter.ToInt16(a.Buffer, i * 2) / 32768f;
                tmp[i] = v; m = Math.Max(m, Math.Abs(v));
            }
            line.Write(tmp.AsSpan(0, n - n % fmt.Channels));
            peak = m;
        };
        output = new WasapiOut(outDev, AudioClientShareMode.Shared, true, 30);
        output.Init(new LineReader(line, fmt, flt));
        cap.StartRecording();
        output.Play();
    }

    public void Dispose()
    {
        try { output.Stop(); } catch { }
        try { cap.StopRecording(); } catch { }
        Thread.Sleep(200); // give the driver's in-flight audio transfers time to complete before the stream is released
        cap.Dispose(); output.Dispose(); inDev.Dispose(); outDev.Dispose();
    }
}

// WaveProvider face of the delay line in the capture format (float32 or 16-bit)
sealed class LineReader(DelayLine line, WaveFormat fmt, bool flt) : IWaveProvider
{
    float[] tmp = [];
    public WaveFormat WaveFormat => fmt;
    public int Read(byte[] buffer, int offset, int count)
    {
        int n = count / (flt ? 4 : 2);
        n -= n % fmt.Channels;
        if (tmp.Length < n) tmp = new float[n];
        line.Read(tmp.AsSpan(0, n));
        if (flt) Buffer.BlockCopy(tmp, 0, buffer, offset, n * 4);
        else for (int i = 0; i < n; i++) BitConverter.TryWriteBytes(buffer.AsSpan(offset + i * 2), (short)Math.Clamp(tmp[i] * 32768f, -32768f, 32767f));
        return count; // always full: silence while priming or after an underrun
    }
}
