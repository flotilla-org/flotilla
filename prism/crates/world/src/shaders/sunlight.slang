// Nine-tap sun visibility in the shared shadow map.
float visibility(float3 p,float3 n) {
    let light=frame.light.apply(float4(p+.019*n,1.));
    let uv=light.xy*float2(.5,-.5)+.5;
    if(any(abs(light.xy)>.996)||light.z<=0.||light.z>=1.) return 1.;
    float sum=0.;
    [ForceUnroll] for(int j=-1;j<=1;j++)
        [ForceUnroll] for(int i=-1;i<=1;i++)
            sum+=depthMap.SampleCmpLevelZero(comparison,uv,light.z-.00023,int2(i,j));
    return sum/9.;
}

// Where a point falls in the sun map, for hosts that filter it themselves or
// know what lies beyond it. visibility() is one out there. A host that knows
// better can use lerp(visibility(p,n),mine,sunPoint(p).edge).
struct SunPoint {
    float2 uv;
    float depth;
    float edge; // zero well inside, rising to one where the map has no answer
}
SunPoint sunPoint(float3 p) {
    let light=frame.light.apply(float4(p,1.)).xyz;
    SunPoint s;
    s.uv=light.xy*float2(.5,-.5)+.5;
    s.depth=light.z;
    s.edge=smoothstep(.86,.985,max(abs(light.x),abs(light.y)));
    if(light.z<=0.||light.z>=1.) s.edge=1.;
    return s;
}

// The same 3x3 box when the comparison sampler filters linearly.
// Along either axis the four texel weights are (1-f,1,1,f). Sample
// each pair at its weighted centre. Keep visibility() for callers
// requiring the original hardware rounding or nearest comparisons.
float filteredVisibility(float3 p) {
    let light=frame.light.apply(float4(p,1.));
    if(any(abs(light.xy)>.996)||light.z<=0.||light.z>=1.) return 1.;
    uint w,h;
    depthMap.GetDimensions(w,h);
    float2 size=float2(w,h);
    float2 texel=(light.xy*float2(.5,-.5)+.5)*size-.5;
    float2 f=frac(texel);
    float2 left=2.-f, right=1.+f;
    float2 centre=floor(texel)+.5;
    float2 lo=(centre-1.+1./left)/size;
    float2 hi=(centre+1.+f/right)/size;
    float z=light.z-.00023;
    float top=left.x*depthMap.SampleCmpLevelZero(comparison,lo,z)
             +right.x*depthMap.SampleCmpLevelZero(comparison,float2(hi.x,lo.y),z);
    float bottom=left.x*depthMap.SampleCmpLevelZero(comparison,float2(lo.x,hi.y),z)
                +right.x*depthMap.SampleCmpLevelZero(comparison,hi,z);
    return (top*left.y+bottom*right.y)/9.;
}
