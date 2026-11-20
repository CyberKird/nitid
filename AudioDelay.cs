// Audio delay line between the capture card and the output device, so the sound waits for the picture.
// The capture side writes interleaved float frames; the output side reads them back `CushionMs + DelayMs` later.
// The delay is never jumped: the reader plays slightly faster or slower (at most 0.5 %, about 9 cents, below what
// people hear as pitch) until the buffered amount matches the target, then locks back to exactly 1:1 on a whole
// sample so the steady state is a plain copy with no interpolation. The same loop absorbs clock drift between the
// card and the output device. 4-point Hermite interpolation while the rate is off 1:1.
sealed class DelayLine
{
    public const double MaxAdjust = 0.005;
    readonly int ch, sr;
    readonly float[] ring;
    readonly int cap; // frames
    long written;     // frames written so far
    double pos;       // read position, in frames since the start
    double rate = 1, availMs = -1;
    bool priming = true, correcting;
    readonly object gate = new();

    // Cushion against capture packet jitter: starts at MinCushionMs, +10 ms on every underrun (up to 80), -5 ms after each
    // quiet minute. Live the HD60 S showed 42 underruns with a fixed 20 ms.
    public const double MinCushionMs = 20, MaxCushionMs = 80;
    public double CushionMs { get; private set; } = MinCushionMs;
    // Part of the video delay the audio path already has on its own (WASAPI output buffer ~30 ms minus the ~9 ms the composed
    // picture spends before the screen), so it is not added twice
    public double CompensationMs { get; init; } = 21;
    long quietSince = Environment.TickCount64;
    public volatile float DelayMs;              // wanted extra delay (the video delay)
    public int Underruns { get; private set; }
    public double Rate { get { lock (gate) return rate; } }
    // Delay currently heard on top of the cushion (smoothed), for the stats
    public double CurrentMs { get { lock (gate) return Math.Max(0, availMs - CushionMs); } }

    public DelayLine(int channels, int sampleRate, double seconds = 2)
    {
        ch = channels; sr = sampleRate; cap = (int)(sampleRate * seconds);
        ring = new float[cap * ch];
    }

    long lastSet = long.MinValue / 2;

    // Follow the measured video delay: at most once a second and only when it moved by more than 2 ms, so frame time noise
    // never keeps the reader resampling. Returns true when the target changed.
    public bool Follow(double ms, long nowMs)
    {
        if (ms < 0) return false;
        float v = (float)Math.Clamp(ms, 0, 250);
        if (Math.Abs(v - DelayMs) <= 2 || nowMs - lastSet < 1000) return false;
        DelayMs = v; lastSet = nowMs;
        return true;
    }

    double TargetMs => CushionMs + Math.Max(0, DelayMs - CompensationMs);
    double TargetFrames => TargetMs * sr / 1000.0;

    public void Write(ReadOnlySpan<float> samples)
    {
        lock (gate)
        {
            int frames = samples.Length / ch;
            for (int f = 0; f < frames; f++)
            {
                int at = (int)((written + f) % cap) * ch;
                for (int c = 0; c < ch; c++) ring[at + c] = samples[f * ch + c];
            }
            written += frames;
            // reader stalled (output device gone, PC hiccup): never read overwritten audio, restart from the target
            if (written - pos > cap - 1024) { pos = written - TargetFrames; availMs = -1; }
        }
    }

    float At(long frame, int c) => ring[(int)(((frame % cap) + cap) % cap) * ch + c];

    public void Read(Span<float> dst)
    {
        lock (gate)
        {
            int frames = dst.Length / ch;
            double avail = written - pos;
            if (priming)
            {
                // start (or restart after an underrun) once the target amount is buffered: play from exactly target behind
                if (avail < TargetFrames) { dst.Clear(); return; }
                pos = Math.Floor(written - TargetFrames); priming = false; rate = 1; correcting = false; availMs = -1;
                avail = written - pos;
            }
            if (avail < frames * (1 + MaxAdjust) + 3)
            {
                Underruns++; priming = true; dst.Clear();
                CushionMs = Math.Min(MaxCushionMs, CushionMs + 10); quietSince = Environment.TickCount64;
                return;
            }
            // smoothed buffer level (capture packets arrive in 10 ms bursts) -> wanted rate
            double ms = avail * 1000.0 / sr;
            availMs = availMs < 0 ? ms : availMs + (ms - availMs) * Math.Min(1, frames / (0.4 * sr));
            if (CushionMs > MinCushionMs && Environment.TickCount64 - quietSince > 60000) { CushionMs = Math.Max(MinCushionMs, CushionMs - 5); quietSince = Environment.TickCount64; }
            double err = availMs - TargetMs;
            if (Math.Abs(err) > 2) correcting = true;
            double want = correcting ? 1 + Math.Clamp(err * 0.0005, -MaxAdjust, MaxAdjust) : 1;
            // finished: keep a tiny offset until the position reaches a whole sample, then lock to 1:1 there
            bool stopping = correcting && Math.Abs(err) < 0.5;
            if (stopping) want = 1 + (want >= 1 ? 0.0002 : -0.0002);
            double step = (want - rate) / frames, slew = 0.00001; // rate glides, never steps
            step = Math.Clamp(step, -slew, slew);
            for (int f = 0; f < frames; f++)
            {
                if (correcting) rate += step;
                long i = (long)Math.Floor(pos);
                double t = pos - i;
                if (!correcting || t == 0)
                    for (int c = 0; c < ch; c++) dst[f * ch + c] = At(i, c);
                else
                    for (int c = 0; c < ch; c++)
                    {
                        float y0 = At(i - 1, c), y1 = At(i, c), y2 = At(i + 1, c), y3 = At(i + 2, c);
                        double c1 = 0.5 * (y2 - y0), c2 = y0 - 2.5 * y1 + 2 * y2 - 0.5 * y3, c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
                        dst[f * ch + c] = (float)(((c3 * t + c2) * t + c1) * t + y1);
                    }
                double next = pos + (correcting ? rate : 1);
                // the fraction wraps (two whole samples passed at rate > 1, none at rate < 1): next is within |rate - 1| of a whole sample
                if (stopping && (long)Math.Floor(next) - i != 1 && Math.Abs(rate - 1) <= 0.0003)
                {
                    next = Math.Round(next); rate = 1; correcting = stopping = false; // off by at most 0.0003 of a sample
                }
                pos = next;
            }
        }
    }
}
