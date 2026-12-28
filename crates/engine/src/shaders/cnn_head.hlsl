Texture2D Src : register(t0); Texture2D Fi[G] : register(t1); Texture2D F0[G] : register(t9); Texture2D Rs : register(t13);
cbuffer W : register(b0) { float4 w[1024]; };
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
static const float3 L = float3(0.2126, 0.7152, 0.0722);
int2 Clamp(int2 q, Texture2D t) { uint x, y; t.GetDimensions(x, y); return clamp(q, int2(0, 0), int2(x - 1, y - 1)); }
