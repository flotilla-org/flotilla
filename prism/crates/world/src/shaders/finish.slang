// Material-space inputs in millimetres. RGB is linear, alpha is roughness.
// An integer hash of a lattice cell. WGSL defines u32 arithmetic exactly,
// so every driver picks the same value, where fract(sin()) or a float
// hash of a large coordinate depends on each driver's rounding.
uint cellHash(int2 cell) {
    uint h=(uint(cell.x)*0x9e3779b9u)^(uint(cell.y)*0x85ebca6bu);
    h=(h^(h>>16))*0x7feb352du;
    h=(h^(h>>15))*0x846ca68bu;
    return h^(h>>16);
}
float hash2(float2 p) {
    float3 q = frac(p.xyx * float3(.1031,.1030,.0973));
    q += dot(q,q.yzx + 33.33);
    return frac((q.x + q.y)*q.z);
}
float noise2(float2 p) {
    float2 i = floor(p), f = frac(p);
    f = f*f*(3.-2.*f);
    return lerp(lerp(hash2(i),hash2(i+float2(1,0)),f.x),
                lerp(hash2(i+float2(0,1)),hash2(i+1.),f.x),f.y);
}
float4 walnut(float3 p) {
    float x = p.x + p.y*.35;
    float z = p.z + p.y*.76;
    float drift = noise2(float2(x*.008,z*.018))*15.
                + noise2(float2(x*.024,z*.05))*2.4;
    float r = length(float2(x*.066, z-119.+drift));
    float phase = r*3.25 + noise2(float2(x*.05,z*.25))*1.3;
    float ring = .5+.5*cos(phase)*(1.-smoothstep(1.2,4.5,fwidth(phase)));
    float broad = noise2(float2(x*.013,r*.275));
    float fibre = noise2(float2(x*.08,r*3.1));
    float t = saturate(.23+.47*broad+.22*ring-.18*pow(ring,9.)+.20*(fibre-.5));
    return float4(lerp(float3(.049,.012,.006),float3(.54,.216,.061),t*t),.49-.22*t);
}
[shader("fragment")]
float4 surface(float3 localMM:TEXCOORD0, float3 base:TEXCOORD1, float2 weights:TEXCOORD2) : SV_Target {
    float4 grain = walnut(localMM);
    float value=max(base.r,max(base.g,base.b));
    float4 wood = value<.006 ? float4(.009,.003,.001,.6) :
        value<.013 ? grain*float4(.25,.28,.31,1.) :
        value<.05 ? grain :
        value<.56 ? float4(.66,.34,.10,.24) : float4(1.,.85,.53,.42);
    float4 dark=float4(value>.56?float3(.04,.72,.94):float3(.002,.005,.018),.42);
    return lerp(float4(base,.5),lerp(wood,dark,weights.y),weights.x);
}
