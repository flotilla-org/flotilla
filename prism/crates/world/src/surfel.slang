#include "world.slang"

struct DiscHit { float4 paintDepth, normalValid; }
[[vk::binding(3,1)]] StructuredBuffer<DiscHit> resolvedDiscs;
[[vk::binding(4,1)]] StructuredBuffer<uint> occupied;
[shader("vertex")]
ScreenPoint discTile(uint id:SV_VertexID, uint tile:SV_InstanceID) {
    ScreenPoint s;
    // Empty tiles collapse to a point, so stale hits cannot reach developDisc.
    s.ndc=0.;
    if(occupied[tile]!=0) {
        uint columns=(uint(round(1./frame.motion.z))+7)/8;
        uint2 corner=uint2(id&1,id>>1);
        uint2 pixel=8*(uint2(tile%columns,tile/columns)+corner);
        s.ndc=(float2(pixel)*frame.motion.zw-.5)*float2(2.,-2.);
    }
    s.clip=float4(s.ndc,0.,1.);
    return s;
}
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
    bool soil=hit.normalValid.w==MatSoil;
    s.point=float4(p,soil ? MatSoil : MatRock);
    s.normal=float4(hit.normalValid.xyz,soil ? .89 : .82);
    s.paint=float4(hit.paintDepth.xyz,0.);
    s.station=p.xz;
    s.transfer=0.;
    DiscOutput o;
    o.color=float4(aerial(mist(solid(s,frame.eye.xyz),frame.eye.xyz-p),p),0.);
    o.depth=depth;
    return o;
}
