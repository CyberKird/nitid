Texture2D Src : register(t0); Texture3D Lut : register(t1);
SamplerState SL : register(s0);
cbuffer L : register(b0) { float4 A; float4 B; float4 C; float4 D; }; // A: 1/size, clarity, deband threshold. B: lut mix, lut size, dither. C/D: lut domain min, 1/range
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
static const float3 KY = float3(0.2126, 0.7152, 0.0722);
uint Pcg(uint v) { uint s = v * 747796405u + 2891336453u; uint w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u; return (w >> 22u) ^ w; }
float3 S(float2 p) { return Src.SampleLevel(SL, p * A.xy, 0).rgb; } // p in source pixels (centres at +0.5)
float4 PSLook(V i) : SV_Target {
    float2 p = i.p.xy; int2 q = int2(p);
    float3 c0 = Src.Load(int3(q, 0)).rgb, c = c0;
    uint h = Pcg(uint(q.x) | (uint(q.y) << 16));
    float flat = 0;
    if (A.w > 0) {
        // three rings of 4 symmetric samples (a linear gradient averages to itself); a ring counts only while every sample is
        // within the threshold of this pixel and the inner rings were flat too
        float ang = (h & 0xFFFF) * (6.2831853 / 65536.0), jit = 0.5 + 0.5 * ((h >> 16) & 0xFF) / 255.0;
        float3 sum = c0; float n = 1, w = 1;
        [unroll] for (int k = 0; k < 3; k++) {
            float r = jit * (k == 0 ? 6.0 : k == 1 ? 13.0 : 26.0);
            float2 d = float2(cos(ang), sin(ang)) * r, e = float2(-d.y, d.x);
            float3 s1 = S(p + d), s2 = S(p - d), s3 = S(p + e), s4 = S(p - e);
            float3 m = max(max(abs(s1 - c0), abs(s2 - c0)), max(abs(s3 - c0), abs(s4 - c0)));
            w = min(w, saturate(2.0 - max(m.r, max(m.g, m.b)) / A.w));
            if (k == 0) flat = w;
            sum += (s1 + s2 + s3 + s4) * w; n += 4 * w;
            ang += 2.39996;
        }
        c = sum / n;
    }
    if (B.x > 0) {
        float3 u = saturate((c - C.xyz) * D.xyz);
        c = lerp(c, Lut.SampleLevel(SL, u * ((B.y - 1) / B.y) + 0.5 / B.y, 0).rgb, B.x);
    }
    if (A.z > 0) {
        // band-pass of the source luma: 3x3 tent (4 bilinear taps on texel corners) minus a ~5 px blur
        float b1 = dot(S(p + float2(-0.5, -0.5)) + S(p + float2(0.5, -0.5)) + S(p + float2(-0.5, 0.5)) + S(p + float2(0.5, 0.5)), KY) * 0.25;
        float3 ring = S(p + float2(2.5, 0)) + S(p + float2(-2.5, 0)) + S(p + float2(0, 2.5)) + S(p + float2(0, -2.5))
                    + S(p + float2(1.8, 1.8)) + S(p + float2(-1.8, 1.8)) + S(p + float2(1.8, -1.8)) + S(p + float2(-1.8, -1.8));
        float b2 = dot(ring, KY) * (0.75 / 8.0) + b1 * 0.25;
        // contrast relative to the local mean, so dark and saturated colours (low luma) change as little as bright ones;
        // soft limiter: texture around a few % gets about +A.z x itself, large edges (HUD, silhouettes) almost nothing
        float d = (b1 - b2) / max(b2, 0.03);
        d = sign(d) * max(abs(d) - 0.006, 0);                         // coring: grain and compression noise are not boosted
        const float T2 = 0.06 * 0.06;
        float g = 1.0 + A.z * d * T2 / (T2 + d * d) * (1.0 - flat);   // flat areas: nothing (keeps debanded skies smooth)
        float mx = max(c.r, max(c.g, c.b));
        c *= min(g, 1.0 / max(mx, 1e-4)); // the same factor on R, G and B: hue and saturation stay exactly as they were, never clips
    }
    if (B.z > 0) {
        uint h2 = Pcg(h ^ 0x9E3779B9u);
        c += (((h2 & 0xFFFF) + (h2 >> 16)) / 65535.0 - 1.0) * (B.z / 1023.0); // triangular, +-1 step of 10 bits
    }
    return float4(saturate(c), 1);
}
