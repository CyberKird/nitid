// --audiotest <dir>: offline check of DelayLine with a virtual clock, no audio devices. The capture side delivers 10 ms
// packets with jitter and bursts, the output side reads 10 ms blocks on a clock 50 ppm faster. The video delay reported each
// second is noisy and jumps like toggling frame generation (5 ms -> 30 ms -> 5 ms). Channel 0 is a 1 kHz sine (clicks show
// as second-difference spikes), channel 1 carries the source frame index, so every output sample says how late it is.
// Prints settle times, rate range, underruns and the worst second difference; writes audiotest.csv (t, video, target, heard).
static class AudioTest
{
    public static void Run(string dir)
    {
        const int Sr = 48000, Pk = 480;
        var line = new DelayLine(2, Sr) { CompensationMs = 0 }; // the test drives the delay line itself, no output path to compensate
        var rnd = new Random(7);
        var csv = new List<string> { "t_s,video_ms,target_ms,heard_ms,rate" };
        long srcFrames = 0;
        double capClock = 0, outClock = 0; long packets = 0; // seconds of the next capture packet / output read
        var pkt = new float[Pk * 2]; var outBuf = new float[Pk * 2];
        double worstD2 = 0, cleanD2 = Math.Pow(2 * Math.PI * 1000.0 / Sr, 2) * 0.5;
        float p1 = float.NaN, p2 = float.NaN;
        double worstAt = 0, minRate = 1, maxRate = 1, nextVideo = 0;
        double heard = 0;
        var settle = new List<string>();
        double lastChange = -1, lastTarget = -1, offSum = 0; int offN = 0; bool settled = true;
        double Off() => offN > 0 ? offSum / offN : line.CushionMs; // cushion + packet size, measured while steady at 3..5 s
        for (double t = 0; t < 40; t += 0.0005)
        {
            while (capClock <= t)
            {
                int burst = rnd.NextDouble() < 0.1 ? 2 : 1; // sometimes two packets arrive together
                for (int b = 0; b < burst; b++)
                {
                    for (int i = 0; i < Pk; i++, srcFrames++)
                    {
                        pkt[i * 2] = (float)(0.5 * Math.Sin(2 * Math.PI * 1000.0 * srcFrames / Sr));
                        pkt[i * 2 + 1] = srcFrames / 1e6f;
                    }
                    line.Write(pkt);
                }
                packets += burst; // jitter around the card's steady clock, it does not accumulate
                capClock = packets * 0.010 + (rnd.NextDouble() < 0.1 ? 0.010 : 0) + rnd.NextDouble() * 0.002;
            }
            while (outClock <= t)
            {
                line.Read(outBuf);
                long nowFrame = (long)(outClock * Sr);
                if (outBuf[1] != 0) heard = (nowFrame - outBuf[1] * 1e6) * 1000.0 / Sr;
                for (int i = 0; i < Pk; i++)
                {
                    float v = outBuf[i * 2];
                    if (outBuf[i * 2 + 1] == 0) { p1 = p2 = float.NaN; continue; } // silence (priming): not a click inside the sound
                    if (!float.IsNaN(p2) && Math.Abs(v - 2 * p1 + p2) > worstD2) { worstD2 = Math.Abs(v - 2 * p1 + p2); worstAt = outClock; }
                    p2 = p1; p1 = v;
                }
                minRate = Math.Min(minRate, line.Rate); maxRate = Math.Max(maxRate, line.Rate);
                outClock += Pk / (Sr * 1.00005);
            }
            if (t >= nextVideo)
            {
                double video = (t < 5 ? 5 : t < 20 ? 30 : 5) + (rnd.NextDouble() - 0.5) * 3; // +-1.5 ms noise
                if (line.Follow(video, (long)(t * 1000)) && Math.Abs(line.DelayMs - lastTarget) > 5) { lastChange = t; settled = false; }
                lastTarget = line.DelayMs;
                if (t >= 3 && t < 5) { offSum += heard - line.DelayMs; offN++; }
                csv.Add($"{t:F2},{video:F1},{line.DelayMs:F1},{heard - Off():F2},{line.Rate:F5}");
                nextVideo += 0.25;
            }
            if (!settled && Math.Abs(heard - Off() - line.DelayMs) < 1.5)
            {
                settle.Add($"{line.DelayMs:F0} ms reached {t - lastChange:F1} s after the change"); settled = true;
            }
        }
        string msg = $"audiotest: {string.Join("; ", settle)}; rate {minRate:F4}..{maxRate:F4}; underruns {line.Underruns}; " +
                     $"worst 2nd diff {worstD2:F4} at {worstAt:F2} s (clean sine {cleanD2:F4}); base latency (cushion + packet) {Off():F1} ms; final heard {heard - Off():F1} ms vs target {line.DelayMs:F1}";
        Console.WriteLine(msg);
        File.WriteAllLines(Path.Combine(dir, "audiotest.csv"), csv);
        File.AppendAllText(Path.Combine(dir, "audiotest.txt"), msg + Environment.NewLine);
    }
}
