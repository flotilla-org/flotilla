// A popup's finalize: copies the stage to the window's back buffer with its
// premultiplied coverage, so the window is see-through where nothing draws.
// Otherwise the same as finalize.slang. (OpenGL doesn't use this: X11 popups
// have their own present, which encodes for XRender.)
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
  return t_stage.Sample(s_stage, in.texcoord);
}
