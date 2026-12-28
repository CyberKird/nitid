Texture2D T : register(t0); SamplerState S : register(s0);
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSOver(V i) : SV_Target { return T.SampleLevel(S, i.t, 0); }
