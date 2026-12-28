Texture2D Y : register(t0); Texture2D UV : register(t1);
SamplerState SL : register(s0); SamplerState SC : register(s1);
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
V VS(uint id : SV_VertexID) { V o; float2 t = float2((id << 1) & 2, id & 2); o.t = t; o.p = float4(t * float2(2, -2) + float2(-1, 1), 0, 1); return o; }
float3 Rgb(float y, float u, float v) {
    y = (y - 16.0 / 255.0) * (255.0 / 219.0);
    float2 c = (float2(u, v) - 128.0 / 255.0) * (255.0 / 224.0);
    return saturate(float3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x));
}
float4 PS(V i) : SV_Target { float2 c = UV.Sample(SC, i.t).rg; return float4(Rgb(Y.Sample(SL, i.t).r, c.x, c.y), 1); }
float Ly(int2 q) {
    uint w, h; Y.GetDimensions(w, h);
    q = clamp(q, int2(0, 0), int2(w * 2 - 1, h - 1));
    float4 t = Y.Load(int3(q.x >> 1, q.y, 0));
    return (q.x & 1) ? t.b : t.r;
}
float2 Cc(int2 k) {
    uint w, h; Y.GetDimensions(w, h);
    return Y.Load(int3(clamp(k, int2(0, 0), int2(w - 1, h - 1)), 0)).ga;
}
// mode 0 = Catmull-Rom bicubic luma, 1 = pixel-exact, 2 = bilinear luma. Chroma is 4:2:2 (half width): interpolated unless pixel-exact.
float4 Yuy(V i, int mode) {
    uint w, h; Y.GetDimensions(w, h);
    float2 p = i.t * float2(w * 2, h);
    int2 q = (int2)floor(p);
    float2 p0 = p - 0.5; int2 q0 = (int2)floor(p0); float2 f = p0 - floor(p0);
    float l;
    if (mode == 1) l = Ly(q);
    else if (mode == 2) l = lerp(lerp(Ly(q0), Ly(q0 + int2(1, 0)), f.x), lerp(Ly(q0 + int2(0, 1)), Ly(q0 + int2(1, 1)), f.x), f.y);
    else {
        float4 wx = float4(f.x * (-0.5 + f.x * (1.0 - 0.5 * f.x)), 1.0 + f.x * f.x * (-2.5 + 1.5 * f.x), f.x * (0.5 + f.x * (2.0 - 1.5 * f.x)), f.x * f.x * (-0.5 + 0.5 * f.x));
        float4 wy = float4(f.y * (-0.5 + f.y * (1.0 - 0.5 * f.y)), 1.0 + f.y * f.y * (-2.5 + 1.5 * f.y), f.y * (0.5 + f.y * (2.0 - 1.5 * f.y)), f.y * f.y * (-0.5 + 0.5 * f.y));
        l = 0;
        [unroll] for (int j = 0; j < 4; j++) {
            float r = 0;
            [unroll] for (int k = 0; k < 4; k++) r += wx[k] * Ly(q0 + int2(k - 1, j - 1));
            l += wy[j] * r;
        }
    }
    float2 c;
    if (mode == 1) c = Cc(int2(q.x >> 1, q.y));
    else {
        // chroma sample i sits on luma sample 2i (co-sited 4:2:2), so luma pixel x is at chroma position x / 2
        float2 cp = float2((p.x - 0.5) * 0.5, p.y - 0.5); int2 k0 = (int2)floor(cp); float2 cf = cp - floor(cp);
#if CHROMA_CR
        // Catmull-Rom on the chroma grid. At 1:1 this is exactly Microsoft's 4:2:2 -> 4:4:4 rule: even pixels take the
        // chroma sample, odd pixels (9 (c[i] + c[i+1]) - (c[i-1] + c[i+2])) / 16, rows untouched (vertical is already full).
        float4 cx = float4(cf.x * (-0.5 + cf.x * (1.0 - 0.5 * cf.x)), 1.0 + cf.x * cf.x * (-2.5 + 1.5 * cf.x), cf.x * (0.5 + cf.x * (2.0 - 1.5 * cf.x)), cf.x * cf.x * (-0.5 + 0.5 * cf.x));
        if (cf.y == 0) {
            c = cx.x * Cc(k0 + int2(-1, 0)) + cx.y * Cc(k0) + cx.z * Cc(k0 + int2(1, 0)) + cx.w * Cc(k0 + int2(2, 0));
        } else {
            float4 cy = float4(cf.y * (-0.5 + cf.y * (1.0 - 0.5 * cf.y)), 1.0 + cf.y * cf.y * (-2.5 + 1.5 * cf.y), cf.y * (0.5 + cf.y * (2.0 - 1.5 * cf.y)), cf.y * cf.y * (-0.5 + 0.5 * cf.y));
            c = 0;
            [unroll] for (int j = 0; j < 4; j++) {
                float2 r = 0;
                [unroll] for (int k = 0; k < 4; k++) r += cx[k] * Cc(k0 + int2(k - 1, j - 1));
                c += cy[j] * r;
            }
        }
#else
        c = lerp(lerp(Cc(k0), Cc(k0 + int2(1, 0)), cf.x), lerp(Cc(k0 + int2(0, 1)), Cc(k0 + int2(1, 1)), cf.x), cf.y);
#endif
    }
    return float4(Rgb(l, c.x, c.y), 1);
}
float4 PSYc(V i) : SV_Target { return Yuy(i, 0); }
float4 PSYp(V i) : SV_Target { return Yuy(i, 1); }
float4 PSYl(V i) : SV_Target { return Yuy(i, 2); }
