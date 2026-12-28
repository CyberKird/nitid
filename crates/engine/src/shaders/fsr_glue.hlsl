Texture2D Src : register(t0);
SamplerState SL : register(s0);
cbuffer F : register(b0) { uint4 con0; uint4 con1; uint4 con2; uint4 con3; uint4 rcon; int4 org; }; // org.xy = viewport origin, org.zw = last source pixel
AF4 FsrEasuRF(AF2 p) { return Src.GatherRed(SL, p); }
AF4 FsrEasuGF(AF2 p) { return Src.GatherGreen(SL, p); }
AF4 FsrEasuBF(AF2 p) { return Src.GatherBlue(SL, p); }
AF4 FsrRcasLoadF(ASU2 p) { return Src.Load(int3(clamp(p, int2(0, 0), org.zw), 0)); }
void FsrRcasInputF(inout AF1 r, inout AF1 g, inout AF1 b) { }
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSEasu(V i) : SV_Target { AF3 c; FsrEasuF(c, AU2(int2(i.p.xy) - org.xy), con0, con1, con2, con3); return float4(c, 1); }
float4 PSRcas(V i) : SV_Target { AF1 r, g, b; FsrRcasF(r, g, b, AU2(int2(i.p.xy) - org.xy), rcon); return float4(r, g, b, 1); }
