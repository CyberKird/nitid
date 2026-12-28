Texture2D<float4> A : register(t0); Texture2D<float4> B : register(t1);
RWBuffer<uint> Sum : register(u0);
groupshared uint gs;
[numthreads(16, 16, 1)] void Cut(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    if (gi == 0) gs = 0;
    GroupMemoryBarrierWithGroupSync();
    if (id.x < 960 && id.y < 544 && (id.y * 960 + id.x) % 13 == 0) {
        int3 d = abs((int3)round(A.Load(int3(id.xy, 0)).rgb * 255.0) - (int3)round(B.Load(int3(id.xy, 0)).rgb * 255.0));
        InterlockedAdd(gs, (uint)(d.r + d.g + d.b));
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0) InterlockedAdd(Sum[0], gs);
}
Texture2D<float4> Packed : register(t0); RWTexture2D<float> Mask : register(u0);
[numthreads(16, 16, 1)] void Unmask(uint3 id : SV_DispatchThreadID) {
    if (id.x >= 960 || id.y >= 544) return;
    float4 t = Packed.Load(int3((id.y & 1) * 240 + (id.x >> 2), id.y >> 1, 0));
    uint c = id.x & 3;
    Mask[id.xy] = c == 0 ? t.x : c == 1 ? t.y : c == 2 ? t.z : t.w;
}
