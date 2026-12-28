Texture2D Cur : register(t0); Texture2D Hist : register(t1);
cbuffer D : register(b0) { float4 k0; float4 k1; }; // k0: alpha, reset, mean ramp start, mean ramp end; k1: abs ramp start, end, clamp
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSDn(V i) : SV_Target {
    int2 q = int2(i.p.xy); uint w, h; Cur.GetDimensions(w, h);
    float4 c = Cur.Load(int3(q, 0)) * 255.0;
    if (k0.y > 0.5) return c / 255.0;
    float4 hs = Hist.Load(int3(q, 0)) * 255.0;
    float4 m = 0;
    [unroll] for (int y = -1; y <= 1; y++) [unroll] for (int x = -1; x <= 1; x++) {
        int2 r = clamp(q + int2(x, y), int2(0, 0), int2(w - 1, h - 1));
        m += abs(Cur.Load(int3(r, 0)) - Hist.Load(int3(r, 0)));
    }
    m *= 255.0 / 9.0;
    float4 a = abs(c - hs);
    // one decision per texel (two luma pixels and their shared chroma): mean over luma (18 samples) and each chroma channel
    float mean = max(max((m.x + m.z) * 0.5, m.y), m.w);
    float big = max(max(a.x, a.z), max(a.y, a.w));
    float still = saturate((k0.w - mean) / (k0.w - k0.z)) * saturate((k1.y - big) / (k1.y - k1.x));
    float4 o = c + clamp((hs - c) * (1.0 - k0.x), -k1.z, k1.z) * still;
    return o / 255.0;
}
