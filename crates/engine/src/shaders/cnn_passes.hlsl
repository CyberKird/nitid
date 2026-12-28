void Act(inout float4 a[G], int n) { [unroll] for (int g = 0; g < G; g++) { float4 k = w[n + G + g]; a[g] += w[n + g]; a[g] = max(a[g], 0) + k * min(a[g], 0); } }
O PS0(V i) {
    int2 p = int2(i.p.xy); float4 a[G]; [unroll] for (int g = 0; g < G; g++) a[g] = 0;
    [unroll] for (int t = 0; t < 25; t++) {
        float y = dot(Src.Load(int3(Clamp(p + int2(t % 5 - 2, t / 5 - 2), Src), 0)).rgb, L);
        [unroll] for (int g = 0; g < G; g++) a[g] += w[t * G + g] * y;
    }
    Act(a, 25 * G); O o; $FILLreturn o;
}
O PSMid(V i) {
    int2 p = int2(i.p.xy); float4 a[G]; [unroll] for (int g = 0; g < G; g++) a[g] = 0;
    [loop] for (int t = 0; t < 9; t++) {
        int2 q = Clamp(p + int2(t % 3 - 1, t / 3 - 1), Fi[0]);
        [unroll] for (int g = 0; g < G; g++) {
            float4 v = Fi[g].Load(int3(q, 0));
            [unroll] for (int c = 0; c < D; c++) a[c / 4][c % 4] += dot(w[(t * G + g) * D + c], v);
        }
    }
    Act(a, 9 * G * D); O o; $FILLreturn o;
}
float4 PSLast(V i) : SV_Target {
    int2 p = int2(i.p.xy); float4 r = w[36 * G];
    [unroll] for (int t = 0; t < 9; t++) {
        int2 q = Clamp(p + int2(t % 3 - 1, t / 3 - 1), Fi[0]);
        [unroll] for (int g = 0; g < G; g++) {
            float4 v = Fi[g].Load(int3(q, 0)) + F0[g].Load(int3(q, 0));
            [unroll] for (int k = 0; k < 4; k++) r[k] += dot(w[(t * G + g) * 4 + k], v);
        }
    }
    return r;
}
float3 Lr(int2 q) { return Src.Load(int3(Clamp(q, Src), 0)).rgb; }
float4 PSOut(V i) : SV_Target {
    uint sw, sh; Src.GetDimensions(sw, sh);
    int2 X = int2(floor(i.t * float2(sw * 2, sh * 2)));
    float2 f = (X & 1) ? 0.25 : 0.75; int2 q0 = (X >> 1) - int2(1 - (X & 1));
    float4 wx = float4(f.x * (-0.5 + f.x * (1.0 - 0.5 * f.x)), 1.0 + f.x * f.x * (-2.5 + 1.5 * f.x), f.x * (0.5 + f.x * (2.0 - 1.5 * f.x)), f.x * f.x * (-0.5 + 0.5 * f.x));
    float4 wy = float4(f.y * (-0.5 + f.y * (1.0 - 0.5 * f.y)), 1.0 + f.y * f.y * (-2.5 + 1.5 * f.y), f.y * (0.5 + f.y * (2.0 - 1.5 * f.y)), f.y * f.y * (-0.5 + 0.5 * f.y));
    float3 c = 0;
    [unroll] for (int j = 0; j < 4; j++) {
        float3 r = 0;
        [unroll] for (int k = 0; k < 4; k++) r += wx[k] * Lr(q0 + int2(k - 1, j - 1));
        c += wy[j] * r;
    }
    float4 d = Rs.Load(int3(X >> 1, 0));
    int s = (X.y & 1) * 2 + (X.x & 1);
    return float4(saturate(c + d[s]), 1);
}
