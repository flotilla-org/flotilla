#include "shaders/lens.slang"

struct Settings { float exposure, bloom, vignette, reserved; }
[[vk::binding(2,1)]] ConstantBuffer<Settings> settings;
[[vk::binding(3,1)]] SamplerState clamped;


// The lens: exposure, a wide point-spread pyramid and vignetting.
[[vk::binding(0,1)]] Texture2D<float4> image;
[[vk::binding(1,1)]] Texture2D<float4> halo;
struct ScreenPoint { float4 clip:SV_Position; float2 ndc:TEXCOORD0; }
[shader("vertex")] ScreenPoint cover(uint id:SV_VertexID) {
    ScreenPoint s;
    s.ndc=float2(float((id<<1u)&2u),float(id&2u))*2.-1.;
    s.clip=float4(s.ndc,.5,1.);
    return s;
}
float2 texel(Texture2D<float4> t) { uint w,h; t.GetDimensions(w,h); return 1./float2(float(w),float(h)); }
float3 tame(float3 c) { return c/(1.+max(c.r,max(c.g,c.b))*.02); }

[shader("fragment")]
float4 shrink(ScreenPoint s):SV_Target {
    float2 uv=s.ndc*float2(.5,-.5)+.5,d=texel(image);
    // Thirteen taps in five overlapping boxes keep sparks stable in motion.
    float3 sum=0.;
    [unroll] for(int j=-1;j<=1;j++) [unroll] for(int i=-1;i<=1;i++) {
        float w=(i==0?2.:1.)*(j==0?2.:1.)/32.;
        sum+=w*tame(image.SampleLevel(clamped,uv+2.*d*float2(i,j),0.).rgb);
    }
    [unroll] for(int k=0;k<4;k++)
        sum+=.125*tame(image.SampleLevel(clamped,uv+d*float2(float(k&1)*2.-1.,float(k>>1)*2.-1.),0.).rgb);
    return float4(sum,1.);
}
[shader("fragment")]
float4 widen(ScreenPoint s):SV_Target {
    float2 uv=s.ndc*float2(.5,-.5)+.5,d=texel(image);
    float3 sum=0.;
    [unroll] for(int j=-1;j<=1;j++) [unroll] for(int i=-1;i<=1;i++)
        sum+=(i==0?2.:1.)*(j==0?2.:1.)/16.*image.SampleLevel(clamped,uv+d*float2(i,j),0.).rgb;
    return float4(sum,1.);
}
// The medium attenuates resolved pixels, so an edge between near and far
// comes out hard again whatever MSAA did. Smooth along it on perceived luma.
float perceived(float3 c) { float y=dot(c,float3(.30,.45,.25))*settings.exposure; return sqrt(y/(1.+y)); }
float3 smoothed(float2 uv,float3 mid) {
    float2 d=frame.motion.zw;
    float m=perceived(mid);
    float a=perceived(image.SampleLevel(clamped,uv+d*float2(-.5,-.5),0.).rgb),b=perceived(image.SampleLevel(clamped,uv+d*float2(.5,-.5),0.).rgb);
    float c=perceived(image.SampleLevel(clamped,uv+d*float2(-.5,.5),0.).rgb),e=perceived(image.SampleLevel(clamped,uv+d*float2(.5,.5),0.).rgb);
    float hi=max(m,max(max(a,b),max(c,e))),lo=min(m,min(min(a,b),min(c,e)));
    if(hi-lo<max(.022,.09*hi)) return mid;
    float2 along=float2(c+e-a-b,a+c-b-e);
    along=normalize(along+1e-6);
    float2 span=clamp(along/max(min(abs(along.x),abs(along.y))*4.,.12),-4.,4.);
    float3 near=.5*(image.SampleLevel(clamped,uv+along*d*.5,0.).rgb+image.SampleLevel(clamped,uv-along*d*.5,0.).rgb);
    float3 wide=.5*near+.25*(image.SampleLevel(clamped,uv+span*d,0.).rgb+image.SampleLevel(clamped,uv-span*d,0.).rgb);
    float w=perceived(wide);
    return w<lo||w>hi ? near : wide;
}
[shader("fragment")]
float4 expose(ScreenPoint s):SV_Target {
    float2 uv=s.ndc*float2(.5,-.5)+.5;
    float4 c=image.Load(int3(int2(s.clip.xy),0));
    c.rgb=smoothed(uv,c.rgb);
    float3 b=halo.SampleLevel(clamped,uv,0.).rgb/7.; // seven levels were summed
    float3 x=lerp(c.rgb,b,settings.bloom)*settings.exposure;
    float2 q=s.ndc*float2(1.,frame.motion.z/frame.motion.w*1.05);
    float r2=dot(q,q);
    x*=lerp(1.,1./((1.+.42*r2)*(1.+.42*r2)),settings.vignette);
    // Dye layers leak. Saturated light turns pale before it clips, where the
    // per-channel curve in develop would bend blue into cyan.
    float peak=max(x.r,max(x.g,x.b));
    float grey=dot(x,float3(.25,.45,.30));
    x=lerp(x,float3(grey),.05);
    x=lerp(x,float3(peak),.62*smoothstep(.35,5.,peak));
    return float4(x,c.a);
}
