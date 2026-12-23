// Translation-only dielectric and metal. Shared BRDF, haze and sun shadows.
#define PRISM_BASE_MATERIALS
#define PRISM_RIGID true
#include "world.slang"

[shader("vertex")]
Surface projectRigid(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,float4 paint:TEXCOORD2,Placement pose) {
    Surface s;
    point.xyz+=pose.translation.xyz;
    s.point=point;
    s.normal=normal;
    s.paint=paint;
    s.transfer=float4(0.);
    s.station=float2(0.);
    s.clip=frame.camera.apply(float4(point.xyz,1.));
    return s;
}

[shader("fragment")]
float4 shadeRigid(Surface s):SV_Target {
    if(dot(s.normal.xyz,s.normal.xyz)<1e-12) discard;
    let color=shadeMaterial(s,frame.eye.xyz,float4(0.));
    let depth=frame.detail[0].w>.5 ? -s.clip.w : 0.;
    return float4(mist(color,frame.eye.xyz-s.point.xyz),depth);
}
