Texture2D T0 : register(t0); Texture2D T1 : register(t1); Texture2D Fl : register(t2); Texture2D Mk : register(t3);
SamplerState SL : register(s0);
cbuffer C : register(b0) { float2 src; float steady; float tol; float s0; float s1; float tb; float tt; float4 mk; float4 rects[8]; }; // mk.x masks, mk.y the frame's moment
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSHalf(V i) : SV_Target { return T0.SampleLevel(SL, float2(i.t.x, i.t.y * 1088.0 / 1080.0), 0); } // 2x2 average, bottom rows clamp
float Mx(float3 v) { return max(max(v.x, v.y), v.z); }
// Catmull-Rom sample in 9 bilinear fetches (the usual trick: weights folded into offsets), clamped to the texture
float3 Cr(Texture2D T, float2 uv) {
    float2 sz = src; float2 p = uv * sz - 0.5; float2 f = p - floor(p); float2 c = floor(p) + 0.5;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f)), w1 = 1.0 + f * f * (-2.5 + 1.5 * f), w2 = f * (0.5 + f * (2.0 - 1.5 * f)), w3 = f * f * (-0.5 + 0.5 * f);
    float2 w12 = w1 + w2, o12 = c + w2 / w12;
    float2 t0 = (c - 1.0) / sz, t3 = (c + 2.0) / sz, t12 = o12 / sz;
    float3 r = 0;
    r += (T.SampleLevel(SL, float2(t0.x, t0.y), 0).rgb * w0.x + T.SampleLevel(SL, float2(t12.x, t0.y), 0).rgb * w12.x + T.SampleLevel(SL, float2(t3.x, t0.y), 0).rgb * w3.x) * w0.y;
    r += (T.SampleLevel(SL, float2(t0.x, t12.y), 0).rgb * w0.x + T.SampleLevel(SL, float2(t12.x, t12.y), 0).rgb * w12.x + T.SampleLevel(SL, float2(t3.x, t12.y), 0).rgb * w3.x) * w12.y;
    r += (T.SampleLevel(SL, float2(t0.x, t3.y), 0).rgb * w0.x + T.SampleLevel(SL, float2(t12.x, t3.y), 0).rgb * w12.x + T.SampleLevel(SL, float2(t3.x, t3.y), 0).rgb * w3.x) * w3.y;
    return saturate(r);
}
float4 PSMid(V i) : SV_Target {
    float2 px = i.p.xy;                                   // pixel centre, full size
    float2 fuv = float2(px.x / src.x, px.y / 1088.0 * (src.y / 1080.0));
    float4 f = Fl.SampleLevel(SL, fuv, 0) * 2.0;         // half-size pixels -> full-size pixels
    float m = Mk.SampleLevel(SL, fuv, 0).r;
    // Retiming (one model run per real pair): the flow was estimated for moment tb and is scaled to moment tt (linear motion),
    // the blend weight moves toward the nearer real frame. tb == tt leaves both unchanged.
    f.xy *= s0; f.zw *= s1;
    float wa = m * (1.0 - tt) / max(1.0 - tb, 1e-3), wb = (1.0 - m) * tt / max(tb, 1e-3);
    m = wa / max(wa + wb, 1e-6);
    // Detail: bilinear warping plus a soft 50/50 blend kept only 78% of a real frame's fine detail on the user's GTA clips
    // (skin and hair looked like plastic). Catmull-Rom warping and a twice as decisive blend weight keep ~100%.
    m = saturate((m - 0.5) * 2.0 + 0.5);
    // Past the newest real frame (low lag): only B can be moved forward along the motion (s1 < 0); A is left out
    if (tt > 1.0) m = 0.0;
    float3 a = Cr(T0, (px + f.xy) / src);
    float3 b = Cr(T1, (px + f.zw) / src);
    float3 o = a * m + b * (1.0 - m);
    // Masks (MaskEditor): inside, the nearest real frame (8 px feathered edge), so fixed overlays do not smear
    float keepReal = 0;
    for (int r = 0; r < (int)mk.x; r++) {
        float2 d = min(px - rects[r].xy * src, rects[r].zw * src - px);
        keepReal = max(keepReal, saturate(min(d.x, d.y) / 8.0));
    }
    if (keepReal > 0) o = lerp(o, mk.y >= 0.5 ? T1.Load(int3(int2(px), 0)).rgb : T0.Load(int3(int2(px), 0)).rgb, keepReal);
    if (steady > 0.5) {
        // Pixels that did not change between the two real frames (HUD, minimap, subtitles) are kept, not warped along
        // with the scene behind them. 3x3 neighbourhood so moving edges never count as still. Only where the warp would
        // put something clearly different there: in soft, low-contrast moving areas A and B also look alike, and there
        // the warp is right (measured: copying them cost 3.5 dB on a panning photo).
        int2 q = int2(px); float d = 0;
        [unroll] for (int y = -1; y <= 1; y++) [unroll] for (int x = -1; x <= 1; x++)
            d = max(d, Mx(abs(T0.Load(int3(q + int2(x, y), 0)).rgb - T1.Load(int3(q + int2(x, y), 0)).rgb)));
        float3 still = tt > 1.0 ? T1.Load(int3(q, 0)).rgb : (T0.Load(int3(q, 0)).rgb + T1.Load(int3(q, 0)).rgb) * 0.5;
        float keep = (1.0 - saturate((d - tol) / tol)) * saturate((Mx(abs(o - still)) - 3.0 * tol) / tol);
        o = lerp(o, still, keep);
    }
    return float4(o, 1);
}
float3 Lr(int2 q) { uint w, h; T0.GetDimensions(w, h); return T0.Load(int3(clamp(q, int2(0, 0), int2(w - 1, h - 1)), 0)).rgb; }
float4 Scale(V i, int mode) {
    uint w, h; T0.GetDimensions(w, h);
    float2 p = i.t * float2(w, h);
    if (mode == 1) return float4(Lr(int2(floor(p))), 1);
    float2 p0 = p - 0.5; int2 q0 = (int2)floor(p0); float2 f = p0 - floor(p0);
    if (mode == 2) return float4(lerp(lerp(Lr(q0), Lr(q0 + int2(1, 0)), f.x), lerp(Lr(q0 + int2(0, 1)), Lr(q0 + int2(1, 1)), f.x), f.y), 1);
    float4 wx = float4(f.x * (-0.5 + f.x * (1.0 - 0.5 * f.x)), 1.0 + f.x * f.x * (-2.5 + 1.5 * f.x), f.x * (0.5 + f.x * (2.0 - 1.5 * f.x)), f.x * f.x * (-0.5 + 0.5 * f.x));
    float4 wy = float4(f.y * (-0.5 + f.y * (1.0 - 0.5 * f.y)), 1.0 + f.y * f.y * (-2.5 + 1.5 * f.y), f.y * (0.5 + f.y * (2.0 - 1.5 * f.y)), f.y * f.y * (-0.5 + 0.5 * f.y));
    float3 c = 0;
    [unroll] for (int j = 0; j < 4; j++) {
        float3 r = 0;
        [unroll] for (int k = 0; k < 4; k++) r += wx[k] * Lr(q0 + int2(k - 1, j - 1));
        c += wy[j] * r;
    }
    return float4(saturate(c), 1);
}
float4 PSSc(V i) : SV_Target { return Scale(i, 0); }
float4 PSSp(V i) : SV_Target { return Scale(i, 1); }
float4 PSSl(V i) : SV_Target { return Scale(i, 2); }
