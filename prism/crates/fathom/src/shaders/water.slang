// Group 1, shared by every layer in the crate. Group 0 is Prism's lens
// contract. All positions are metres with the calm surface at y = 0.
#include "../../../world/src/shaders/lens.slang"
#include "../../../world/src/shaders/sunlight.slang"
#include "../../../world/src/shaders/depths.slang"

static const uint LAMPS=24u;
static const float TAU=6.2831853;
struct Lamp { float4 at; float4 glow; } // metres and softening radius, linear radiance
struct Water {
    float4 clock;    // seconds, step, exposure, day (1 = the sun still matters)
    float4 air;      // sun direction above the surface, caustic strength
    float4 sunlight; // irradiance just under the surface, phase anisotropy
    float4 ambient;  // diffuse scale, vignette
    float4 focus;    // focus distance, aperture, lamp count, bloom
    float4 tiles;    // metres per wave tile (long, short), caustic depths scale, wet lens
    float4 shoal;    // centre, seconds since the last school step
    float4 burst;    // plunge origin, plunge time
    float4 vent;     // breath origin, strength
    float4 spiral;   // centre, glow
    float4 deep;     // plankton glow, snow density, medusa glow, seconds of the spiral pulse
    Lamp lamps[LAMPS];
    float4 attenuation, extinction, scattering;
}
[[vk::binding(0,1)]] ConstantBuffer<Water> water;
[[vk::binding(1,1)]] Texture2D<float4> swell;   // coarse height, slopes along x and z, rest of the height
[[vk::binding(2,1)]] Texture2D<float4> ripple;
[[vk::binding(3,1)]] Texture2DArray<float4> caustics; // focal depths 3, 10 and 30 m
[[vk::binding(4,1)]] Texture2D<float4> heavens; // hemi-octahedral air radiance
[[vk::binding(5,1)]] SamplerState tiled;
[[vk::binding(6,1)]] SamplerState clamped;

float3 hash3(uint n) {
    uint3 h=uint3(n,n*0x9e3779b9u,n*0x85ebca6bu)+uint3(1u,7u,31u);
    h=h*1664525u+1013904223u;
    h.x+=h.y*h.z; h.y+=h.z*h.x; h.z+=h.x*h.y;
    h^=h>>16u;
    h.x+=h.y*h.z; h.y+=h.z*h.x; h.z+=h.x*h.y;
    return float3(h>>8u)/16777216.;
}
// Cubic B-spline height from four bilinear taps. At grazing angles beside the
// lens, plain filtering shows its texels as facets on every crest.
float crest(Texture2D<float4> t,float2 uv,float lod) {
    const float4 parts=float4(1.,0.,0.,1.);
    float plain=dot(t.SampleLevel(tiled,uv,lod),parts);
    if(lod>=1.) return plain;
    uint width,height; t.GetDimensions(width,height);
    float size=float(width);
    float2 x=uv*size-.5,f=frac(x); x-=f;
    float2 g=1.-f;
    float2 a=g*g*g/6.,b=(4.-3.*f*f*(2.-f))/6.,d=f*f*f/6.,c=1.-a-b-d;
    float2 l=a+b,r=c+d;
    float2 lo=(x-.5+b/l)/size,hi=(x+1.5+d/r)/size;
    float h=l.y*(l.x*dot(t.SampleLevel(tiled,lo,0.),parts)+r.x*dot(t.SampleLevel(tiled,float2(hi.x,lo.y),0.),parts))
           +r.y*(l.x*dot(t.SampleLevel(tiled,float2(lo.x,hi.y),0.),parts)+r.x*dot(t.SampleLevel(tiled,hi,0.),parts));
    return lerp(h,plain,saturate(lod));
}
float waveHeight(float2 q,float2 lod=float2(0.)) {
    return crest(swell,q/water.tiles.x,lod.x)+crest(ripple,q/water.tiles.y,lod.y);
}
// Hemisphere above the surface. Rays below the horizon mirror upwards.
float2 skyUV(float3 r) {
    float3 q=float3(r.x,max(abs(r.y),.0005),r.z);
    float2 p=q.xz/(abs(q.x)+q.y+abs(q.z));
    return float2(p.x+p.y,p.x-p.y)*.5+.5;
}
float3 skyRay(float2 uv) {
    float2 e=uv*2.-1.;
    float2 p=float2(e.x+e.y,e.x-e.y)*.5;
    return normalize(float3(p.x,1.-abs(p.x)-abs(p.y),p.y));
}
float3 airRadiance(float3 r,float lod) { return heavens.SampleLevel(clamped,skyUV(r),lod).rgb; }
// Diffuse light seen along an unbounded ray that starts at height y.
float3 waterRadiance(float3 ray,float y) {
    return submergedField(ray)*downwelling(y,water.attenuation)*(water.extinction.xyz/(water.extinction.xyz-.9*water.attenuation.xyz*ray.y))*water.ambient.rgb;
}
// Focused sunlight at a point. Follow the mean refracted ray to the surface
// and blend the two nearest focal planes.
float3 causticLight(float3 p,float lod) {
    float d=max(-p.y,0.);
    float2 entry=p.xz+frame.sun.xz/frame.sun.y*d;
    float2 uv=entry/water.tiles.x;
    float slice=d<10. ? saturate((d-3.)/7.) : 1.+saturate((d-10.)/20.);
    float a=floor(slice);
    lod+=2.6*saturate((d-14.)/45.);
    float3 lo=caustics.SampleLevel(tiled,float3(uv,a),lod).rgb;
    float3 hi=caustics.SampleLevel(tiled,float3(uv,min(a+1.,2.)),lod).rgb;
    float3 light=lerp(lo,hi,slice-a);
    float strength=water.air.w*smoothstep(0.,1.2,d);
    return lerp(float3(1.),light,strength);
}
// Skin scatters the fringes together. Only the water keeps full dispersion.
float3 soften3(float3 c) { return lerp(float3(dot(c,float3(1./3.))),c,.22); }
static const float PORT=.11; // metres from the pupil to the dome of the housing
// Direct sun reaching depth y, before focusing and shadows.
float3 sunAt(float y) { return water.sunlight.rgb*exp(min(y-water.attenuation.w,0.)*water.attenuation.xyz/frame.sun.y*.8); }
float3 cameraForward() { return normalize(float3(frame.camera.x.w,frame.camera.y.w,frame.camera.z.w)); }
float3 lampLight(float3 p,float3 n,float wrap) {
    float3 sum=0.;
    for(uint i=0;i<uint(water.focus.z);i++) {
        Lamp l=water.lamps[i];
        float3 d=l.at.xyz-p;
        float r2=dot(d,d)+l.at.w*l.at.w;
        float r=sqrt(r2);
        sum+=l.glow.rgb*(saturate((dot(n,d)/r+wrap)/(1.+wrap))/r2)*exp(-r*water.extinction.xyz);
    }
    return sum;
}
struct ScreenPoint { float4 clip:SV_Position; float2 ndc:TEXCOORD0; }
ScreenPoint fullscreen(uint id,float z) {
    ScreenPoint s;
    s.ndc=float2(float((id<<1u)&2u),float(id&2u))*2.-1.;
    s.clip=float4(s.ndc,z,1.);
    return s;
}
// Inverse W rises with device Z only for reversed perspective.
float clearDepth() { return step(0.,-frame.inverseCamera.z.w); }
float3 viewRay(float2 ndc) {
    float4 p=frame.inverseCamera.apply(float4(ndc,.5,1.));
    return normalize(p.xyz-frame.eye.xyz*p.w);
}
