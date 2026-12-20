#include "world.slang"

struct DiscHit { float4 paintDepth, normalValid; }
[[vk::binding(3,1)]] StructuredBuffer<DiscHit> resolvedDiscs;
struct DiscOutput { float4 color:SV_Target; float depth:SV_Depth; }
[shader("fragment")]
DiscOutput developDisc(ScreenPoint pixel) {
    uint width=uint(round(1./frame.motion.z));
    DiscHit hit=resolvedDiscs[uint(pixel.clip.y)*width+uint(pixel.clip.x)];
    if(hit.normalValid.w==0.) discard;
    float depth=hit.paintDepth.w;
    float4 q=frame.inverseCamera.apply(float4(pixel.ndc,depth,1.));
    float3 p=q.xyz/q.w;
    Surface s;
    s.clip=float4(pixel.clip.xy,depth,q.w);
    s.point=float4(p,25.);
    s.normal=float4(hit.normalValid.xyz,.82);
    s.paint=float4(hit.paintDepth.xyz,0.);
    s.station=p.xz;
    s.transfer=0.;
    DiscOutput o;
    o.color=float4(aerial(mist(solid(s,frame.eye.xyz),frame.eye.xyz-p),p),0.);
    o.depth=depth;
    return o;
}
