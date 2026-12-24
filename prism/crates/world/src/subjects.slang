#include "shaders/motion.slang"
struct Body {
    float4 a,b,c,d; // current world to clip
    float4 x,y,z,w; // reprojection columns
    float4 options;
}
[[vk::binding(0,0)]] StructuredBuffer<Body> bodies;
struct Projected {
    float4 p : SV_Position;
    nointerpolation uint body : TEXCOORD0;
}
[shader("vertex")]
Projected project(float4 point: POSITION, uint id: SV_InstanceID) {
    let m = bodies[id];
    Projected result;
    result.p = m.a * point.x + m.b * point.y + m.c * point.z + m.d;
    result.body = id;
    return result;
}
[shader("fragment")]
float4 subject(Projected v):SV_Target {
    let m = bodies[v.body];
    return prismMotion(v.p.xy, m.options.xy, v.p.w, m.options.z, m.x, m.y, m.z, m.w);
}
