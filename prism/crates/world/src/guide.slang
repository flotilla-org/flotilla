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
    result.mask=s.point.w<16.5 ? 1u : (s.point.w<17.5 ? 9u : (s.point.w<18.5 ? 13u : 15u));
    result.color=ghostColor(s);
    return result;
}
