// A popup's finalize: copies the stage to the window's back buffer with its
// coverage, so the window is see-through where nothing draws. The compositor
// blends encoded pixels, so what it needs is encoded color times coverage; the
// stage has linear color times coverage, which comes out too bright on anything
// light. (OpenGL doesn't use this: X11 popups have their own present, which
// does the same for XRender.)
import common;

Texture2D t_stage;
SamplerState s_stage;

struct V2P
{
  float4 position : SV_Position;
  float2 texcoord : TEXCOORD0;
}

[shader("vertex")]
V2P vs_main(uint vid : SV_VertexID)
{
  float2 pct = corner_pct(vid);
  V2P out;
  out.position = float4(2.0 * pct.x - 1.0, 1.0 - 2.0 * pct.y, 0.0, 1.0);
  out.texcoord = pct;
  return out;
}

[shader("fragment")]
float4 fs_main(V2P in) : SV_Target
{
  float4 pixel = t_stage.Sample(s_stage, in.texcoord);
  float3 encoded = srgb_from_linear(saturate(pixel.rgb/max(pixel.a, 1e-6)))*pixel.a;
  // The target encodes what is written, so this undoes that first.
  return linear_from_srgb(float4(encoded, pixel.a));
}
