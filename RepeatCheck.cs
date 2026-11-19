using System.Runtime.Intrinsics;
using System.Runtime.Intrinsics.X86;

// Repeat detection for the capture loop (Program.IsNew). A game below the capture rate arrives as repeats with capture noise
// (+-2 on a third of the bytes on the HD60 S, real changes reach 200). Same rule as before: every 5th byte against the last
// frame that was new, within 6. Only those sampled bytes are kept (a fifth of the frame, not a 4 MB copy). SSSE3 gathers 16
// samples from each 80 bytes with shuffles; scalar for the tail. No allocation after the first frame.
sealed class RepeatCheck
{
    const int Stride = 5, Tolerance = 6, Block = 16 * Stride; // 16 samples per 80 bytes
    static readonly Vector128<byte>[] Masks = new Vector128<byte>[Stride];
    byte[]? prev;
    int len;

    static RepeatCheck()
    {
        // mask j picks the samples that fall in the j-th 16-byte chunk of a block into their sample slot (0x80 = zero)
        for (int j = 0; j < Stride; j++)
        {
            Span<byte> m = stackalloc byte[16];
            for (int s = 0; s < 16; s++) m[s] = 5 * s / 16 == j ? (byte)(5 * s - 16 * j) : (byte)0x80;
            Masks[j] = Vector128.Create((ReadOnlySpan<byte>)m);
        }
    }

    static unsafe Vector128<byte> Gather(byte* b)
    {
        var g = Ssse3.Shuffle(Sse2.LoadVector128(b), Masks[0]);
        g = Sse2.Or(g, Ssse3.Shuffle(Sse2.LoadVector128(b + 16), Masks[1]));
        g = Sse2.Or(g, Ssse3.Shuffle(Sse2.LoadVector128(b + 32), Masks[2]));
        g = Sse2.Or(g, Ssse3.Shuffle(Sse2.LoadVector128(b + 48), Masks[3]));
        return Sse2.Or(g, Ssse3.Shuffle(Sse2.LoadVector128(b + 64), Masks[4]));
    }

    public unsafe bool IsNew(ReadOnlySpan<byte> cur)
    {
        int n = (cur.Length + Stride - 1) / Stride;
        fixed (byte* c = cur)
        {
            if (prev == null || len != cur.Length) { prev = new byte[n]; len = cur.Length; Keep(c, n); return true; }
            fixed (byte* p = prev)
            {
                int i = 0;
                if (Ssse3.IsSupported)
                {
                    var tol = Vector128.Create((byte)Tolerance);
                    for (; (long)(i + 16) * Stride <= cur.Length; i += 16)
                    {
                        Vector128<byte> g = Gather(c + (long)i * Stride), q = Sse2.LoadVector128(p + i);
                        var d = Sse2.Or(Sse2.SubtractSaturate(g, q), Sse2.SubtractSaturate(q, g)); // |g - q| per byte
                        if (Sse2.SubtractSaturate(d, tol) != Vector128<byte>.Zero) goto changed;
                    }
                }
                for (; i < n; i++) if ((uint)(c[(long)i * Stride] - p[i] + Tolerance) > 2 * Tolerance) goto changed; // |d| > 6
                return false;
            }
        changed:
            Keep(c, n);
            return true;
        }
    }

    unsafe void Keep(byte* c, int n)
    {
        fixed (byte* p = prev)
        {
            int i = 0;
            if (Ssse3.IsSupported)
                for (; (long)(i + 16) * Stride <= len; i += 16) Sse2.Store(p + i, Gather(c + (long)i * Stride));
            for (; i < n; i++) p[i] = c[(long)i * Stride];
        }
    }
}
