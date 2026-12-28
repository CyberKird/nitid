Texture2D T0 : register(t0); Texture2D T1 : register(t1);
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float PSErr(V i) : SV_Target {
    int2 q = int2(i.p.xy) * 8; float s = 0;
    [loop] for (int y = 0; y < 8; y++) [unroll] for (int x = 0; x < 8; x++) {
        float3 d = T0.Load(int3(q + int2(x, y), 0)).rgb - T1.Load(int3(q + int2(x, y), 0)).rgb;
        s += dot(d, d);
    }
    return s / 192.0; // mean over 64 pixels x 3 channels
}
