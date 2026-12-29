// The tutorial uses the existing world vertex projection and MSAA depth.
// Keep sample coverage out of the normal material shader.
#include "world.slang"

struct Covered {
    float4 color:SV_Target;
    uint mask:SV_Coverage;
}
float4 ghostColor(Surface s) {
    let n=normalize(s.normal.xyz);
    let v=normalize(frame.eye.xyz-s.point.xyz);
    let edge=pow(1.-saturate(abs(dot(n,v))),2.);
    let diffuse=.4+.65*saturate(dot(n,frame.sun.xyz));
    return float4(s.paint.rgb*(diffuse+edge*1.3+s.paint.a),0.);
}

[shader("fragment")]
Covered guide(Surface s) {
    Covered result;
    // Optional continuous sample count in the guide-only roughness
    // channel. Nested masks keep back faces from filling the same holes.
    float samples=s.point.w-15.;
    if(s.normal.w<0.) {
        uint2 cell=uint2(s.clip.xy)&1u;
        float threshold=(float((cell.x^cell.y)*2u+cell.y)+.5)*.25;
        samples=floor(-1.-s.normal.w+threshold);
    }
    result.mask=samples<.5 ? 0u : (samples<1.5 ? 1u : (samples<2.5 ? 9u : (samples<3.5 ? 13u : 15u)));
    result.color=ghostColor(s);
    return result;
}
