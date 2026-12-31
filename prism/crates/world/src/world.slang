#ifndef PRISM_RIGID
#define PRISM_RIGID false
#endif
#include "shaders/material.slang"
#include "shaders/special.slang"
static const float MineralMidpoint = (MatSoil + MatRock)*.5;
#include "shaders/finish.slang"
#include "shaders/optics.slang"
#include "shaders/depths.slang"
#include "shaders/frame.slang"
struct RoadVehicle { float4 center, axle; }
[[vk::binding(7,0)]] StructuredBuffer<RoadVehicle> vehicles;
[[vk::binding(6,0)]] StructuredBuffer<StripLight> strips;
[[vk::binding(3,0)]] Texture2D<float4> facingMap;
[[vk::binding(4,0)]] SamplerState facingFilter;
[[vk::binding(0,1)]] SamplerState linearClamp;
[[vk::binding(1,1)]] Texture2D<float4> image; // mirror or resolved scene
[[vk::binding(2,1)]] Texture2D<float4> bottom;
bool water(float kind) { return abs(kind-MatWater)<.5; }
float waterline() { return frame.waterPlane.x; }
struct Surface {
    float4 clip:SV_Position;
    float4 point:TEXCOORD0;
    float4 normal:TEXCOORD1;
    float4 paint:TEXCOORD2;
    float2 station:TEXCOORD3;
    float4 transfer:TEXCOORD4; // diffuse return RGB, blocked sky
}
struct Placement {
    float4 translation:TEXCOORD3; // w = translate only (0), local pose (1), circuit pose (2)
    float3 right:TEXCOORD4;
    float3 up:TEXCOORD5;
    float3 forward:TEXCOORD6;
}
float3 rotatePart(Placement pose,float3 p) {
    return pose.right*p.x+pose.up*p.y+pose.forward*p.z;
}
#include "deformation.slang"
void posePart(inout float4 p, inout float4 n, Placement pose) {
    if(pose.translation.w!=0.) {
        let x=p.x;
        p.xyz=rotatePart(pose,p.xyz);
        n.xyz=rotatePart(pose,n.xyz);
        deformPart(p,n,pose.right,x);
        if(pose.translation.w>1.) p.w+=WorldOffset;
    }
    p.xyz+=pose.translation.xyz;
}
// Map the course after instancing, including the reflected and shadow passes.
// Continue the distant sea skirt along world axes beyond the simulated strip.
void place(inout float4 point, inout float4 normal) {
    // A world-space placement bypasses every course deformation, including
    // the identity course. Always recover the material before shading.
    if(point.w>=WorldOffset) { point.w-=WorldOffset; return; }
    if(frame.course.z<0.) {
        if(point.w>=MatPanel-.5) return; // equipment stays in the booth
        float station = clamp(point.z+16.,0.,63.);
        uint i = min(uint(station),62u);
        float4 a=frame.route[i], b=frame.route[i+1];
        float4 samplePoint=lerp(a,b,station-float(i));
        float2 t=normalize(samplePoint.zw);
        float2 right=float2(t.y,-t.x);
        float curvature=dot(right,b.zw-a.zw);
        float scale=1.-point.x*curvature;
        point.xz=samplePoint.xy+right*point.x;
        normal.xz=right*normal.x+t*(normal.z/scale);
        return;
    }
    float k = frame.course.x, start = frame.course.y;
    if(k == 0. || point.z <= start) return;
    float d = min(point.z, frame.course.z) - start;
    float x = clamp(point.x, -frame.course.w, frame.course.w);
    float s = sin(k*d), c = cos(k*d);
    float sag = s*s / (k*(1.+c));
    point.xz += float2(sag+x*(c-1.), s/k-x*s-d);
    float nz = normal.z / (1.-k*x);
    normal.xz = float2(c*normal.x+s*nz, c*nz-s*normal.x);
}
// Sample the same travelling gust after placement in every view, including
// reflected silhouettes and sun casters. No accumulated state on seek.
void placeSurface(inout float4 point, inout float4 normal, float flex) {
    place(point,normal);
    if(point.w==MatFoliage && flex>0.) {
        // A slow front loads the crown. Shorter crosswinds turn the
        // tips at a different rate, with a lag proportional to compliance.
        float t=frame.motion.x-min(2.6*flex,.18);
        float3 p=point.xyz;
        float front=sin(dot(p,float3(.96,.19,.59))-1.37*t);
        float crosswind=sin(dot(p,float3(-1.43,.91,1.82))-2.81*t);
        float gust=sin(dot(p,float3(1.23,-.37,-1.94))-3.79*t);
        float flutter=sin(dot(p,float3(-3.31,4.51,2.27))-6.73*t);
        float load=.49*front+.36*gust+.15*crosswind;
        // Orthonormal horizontal axes. Keep radial travel inside flex
        // even if the two components peak together.
        float2 bend=float2(.86,.51)*(.85*load)
                   +float2(-.51,.86)*(.33*crosswind+.18*flutter);
        point.xz+=flex*bend;
        point.y+=flex*(.27*flutter-.22*dot(bend,bend));
        // Twist the lighting normal with the shoot. Root vertices, hard
        // surfaces and the packed roughness are left untouched.
        float2 turn=bend*min(flex*2.6,.13);
        normal.xyz=normalize(normal.xyz+float3(turn.x*normal.y,
                             -dot(turn,normal.xz),turn.y*normal.y));
    }
}
[shader("vertex")]
float4 sunlight(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,float4 paint:TEXCOORD2,Placement pose):SV_Position {
    posePart(point,normal,pose);
    placeSurface(point,normal,paint.w);
    if(water(point.w)) return float4(0,0,-1,1);
    return frame.light.apply(float4(point.xyz,1.));
}
[shader("vertex")]
Surface projectWorld(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,float4 paint:TEXCOORD2,Placement pose) {
    Surface s;
    posePart(point,normal,pose);
    s.station=point.xz;
#if PRISM_EQUIPMENT
    // Translation-only instances use two spare basis words for the legacy
    // receiver slot and the local material base. Rebase both signed plate
    // handles and indexed pigments before interpolation, including mirrors.
    if(pose.translation.w==0.) {
        if(point.w==MatPlate) {
            s.station.x=pose.right.x;
            if(paint.w<-.5) paint.w-=pose.right.y;
        } else if(point.w==MatPanel && all(paint.rgb<-.5)) {
            paint.w+=pose.right.y;
        }
    }
#endif
    s.transfer=float4(0.);
    if(normal.w<=-128.) {
        uint code=uint(-normal.w-128.);
        normal.w=float(code&255u)*.01;
        float3 light=float3((code>>14)&7u,(code>>11)&7u,(code>>8)&7u)/7.;
        s.transfer=float4(light*light,float(code>>17)/127.);
    }
    // The enamel material carries panel coordinates through CPU baking
    // and instancing. Other materials retain their road coordinates.
    if(point.w==MatEnamel || point.w==MatEnamel+WorldOffset) {
        s.station=paint.xy;
        uint rgb=uint(paint.z);
        paint.rgb=float3(rgb&255u,(rgb>>8)&255u,rgb>>16)/255.;
        // The existing enamel atlas has three vehicle pigments. Keep ICE,
        // running lights and luminous trim independent of the body finish.
        if(paint.w<.5 && (rgb==0xfac204u || rgb==0x0359ffu || rgb==0x5207ffu)) {
            let panel=frame.livery[rgb==0x5207ffu ? 1 : 0];
            if(panel.w>0.) paint=float4(panel.rgb,rgb==0x5207ffu ? -2. : -1.);
        }
    }
    placeSurface(point,normal,paint.w);
    s.clip=frame.camera.apply(float4(point.xyz,1.));
    s.point=point;
    s.normal=normal;
    s.paint=paint;
    return s;
}
[shader("vertex")]
Surface projectSolid(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,float4 paint:TEXCOORD2,Placement pose) {
    Surface s=projectWorld(point,normal,paint,pose);
    point=s.point;
    if(water(point.w)) s.clip=float4(0,0,-1,1);
    return s;
}
[shader("vertex")]
Surface projectMirror(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,float4 paint:TEXCOORD2,Placement pose) {
    Surface s=projectWorld(point,normal,paint,pose);
    point=s.point;
    s.clip=frame.camera.apply(float4(point.x,2.*waterline()-point.y,point.z,1.));
    if(water(point.w)) s.clip=float4(0,0,-1,1);
    return s;
}
struct ScreenPoint { float4 clip:SV_Position; float2 ndc:TEXCOORD0; }
[shader("vertex")]
ScreenPoint screen(uint id:SV_VertexID) {
    ScreenPoint s;
    s.ndc=float2(float((id<<1u)&2u),float(id&2u))*2.-1.;
    s.clip=float4(s.ndc,1.,1.);
    return s;
}

[shader("vertex")]
ScreenPoint screenFar(uint id:SV_VertexID) {
    ScreenPoint s=screen(id);
    s.clip.z=0.;
    return s;
}

// Adjacent cells need decorrelated heights at close range. The linear
// vein pattern used for the cliffs prints diagonal bands across the lanes.
float aggregateNoise(float2 q) {
    int2 cell=int2(floor(q));
    uint4 x=uint4(cell.x)+uint4(0,1,0,1);
    uint4 z=uint4(cell.y)+uint4(0,0,1,1);
    uint4 h=(x*0x9e3779b9u)^(z*0x85ebca6bu);
    h=(h^(h>>16))*0x7feb352du;
    h=(h^(h>>15))*0x846ca68bu;
    float4 value=float4(h>>8)/16777216.;
    let u=smoothstep(float2(0.),float2(1.),frac(q));
    return lerp(lerp(value.x,value.y,u.x),lerp(value.z,value.w,u.x),u.y)-.5;
}
// Stationary wind-stretched cloud deck at optical infinity. A single
// angular field for the lens, lacquer, glass and water. Bound the horizon
// stretch and filter the high octaves before the reflection lobe widens.
float3 seaSky(float3 ray,float rough,float3 clear,float pixelHeight=frame.motion.w) {
    if(ray.y<=.01) return clear;
    float2 p=ray.xz*float2(2.7,6.)/(ray.y+.14);
    float footprint=max(rough*.022,pixelHeight)/(ray.y+.14);
    float2 warp=float2(aggregateNoise(p*.36),aggregateNoise(p*.41+39.));
    p+=1.3*warp;
    // A rough cone spans most of a billow. Only the broad field
    // survives, and the sun-facing silver edge integrates away.
    if(rough>=.48) {
        float broad=aggregateNoise(p);
        float glow=pow(saturate(dot(ray,frame.sun.xyz)),5.);
        float3 overcast=float3(.19,.102,.154)+float3(.76,.31,.14)*glow;
        float weight=.46*smoothstep(.035,.32,ray.y)*smoothstep(-.36,.47,broad);
        return lerp(clear,overcast,weight);
    }
    float2 lit=frame.sun.xz*.16;
    float broad=aggregateNoise(p);
    float billow=aggregateNoise(p*2.23+31.);
    float density=broad+.57*billow;
    float edge=aggregateNoise(p+lit)+.57*aggregateNoise((p+lit)*2.23+31.)-density;
    float2 q=p*4.45;
    float weight=.31;
    [unroll] for(int i=0;i<3;i++) {
        density+=weight*aggregateNoise(q)*(1.-smoothstep(.005,.03,footprint));
        q=float2(q.x*.8-q.y*.6,q.y*.8+q.x*.6)*2.12;
        footprint*=2.;
        weight*=.52;
    }
    float veil=smoothstep(.005,.19,ray.y);
    float cover=smoothstep(.005-rough*.4,.36+rough*.4,density);
    float glow=pow(saturate(dot(ray,frame.sun.xyz)),5.);
    float rim=saturate(.42-1.7*edge-.52*density);
    float3 shade=lerp(float3(.065,.049,.134),float3(.53,.22,.18),rim);
    shade+=float3(1.8,.68,.26)*glow*rim;
    return lerp(clear,shade,veil*cover*.83);
}

float3 environmentClear(float3 ray,float roughness) {
    let height=abs(ray.y);
    let twilight=float3(.25,.085,.39)*exp(-height*5.)+float3(.017,.045,.14);
    let horizon=lerp(twilight,float3(1.55,.39,.24),exp(-height*17.));
    let d=length(ray-frame.sun.xyz);
    return horizon+float3(1.,.35,.095)*(.063/(d*d+.036)+5.*(1.-smoothstep(.043,.046+roughness*.38,d))/(1.+roughness*roughness*95.));
}
float3 environment(float3 ray,float roughness,float pixelHeight=frame.motion.w) {
    let clear=environmentClear(ray,roughness);
    if(PRISM_RIGID) return frame.lighting.sky==SUBMERGED_SKY ? submergedField(ray) : clear;
    if(frame.lighting.sky==ALPINE_SKY) {
        let haze=exp(-4.6*abs(ray.y));
        let glow=pow(saturate(dot(ray,frame.sun.xyz)),9.);
        let daylight=lerp(float3(.045,.17,.44),float3(.69,.86,1.04),haze);
        return daylight+float3(1.35,1.02,.62)*glow+float3(.14,.1,.06)*clear;
    }
    if(frame.lighting.sky==SEA_SKY) return seaSky(ray,roughness,clear,pixelHeight);
    if(frame.lighting.sky==SUBMERGED_SKY) return submergedField(ray);
    return clear;
}
// Far field at optical infinity. Sample the same angular profile from
// every lens and from reflected rays. Integer frequencies wrap at +/- pi.
float3 skyline(float3 ray, float blur,float pixelHeight=frame.motion.w) {
    float3 color=environment(ray,blur,pixelHeight);
    if(frame.lighting.sky!=CANYON_SKY || frame.motion.y<=0. || ray.y>.32 || ray.y<-.09) return color;
    let az=atan2(ray.x,ray.z);
    let haze=exp(-4.*length(ray-frame.sun.xyz));
    let aa=pixelHeight+.18*blur;
    [ForceUnroll] for(int i=0;i<2;i++) {
        let a=az+float(i)*1.736;
        let spine=.056*abs(sin(5.*a+.65*sin(8.*a)))+.028*abs(sin(17.*a));
        let ravine=abs(sin(69.*a+.9*sin(31.*a)));
        let chip=abs(sin(180.*a+1.4*sin(113.*a)));
        let crest=.220-.069*float(i)-spine-.018*ravine-.009*chip;
        let depth=max(0.,crest-ray.y);
        let fold=a+depth*(.38*sin(9.*a)-.32)+.004*sin(71.*a+31.*ray.y);
        let face=smoothstep(-.46,.56,sin(41.*fold+.65*sin(83.*fold))
            +.49*sin(138.*fold-62.*depth)+.21*sin(351.*fold+93.*depth));
        let rock=lerp(float3(.048,.031,.126),float3(.20,.095,.21),face);
        let air=saturate(.58-.22*float(i)+.32*haze+1.95*depth);
        let mask=1.-smoothstep(crest-aa,crest+aa,ray.y);
        color=lerp(color,rock,(1.-air)*mask*smoothstep(-.08,.015,ray.y));
    }
    return color;
}
float3 atmosphere(float3 ray) { return environment(ray,0.); }
float4 display(float3 color) {
    float3 x=max(color,0.);
    float3 mapped=saturate((x*(2.51*x+.03))/(x*(2.43*x+.59)+.14));
    if(frame.eye.w<.5) mapped=pow(mapped,1./2.2);
    return float4(mapped,1.);
}
// One LSB of triangular noise in the encoded output. Deep gradients band
// at 8 bits long before the HDR image does.
float3 dither(float3 c,float2 pixel) {
    if(frame.detail[1].z<=0.) return c;
    uint3 h=uint3(uint(pixel.x),uint(pixel.y),asuint(frame.motion.x));
    h=h*1664525u+1013904223u;
    h.x+=h.y*h.z; h.y+=h.z*h.x; h.z+=h.x*h.y;
    h^=h>>16u;
    h.x+=h.y*h.z; h.y+=h.z*h.x; h.z+=h.x*h.y;
    float3 a=float3(h&0xffffu)/65535.,b=float3(h>>16u)/65535.;
    float3 slope=float3(1.);
    if(frame.eye.w>.5) slope=max(2.2749*pow(max(c,0.),.58333),float3(1./12.92));
    return max(c+(a-b)*slope/255.,0.);
}
// Integrate only the ray segment inside a cylinder aligned with the sun.
// The shadow map includes the real shutter gaps and all posed controls.
float3 beam(float3 ray,float end) {
    if(frame.shaft.w<=0.) return float3(0.);
    let l=frame.sun.xyz;
    let origin=frame.eye.xyz-frame.shaft.xyz;
    let u=origin-l*dot(origin,l);
    let v=ray-l*dot(ray,l);
    let a=max(dot(v,v),.00001);
    let t=-dot(u,v)/a;
    let h=u+t*v;
    let r=frame.shaft.w;
    let span=sqrt(max(0.,r*r-dot(h,h))/a);
    let start=max(0.,t-span);
    let step=(min(end,t+span)-start)/12.;
    if(step<=0.) return float3(0.);
    float sum=0.;
    for(int j=0;j<12;j++) {
        let d=start+(float(j)+.5)*step;
        let q=origin+d*ray;
        let axis=dot(q,l);
        let radial=q-l*axis;
        let clip=frame.light.apply(float4(q+frame.shaft.xyz,1.));
        let vis=depthMap.SampleCmpLevelZero(comparison,clip.xy*float2(.5,-.5)+.5,clip.z-.0001);
        sum+=vis*saturate(1.-dot(radial,radial)/(r*r))*smoothstep(-1.,1.,axis)*(1.-smoothstep(7.,10.,axis));
    }
    return float3(1.,.64,.27)*sum*step*.19;
}
float3 aerial(float3 c,float3 p) {
    if(frame.shaft.w<=0.) return c;
    let delta=p-frame.eye.xyz;
    return c+beam(normalize(delta),length(delta));
}
[shader("fragment")]
float4 sky(float2 ndc:TEXCOORD0):SV_Target {
    let p=frame.inverseCamera.apply(float4(ndc,.5,1.));
    let ray=normalize(p.xyz-frame.eye.xyz*p.w);
    return float4(skyline(ray,0.)+beam(ray,60.),0.);
}

#include "shaders/sunlight.slang"

float3 mist(float3 color,float3 delta) {
    // A layer integrates the water along the view ray. Attenuate only the
    // light arriving at this depth.
    if(frame.lighting.sky==SUBMERGED_SKY) return color*downwelling(frame.eye.y-delta.y,frame.downwelling);
    if(!PRISM_RIGID && frame.lighting.sky==ALPINE_SKY) {
        let range=length(delta);
        let air=atmosphere(-normalize(delta));
        let transmittance=exp(-range*float3(.012,.009,.006)*(1.-exp(-.045*range)));
        return lerp(air,color,transmittance);
    }
    return lerp(atmosphere(-normalize(delta)),color,exp(-.00031*dot(delta,delta)));
}

#if PRISM_EQUIPMENT
#include "shaders/equipment.slang"
#endif

// Matter runs along course Z. Project the longitudinal axis onto the
// local tangent plane for the anisotropic lobe, including reflected views.
float3 matter(Surface s,float3 n,float3 v,float3 l,float shadow,float pixelHeight) {
    let strand=s.point.w>MatRibbed+.5 ? saturate(s.point.w-MatFibreBase) : 0.;
    let ribs=s.point.w>MatRibbed+.5 ? 0. : saturate(s.point.w-MatFoam);
    let polish=saturate(s.paint.w);
    let foam=saturate(1.-ribs-polish-strand);
    let rough=s.normal.w;
    let b=normalize(cross(n,abs(n.z)<.999 ? float3(0,0,1) : float3(0,1,0)));
    let t=cross(b,n);
    let h=normalize(v+l);
    let nl=saturate(dot(n,l));
    let nv=max(.001,dot(n,v));
    let nh=saturate(dot(n,h));
    let shell=rough*rough*lerp(float2(1.),float2(.52,1.85),ribs);
    let slope=lerp(shell,float2(.055,.23)+rough*float2(.10,.31),strand);
    let alpha=sqrt(slope*slope+normalVariance(n,.08,.025));
    let ht=float2(dot(h,t),dot(h,b))/alpha;
    let den=max(.001,dot(ht,ht)+nh*nh);
    let d=1./(3.141593*alpha.x*alpha.y*den*den);
    let gv=nl*length(float3(alpha*float2(dot(v,t),dot(v,b)),nv));
    let gl=nv*length(float3(alpha*float2(dot(l,t),dot(l,b)),nl));
    let fresnel=.045+.955*pow(1.-saturate(dot(h,v)),5.);
    let spec=d*fresnel*.5/max(.0001,gl+gv);
    let base=s.paint.rgb;
    let wrap=max(0.,dot(n,l)+.55)/(1.55*1.55);
    let direct=shadow*float3(1.65,1.32,1.15)*((1.-fresnel)*base*lerp(nl,wrap,.74*foam)+nl*min(5.,3.14*spec));
    let grazing=1.-nv;
    let sheen=max(strand,ribs)*grazing*grazing*(1.-abs(dot(h,t)));
    let scatter=sqrt(base)*(.06+.34*strand+.48*sheen+.16*foam*(1.-nl))*(.45+.55*shadow);
    let env=environment(reflect(-v,n),rough,pixelHeight)*(.04+.96*pow(grazing,5.))*(.22+.78*polish);
    return direct+env+scatter+base*(.16+.24*saturate(n.y));
}

// Local emitters share the stock material response. Vehicle strips (0)
// only light coated surfaces, while general strips (1) and points (2)
// also reach ordinary materials and equipment.
float3 localLighting(float3 p,float3 n,float3 r,float3 albedo,float fresnel,float blur,bool generalOnly) {
    float3 sum=0.;
    for(uint i=0;i<frame.lighting.strips;i++) {
        let lamp=strips[i];
        if(generalOnly && lamp.radiance.w==0.) continue;
        let d=lamp.center.xyz-p;
        let distanceSquared=dot(d,d);
        let dist2=max(distanceSquared,.01);
        let fade=1.-smoothstep(64.,144.,dist2);
        if(fade<=0.) continue;
        if(lamp.radiance.w==2.) {
            // Use the same diffuse and reflected response as the strip.
            // Broaden the highlight by the apparent radius near the source.
            let direction=d*rsqrt(max(distanceSquared,1e-10));
            let nl=saturate(dot(n,direction));
            let radius2=lamp.across.w*lamp.across.w;
            let range2=max(max(distanceSquared,radius2),1e-8);
            let width=blur*blur+radius2/range2;
            let offset=1.-saturate(dot(r,direction));
            let lobe=width/((width+offset)*(width+offset));
            sum+=lamp.radiance.rgb*(fade*nl*.31831/range2)*(albedo+.5*fresnel*lobe);
            continue;
        }
        if(d.y<=0.) continue;
        let extent=float2(lamp.center.w,lamp.across.w);
        let projected=saturate(dot(n,d)*d.y/dist2);
        let solidAngle=4.*extent.x*extent.y/dist2;
        float3 light=albedo*(projected*solidAngle*.31831);
        if(r.y>.1) {
            let t=d.y/r.y;
            let offset=r*t-d;
            let local=float2(dot(offset,lamp.across.xyz),dot(offset,cross(lamp.across.xyz,float3(0.,1.,0.))));
            let radius=max(.035,t*blur);
            let hi=smoothstep(-radius,radius,local+extent);
            let lo=smoothstep(-radius,radius,local-extent);
            let footprint=hi-lo;
            light+=fresnel*footprint.x*footprint.y;
        }
        sum+=light*lamp.radiance.rgb*fade;
    }
    return sum;
}

// Four adjacent samples of a continuous mineral field.
float grain(float2 q) {
    float2 cell=floor(q);
    float2 u=frac(q);
    u=u*u*(3.-2.*u);
    float4 h=frac(dot(cell,float2(.06711,.00584))+float4(0.,.06711,.00584,.07295));
    h=frac(h*(h+19.19)*52.982);
    return lerp(lerp(h.x,h.y,u.x),lerp(h.z,h.w,u.x),u.y)-.5;
}
// The tyre patches and undertray block skylight even when the sun is
// behind the camera. Direct shadows and emissive inlays remain independent.
float roadSky(float2 position) {
    float sky=1.;
    for(uint i=0;i<frame.lighting.vehicles;i++) {
        let d=position-vehicles[i].center.xz;
        let axle=vehicles[i].axle;
        let q=abs(float2(dot(d,axle.xy),dot(d,float2(-axle.y,axle.x))));
        let edge=max(q-axle.zw-float2(0.,.32),float2(0.));
        let patch=(q-axle.zw)*float2(5.5,4.4);
        sky*=1.-.77*exp2(-7.*dot(edge,edge));
        sky*=1.-.92*exp2(-dot(patch,patch));
    }
    return sky;
}
// A projected travelling light in world space. No view or device coordinates.
float3 ringLight(float3 p,float3 n) {
    float energy=0.;
    for(int i=0;i<4;i++) {
        let ring=frame.rings[i];
        if(ring.w<=0.) break;
        let offset=length(p.xz-ring.xy)-ring.z;
        let core=exp2(-900.*offset*offset);
        let halo=exp2(-42.*offset*offset);
        energy+=ring.w*(1.7*core+.24*halo);
    }
    return float3(.15,.86,1.)*energy*(.32+.68*abs(n.y));
}

#include "shaders/mineral.slang"

float3 shadeMaterial(Surface s,float3 eye,float4 bounce,float pixelHeight=frame.motion.w) {
    let p=s.point.xyz;
    let v=normalize(eye-p);
    let l=frame.sun.xyz;
    float3 n=normalize(s.normal.xyz);
    if(dot(n,v)<0.) n=-n;
    let tag=s.point.w;
    float rough=clamp(s.normal.w,.12,1.);
    float3 paint=s.paint.rgb;
    float access=1.-s.transfer.a;
#ifndef PRISM_BASE_MATERIALS
    if(abs(tag-MineralMidpoint)<.75) {
        let footprint=pixelHeight/max(.00001,s.clip.w*max(.15,dot(n,v)));
        mineralSurface(p,footprint,tag>MineralMidpoint,paint,n,rough);
    }
    if(abs(tag+RoadMidpointOffset)<.75 && abs(s.station.x)<4.5) {
        if(frame.lighting.vehicles!=0u) access=roadSky(frame.course.z<0. ? p.xz : s.station);
        // Wheel polish runs with the road. Integrate out aggregate that
        // traverses more than one cell during the shutter interval.
        let asphalt=float2(s.station.x,s.station.y+frame.motion.x*frame.motion.y);
        let travel=abs(frame.motion.y)/120.;
        float grit=0.;
        if(travel<.022) grit=aggregateNoise(asphalt*46.)*(1.-smoothstep(.006,.022,travel));
        let streak=aggregateNoise(asphalt*float2(23.,1.7));
        let wear=1.-smoothstep(.01,.25,abs(abs(abs(asphalt.x)-1.84)-.77));
        let aggregate=grit+.62*streak+.28*aggregateNoise(asphalt*float2(5.,2.));
        let stone=smoothstep(.28,.70,rough)*(1.-smoothstep(4.,4.5,abs(asphalt.x)));
        paint*=1.+stone*(.48*aggregate-.14*wear);
        rough=clamp(rough+stone*(.25*aggregate-.21*wear),.12,1.);
    }
    if(abs(tag+SpectralRoadOffset)<.5 && abs(s.station.x)>4.5) {
        // Inclined mineral beds cut through the moving spectrum. Keep
        // the seams in course coordinates through turns and reflections.
        float z=s.station.y+frame.motion.x*frame.motion.y;
        float across=abs(s.station.x);
        float layer=p.y-.32*across+.14*sin(z*1.3+across)+.045*sin(4.1*z-2.*across);
        float2 uv=float2(z+.4*across,p.y-.78*across);
        float grainy=grain(uv*4.3);
        float phase=layer*16.+grainy*2.;
        float detail=1.-smoothstep(9.,32.,length(eye-p));
        float shelf=sin(phase+.34*sin(phase*2.));
        float seam=pow(saturate(.5+.5*shelf),6.);
        float chip=grain(uv*21.)*detail;
        float vein=sin(phase*3.7+sin(5.*z))*detail;
        float exposed=smoothstep(4.5,6.1875,across)*(1.-saturate(s.paint.w*2.));
        // The shoulder retains the road finish through the last light strip.
        // In the rock, interpolated shelter attenuates skylight and confines
        // pale, weathered deposits to exposed shelves.
        let cliff=smoothstep(5.8125,6.1875,across);
        let shelter=cliff*s.normal.w;
        access=1.-.89*shelter;
        let mineral=aggregateNoise(uv*float2(.72,1.54));
        let deposit=smoothstep(.42,.82,n.y+.38*mineral+.24*grainy-.58*shelter)
            *smoothstep(3.2,7.4,p.y+1.6*mineral);
        float3 stone=lerp(float3(.024,.018,.055),float3(.43,.24,.23),
            saturate(.24+.16*sin(layer*5.+mineral*3.)+.09*shelf+.05*vein+.21*n.y+.33*grainy+.36*chip+.38*mineral));
        stone=lerp(stone,float3(.68,.76,.89)*(.9+.23*chip+.17*grainy),deposit);
        paint=lerp(paint,stone*(1.-.44*seam),exposed);
        rough=lerp(lerp(rough,.72,cliff),.62+.2*seam+.28*chip,exposed);
        float3 up=float3(0.,1.,0.);
        n=normalize(n+(up-n*n.y)*exposed*(.13*cos(phase)+.07*vein+.45*chip+.28*grainy));
    }
#endif // base materials
    let shadow=visibility(p,n);
#ifndef PRISM_BASE_MATERIALS
    if(tag>MatFoam-.5 && tag<MatStrand+.5) return matter(s,n,v,l,shadow,pixelHeight);
#if PRISM_EQUIPMENT
    if(tag>MatPanel-.5 && tag<MatPlate+.5) {
        float4 response;
        float3 base=equipment(s,reflect(-v,n),shadow,response,pixelHeight);
        if(frame.lighting.fill!=0u) base+=localLighting(p,n,reflect(-v,n),response.rgb,.04,response.w,true);
        if(frame.rings[0].w>0.) return base+ringLight(p,n);
        return base;
    }
#endif
    // Flocked wheel housing. Baked aperture attenuates skylight only.
    if(abs(tag-MatWheelHousing)<.5)
        return paint*(s.paint.w*frame.skyLight.rgb+shadow*saturate(dot(n,l))*frame.directLight.rgb);
#endif // base materials
    let enamel=abs(tag-MatEnamel)<.5;
    let window=abs(tag-MatWindow)<.5;
    let custom=enamel && s.paint.w<-.5;
    let lane=s.paint.w<-1.5 ? 1 : 0;
    let layers=custom ? frame.surface[lane] : float4(.32,.62,1.,0.);
    let pigment=custom ? frame.detail[lane].xy : float2(0.,1.);
    let metal=abs(tag-MatMetal)<.5 ? .82 : (enamel ? layers.y : .0);
    let drop=abs(s.point.w-MatDroplet)<.5;
    // Cosine-weighted sky visibility for a two-colour hemisphere.
    // Diffusing surfaces retain ground bounce through the terminator.
    let leaf=abs(tag-MatFoliage)<.5;
    let soft=abs(tag-MatSoftDiffuse)<.5 || leaf;
    let skyWeight=soft ? .5+.5*n.y : saturate(n.y*.69+.31);
    let ambient=(.61+.39*shadow)*lerp(frame.groundLight.rgb,frame.skyLight.rgb,skyWeight);
    let nl=saturate(dot(n,l));
    let nv=saturate(dot(n,v));
    let h=normalize(v+l);
#ifndef PRISM_BASE_MATERIALS
    if(enamel) {
        // Metallic base under a smooth dielectric coat. A broader, tinted
        // lobe carries the sky across the creases and loses chroma edge on.
        let face=nv*nv;
        paint=paint*(.46+.54*face)+(.042*(1.-face))*sqrt(paint);
        rough=max(rough,.32);
        // Fade the aggregate to its mean before its footprint falls
        // below a pixel. Grazing angles compress the available footprint.
        let footprint=nv*s.clip.w/max(pixelHeight,.00001);
        let detail=smoothstep(470.,1800.,footprint);
        if(custom) rough=layers.x;
        if(layers.w>0.) {
            // Bookmatched varnished grain in body space, including reflected views.
            let uv=s.station;
            let growth=uv.x+.023*sin(uv.y*5.+uv.x*11.)+.011*aggregateNoise(uv*6.);
            let rings=.5+.5*sin(139.*growth+2.*sin(37.*growth));
            let fiber=aggregateNoise(uv*float2(390.,14.));
            paint*=lerp(1.,.54+.91*rings+detail*.48*fiber,layers.w);
        }
        if(pigment.x>0.) {
            paint=lerp(paint,paint.brg,smoothstep(.12,.9,1.-nv)*.86*pigment.x);
        }
        if(detail>0. && pigment.y>0.) {
            let flake=aggregateNoise(s.station*485.);
            let fleck=aggregateNoise(s.station*float2(-297.,321.));
            paint*=1.+detail*pigment.y*(.42*flake+.19*fleck);
            rough=clamp(rough+detail*pigment.y*(.12*fleck-.08*flake),.12,1.);
        }
    }
#endif // base materials
    let nh=saturate(dot(n,h));
    let a=rough*rough;
    let a2=a*a;
    let d=1.-nh*nh*(1.-a2);
    let k=(rough+1.)*(rough+1.)*.125;
    let spec=a2/(d*d*4.*lerp(nl,1.,k)*lerp(nv,1.,k));
    let material=metallicWorkflow(paint,metal);
    let f=reflectedRay(material,saturate(dot(h,v)));
    let diffuse=material.diffuse;
    // Rigid part transport modulates only indirect light. Preserve
    // incoming sunshine, lamp emission and moving shadow visibility.
    // On the alpine floor paint.w carries signed focused light from the
    // surface field. Keep ambient light, shadowing and reflections separate.
    let floorLight=frame.lighting.sky==ALPINE_SKY && abs(tag-MatSoil)<.5;
    float3 color=diffuse*ambient*(access+.52*s.transfer.rgb)+paint*(custom || floorLight || leaf ? 0. : s.paint.w);
    let beam=floorLight ? clamp(1.+4.*s.paint.w,.15,4.) : 1.;
    // Unit-integral wrapped cosine relative to Lambert. The specular
    // lobe stays at the geometric horizon and shadows still occlude both.
    color+=frame.directLight.rgb*shadow*nl*beam*((1.-f)*diffuse+f*min(spec,80.));
    if(soft) {
        let wrap=.35;
        let incidence=max(0.,dot(n,l)+wrap)/((1.+wrap)*(1.+wrap));
        color+=frame.directLight.rgb*shadow*(incidence-nl)*(1.-f)*diffuse;
    }
    if(leaf) {
        // A crown contains many small leaves facing the opposite hemisphere.
        // Tint their transmitted light with the pigment and keep occlusion.
        let through=paint*float3(.32,.41,.16);
        color+=through*(.34*access*frame.skyLight.rgb*(1.-skyWeight)
            +shadow*frame.directLight.rgb*saturate(-dot(n,l)));
    }
    let r=reflect(-v,n);
    let rimDirection=normalize(float3(1.,.5,-.2));
    let env=environment(r,rough,pixelHeight)+frame.rimLight.rgb*pow(saturate(dot(r,rimDirection)),10.);
    color+=access*lerp(env,bounce.rgb,bounce.a)*reflectedRay(material,nv)*(1.-.88*rough)*(leaf ? .12 : 1.);
#ifndef PRISM_BASE_MATERIALS
    // Clear lacquer over metallic base coat. The track's horizon and two
    // long luminous strips reflect continuously across curved panels.
    if((enamel && layers.z>0.) || window) {
        let edge=pow(1.-nv,5.);
        let coat=.045+.955*edge;
        let reflected=lerp(skyline(r,.12,pixelHeight),bounce.rgb,bounce.a);
        let fresnel=window ? .19+.81*edge : coat;
        let lamps=localLighting(p,n,r,window ? float3(0.) : diffuse,fresnel,window ? .023 : .047,false);
        let flash=.00016/max(.000002,pow(1.-nh*nh*.99984,2.));
        if(window) color=paint*.23;
        let coated=color*(1.-coat)+reflected*fresnel*access+lamps
            +shadow*nl*min(flash,120.)*.045*float3(1.,.74,.46);
        color=layers.z==1. ? coated : lerp(color,coated,layers.z);
    }
    else if(frame.lighting.fill!=0u) {
        color+=localLighting(p,n,r,diffuse,.04,max(.04,rough*.23),true);
    }
#endif // base materials
    if(abs(tag-MatPolished)<.5) {
        // A clear top layer resolves the same broad rim as a narrow strip.
        // Directions are in world space so each view gets its own reflection.
        let across=normalize(cross(rimDirection,float3(0.,1.,0.)));
        let up=cross(across,rimDirection);
        let extent=float2(dot(r,across),dot(r,up));
        let q=extent/(float2(.098,.061)+rough*rough*.31);
        let strip=saturate(dot(r,rimDirection))*exp(-dot(q,q));
        let radiance=frame.skyLight.rgb+.25*frame.rimLight.rgb;
        color+=access*strip*radiance*(1.-rough);
    }
    if(drop) color=.38*color+float3(.4,1.5,1.9)*(.08+pow(1.-nv,3.));
    return color;
}

// Negative inverse clip W in alpha, for the contour study or a medium.
bool publishesDepth() { return frame.detail[0].w>.5 || frame.lighting.sky==SUBMERGED_SKY; }

#include "facing.slang"

[shader("fragment")]
float4 mirrored(Surface s):SV_Target {
    if(s.point.y<waterline()) discard;
    let eye=frame.eye.xyz*float3(1,-1,1)+float3(0.,2.*waterline(),0.);
    return float4(mist(solid(s,eye),eye-s.point.xyz),1.);
}
[shader("fragment")]
float4 submerged(Surface s):SV_Target {
    // Keep the dry half of the lane in the refraction buffer. Filtering
    // across zero depth must fetch the adjacent road, never clear black.
    let depth=waterline()-s.point.y;
    if(frame.waterPlane.z>0. || frame.waterPlane.y>0.) {
        // Permit the thin margin of a crest. Never refract a dry foreground object.
        if(depth < -frame.waterPlane.y) discard;
        return float4(solid(s,frame.eye.xyz),depth);
    }
    if(s.point.y>0. && !(abs(s.point.w+SpectralRoadOffset)<.5 && abs(s.station.x)<4.6)) discard;
    return float4(solid(s,frame.eye.xyz),-s.point.y);
}

float2 project(float3 p) {
    let clip=frame.camera.apply(float4(p,1.));
    return clip.xy/clip.w*float2(.5,-.5)+.5;
}
// Fade over the outer 4.5% of the capture before clamping repeats a
// border texel across the face of a crest.
float screenCoverage(float2 uv) {
    let margin=min(uv,1.-uv);
    return smoothstep(0.,.045,min(margin.x,margin.y));
}
// A moving fluid parcel keeps its own bubble pattern through bends. The
// second-nearest site defines the film separating two adjacent air cells.
float film(float2 q) {
    let cell=int2(floor(q));
    let f=frac(q);
    float2 near=float2(4.);
    [unroll] for(int j=0;j<=1;j++)
        [unroll] for(int i=0;i<=1;i++) {
            let corner=float2(i,j);
            let h=cellHash(cell+int2(i,j));
            let jitter=float2(h&0xffffu,h>>16)/65536.-.5;
            let v=corner-f+.75*jitter;
            let d=dot(v,v);
            near=float2(min(near.x,d),min(near.y,max(near.x,d)));
        }
    let rim=1.-smoothstep(.015,.18,near.y-near.x);
    return .55*rim+.45*smoothstep(.025,.33,near.x);
}

float area(float2 q) {
    let x=ddx(q);
    let y=ddy(q);
    return abs(x.x*y.y-x.y*y.x);
}
// Convex cabins have an exiting and an entering face. Composite in
// that order over the completed HDR sky, road and cockpit.
float4 transmit(Surface s, bool inside, bool mirror) {
    if(mirror && s.point.y<0.) discard;
    float3 eye=mirror ? frame.eye.xyz*float3(1,-1,1) : frame.eye.xyz;
    float3 delta=eye-s.point.xyz;
    float cosine=dot(normalize(delta),normalize(s.normal.xyz));
    if((cosine<0.)!=inside) discard;
    float edge=pow(1.-saturate(abs(cosine)),5.);
    float opacity=lerp(inside ? .58 : .32,.97,edge);
    float3 light=mist(solid(s,eye),delta);
    if(!mirror) light=aerial(light,s.point.xyz);
    return float4(light*(inside ? .24 : .85),opacity);
}
[shader("fragment")]
float4 innerPane(Surface s):SV_Target { return transmit(s,true,false); }
[shader("fragment")]
float4 outerPane(Surface s):SV_Target { return transmit(s,false,false); }
[shader("fragment")]
float4 innerReflection(Surface s):SV_Target { return transmit(s,true,true); }
[shader("fragment")]
float4 outerReflection(Surface s):SV_Target { return transmit(s,false,true); }
// Three gravity-wave components. k is in radians per metre. Filter each
// projected phase before it aliases into a distant line of sun glints.
float2 seaSlope(float2 q,float time,float3 kx,float3 kz,float3 amplitude,float3 warp) {
    let phase=q.x*kx+q.y*kz+warp;
    let span=max(abs(ddx(phase)),abs(ddy(phase)));
    let omega=sqrt(9.81*sqrt(kx*kx+kz*kz));
    let weight=amplitude*cos(phase-time*omega)*(1.-smoothstep(.55,2.8,span));
    return float2(dot(kx,weight),dot(kz,weight));
}

[shader("fragment")]
float4 shade(Surface s):SV_Target {
    // Reject undefined normals before normalization. The explicit coverage
    // decision also stabilizes repeated draws on Apple GPUs (PRISM_REDRAWS).
    if(dot(s.normal.xyz,s.normal.xyz) < 1e-12) discard;
    let p=s.point.xyz;
    let delta=frame.eye.xyz-p;
    // Resolved alpha carries inverse clip W for moving scenery. Cars and
    // droplets stay sharp even where a gate crosses their silhouette.
    if(!water(s.point.w)) {
        // Positive inverse W enables the course shutter. Stationary solids
        // carry negative inverse W only for the contour experiment.
        let depth=abs(s.point.w-MatTrackside)<.5 ? s.clip.w : (publishesDepth() ? -s.clip.w : 0.);
#if PRISM_DISPLAY
        // An ungraded foreground display retains the source UI colours.
        if(frame.optics.y>2.5 && abs(s.point.w-MatDisplay)<.5)
            return float4(solid(s,frame.eye.xyz),depth);
#endif
        return float4(aerial(mist(solid(s,frame.eye.xyz),delta),p),depth);
    }
    return shadeWater(s,frame.waterPlane.z>0.);
}

float4 shadeWater(Surface s,bool ford) {
    let p=s.point.xyz;
    let delta=frame.eye.xyz-p;
    let v=normalize(delta);
    let t=ford ? s.paint.x : frame.motion.x;
    let q=s.station+float2(0.,t*frame.motion.y);
    let footprint=max(length(ddx(q)),length(ddy(q)));
    let clock=ford ? .78539816*t : t;
    let ripplePhase=q*float2(15.,23.)+sin(q.yx*9.+clock)+2.*sin(q*5.+q.yx*3.-clock)+2.*clock;
    let ripple=sin(ripplePhase);
    let tyreWake=frame.lighting.vehicles!=0u && frame.motion.y>0.;
    let sea=s.point.w<.94;
    float2 slope=.018*ripple;
    if(ford) {
        // Advect two bands of capillary detail, filtered to the lens footprint.
        // Integer cycles per 8 second loop keep all cameras and replays in phase.
        let phase=float2(dot(q,float2(65.,43.)),dot(q,float2(-122.,87.)));
        let fade=1.-smoothstep(float2(.009,.005),float2(.042,.02),footprint);
        slope=.009*ripple*(1.-smoothstep(.04,.15,footprint))
              +(.012+.026*s.normal.w)*sin(phase+float2(-17.,27.)*(t*.78539816)+ripple)*fade;
    }
    if(sea) {
        slope*=1.-smoothstep(.035,.14,footprint);
        let warp=sin(q.x*float3(.63,-.51,.37)+q.y*float3(-.42,.84,.96)-t*float3(2.,2.3,2.5));
        slope+=seaSlope(q,t,float3(2.4,-3.,10.),float3(1.2,6.,-3.),float3(.008,.0027,.0014),1.4*warp);
        slope+=seaSlope(q,t,float3(-1.38,3.08,-4.9),float3(1.16,-.82,2.62),float3(.009,.006,.003),1.7*warp.yzx);
    }
    if(tyreWake) {
        // Short wave trains ride the resolved wake. Fade each octave as
        // its wavelength approaches two pixel footprints.
        let crest=saturate(2.*length(s.normal.xz)+s.normal.w);
        let phase=float2(dot(s.station,float2(61.,32.)),dot(s.station,float2(-97.,55.)));
        let waves=sin(phase-t*float2(26.,34.)+2.*sin(8.*s.station.yx-t*3.));
        let visible=1.-smoothstep(float2(.014,.008),float2(.045,.028),footprint);
        let tilt=crest*waves*visible;
        slope+=float2(.89,.46)*.061*tilt.x+float2(-.87,.49)*.037*tilt.y;
    }
    let n=normalize(s.normal.xyz+float3(slope.x,0.,slope.y));
    // Only filter reflection. The caustic Jacobian below needs the original
    // normal, independent of screen-space derivatives of the ripple phase.
    float3 specularNormal=n;
    float rayVariance=0.;
    if((frame.detail[0].z>0. || frame.waterPlane.w>0.) && !sea && !tyreWake && s.point.w<=1.125) {
        // Gaussian with the pixel box's second moment (1/12 per axis).
        let dx=ddx(ripplePhase);
        let dy=ddy(ripplePhase);
        let response=exp(-(dx*dx+dy*dy)/24.);
        let resolved=slope*response;
        specularNormal=normalize(s.normal.xyz+float3(resolved.x,0.,resolved.y));
        // Each sinusoid has variance A²/2. Average the missing energy over
        // both axes and double the angle for the reflected ray.
        rayVariance=.018*.018*max(0.,2.-dot(response,response));
    }
    let r=reflect(-v,specularNormal);
    let uv=project(float3(p.x,waterline(),p.z));
    let bend=frame.camera.apply(float4(specularNormal.x,0.,specularNormal.z,0.));
    float2 mirrorUV=uv+bend.xy*float2(.028,-.028);
    let reach=frame.waterPlane.w;
    if(tyreWake || sea || ford || reach>0.) {
        // Approximate a short ray near the hull or tyre in the reflected camera.
        // With a flat surface at zero this projects to the original pixel.
        // At grazing angles a long ray amplifies fine normal changes
        // into bright horizontal streaks. Retain a short contact probe.
        let disturbed=smoothstep(.06,.35,length(s.normal.xz)+s.normal.w);
        let span=lerp(.25+.38*saturate(v.y),1.,disturbed);
        let distance=reach>0. ? reach*span : .52;
        let target=p+r*distance;
        mirrorUV=project(float3(target.x,2.*waterline()-target.y,target.z));
    }
    float4 reflected=image.SampleLevel(linearClamp,mirrorUV,0.);
    if(tyreWake || sea || ford || reach>0.) reflected*=screenCoverage(mirrorUV);
    // Integrate along the major axis of the reflected pixel footprint.
    // Limit the filter near silhouettes and preserve premultiplied coverage.
    if(reach>0.) {
        let dx=ddx(mirrorUV);
        let dy=ddy(mirrorUV);
        let major=dot(dx,dx)>dot(dy,dy) ? dx : dy;
        let tap=major*min(.35,.005/max(1.e-6,length(major)));
        let lo=mirrorUV-tap;
        let hi=mirrorUV+tap;
        let pair=image.SampleLevel(linearClamp,lo,0.)*screenCoverage(lo)
            +image.SampleLevel(linearClamp,hi,0.)*screenCoverage(hi);
        reflected=.4*reflected+.3*pair;
    }
    // Tiny changes in the reflected normal sweep the horizon across
    // many cloud cells. Filter the cloud layer without widening the sun.
    let skyLight=frame.lighting.sky==SEA_SKY ? seaSky(r,.55,environmentClear(r,0.)) : skyline(r,sqrt(rayVariance));
    let reflection=reflected.rgb+(1.-reflected.a)*(ford ? environment(r,.1) : skyLight);
    let lanes=s.point.w>1.125;
    // A moving crest meets the bank at the actual entry pixel. Its
    // capture stores signed depth relative to the mean plane.
    let swell=!ford && frame.waterPlane.y>0.;
    let entry=bottom.SampleLevel(linearClamp,(lanes || swell) ? project(p) : uv,0.);
    let depth=entry.a;
    // The seabed can end before the water mesh. A transparent clear
    // represents open water rather than a sandbar at mean sea level.
    let hasBed=any(entry.rgb>0.) || depth!=0.;
    let height=sea && swell && !hasBed ? 4. : depth+(p.y-waterline());
    let path=refract(-v,n,.75);
    let raySlope=max(.35,-path.y);
    float distanceInWater=max(0.,height)/raySlope;
    if(sea && swell) {
        // The bottom slopes down towards the viewer. Refraction shifts the
        // crossing away from the bank, so estimate depth again along the ray.
        let probe=project(p+path*distanceInWater);
        let depth2=bottom.SampleLevel(linearClamp,probe,0.).a+p.y-waterline();
        let trust=screenCoverage(probe)*smoothstep(0.,.06,depth2);
        distanceInWater+=.7*trust*clamp(depth2-height,-.5*max(0.,height),.5*max(0.,height))/raySlope;
    }
    let exitUV=project(p+path*distanceInWater);
    let exitSample=bottom.SampleLevel(linearClamp,exitUV,0.);
    // A screen-space ray can miss at a shoreline. Fall back to the entry texel.
    let exitDepth=exitSample.a+(swell ? p.y-waterline() : 0.);
    let bed=lerp(entry,exitSample,smoothstep(0.,.045,exitDepth));
    // A shrinking footprint concentrates the same incident light on less floor.
    let light=refract(-frame.sun.xyz,n,.75);
    let hit=p.xz+light.xz*height/max(.3,-light.y);
    // Compare adjacent light rays at a common depth. A steep bank
    // changes the distance to the receiver, not the focusing of the rays.
    let patch=sea && swell ? clamp(height,0.,2.) : 0.;
    let ray=light.xz/max(.3,-light.y);
    let dx=ddx(p.xz)+ddx(ray)*patch;
    let dz=ddy(p.xz)+ddy(ray)*patch;
    let spread=sea && swell ? abs(dx.x*dz.y-dx.y*dz.x) : area(hit);
    let focus=clamp(area(p.xz)/max(.00000001,spread),.15,6.);
    let sun=visibility(p,n);
    let through=exp(-distanceInWater*float3(5.,1.94,1.36));
    let scatter=float3(.004,.14,.21)*(.42+.58*sun);
    let caustic=max(0.,focus-1.)*sun*float3(.055,.21,.22);
    float3 transmission=lerp(scatter,bed.rgb*(1.+.55*focus)+caustic,through);
    if(tyreWake || sea) {
        let edge=sea && swell ? lerp(scatter,entry.rgb*(1.+.55*focus)+caustic,through) : scatter;
        transmission=lerp(edge,transmission,screenCoverage(exitUV));
    }
    let fresnel=.021+.979*pow(1.-saturate(dot(v,n)),5.);
    let f=lerp(fresnel,1.,.47*reflected.a*(1.-saturate(dot(v,n))));
    // Broaden the cosine lobe and keep its hemispherical integral fixed.
    let exponent=460./(1.+460.*rayVariance);
    let glint=pow(saturate(dot(r,frame.sun.xyz)),exponent)*sun*((exponent+1.)/461.);
    float3 color=lerp(transmission,reflection,f)+float3(4.,2.,.8)*glint;
    // Resolve the thin film against the actual road lighting. Capillary
    // ripples, focused light and the planar reflection build up together.
    if(lanes) color=lerp(entry.rgb,color,smoothstep(0.,.048,depth+p.y));
    if(swell) color=lerp(entry.rgb,color,smoothstep(0.,.048,height));
    if(ford) {
        // Beer-Lambert attenuation in metres. The bottom and wheel contact
        // patches come from the same rendered geometry as the main pass.
        let teal=float3(.012,.148,.142)*(.46+.54*sun);
        // Water paint.y indicates an already focused refraction capture.
        let lightGain=s.paint.y>.5 ? 1. : 1.+.36*(min(focus,3.)-1.)*sun;
        let floorColor=bed.rgb*(.74*lightGain);
        let transmitted=lerp(teal,floorColor,exp(-distanceInWater*float3(15.,6.,5.)));
        // At the bank the wet film resolves to the unbent bed. Where the
        // refracted ray leaves the capture use its entry sample instead.
        let nearBed=entry.rgb*.81;
        let film=lerp(nearBed,transmitted,screenCoverage(exitUV)*smoothstep(0.,.023,height));
        let glossy=lerp(film,reflection,(.12+.88*f)*smoothstep(-.003,.012,height));
        color=glossy+float3(3.2,2.8,2.25)*glint;
    } else color=lerp(color,s.paint.rgb*(.8+sun),saturate(s.paint.w*1.42));
    // Approximate breaking wash only where a crest meets a receiver.
    // Fade below resolution rather than seeding a distant white contour.
    float aeration=s.normal.w;
    if(sea && swell) {
        let resolved=1.-smoothstep(.04,.16,footprint);
        let wash=smoothstep(.0,.025,height)*(1.-smoothstep(.04,.21,height));
        let crest=saturate(.5+.5*(p.y-waterline())/frame.waterPlane.y);
        aeration=max(aeration,resolved*wash*(.34+.36*crest+.13*ripple.y+.08*ripple.x));
    }
    if(aeration>.001) {
        // Resolve the larger cavities first. Below a pixel, converge on
        // their average coverage instead of sparkling in the distance.
        let resolution=1.-smoothstep(.016,.115,footprint);
        float bubble=.43;
        if(resolution>0.) {
            // The same 1/120 s shutter as the road furniture. Integrate
            // the translucent film only, leaving car edges and water sharp.
            let exposure=frame.motion.y/120.;
            float filmSum=0.;
            [unroll] for(int i=0;i<4;i++) {
                let sampleAt=q+float2(0.,(float(i)-1.5)*exposure*.25);
                let parcel=sampleAt+.024*ripple+.014*sin(24.*sampleAt.yx+2.*ripple);
                filmSum+=film(parcel*float2(15.,8.));
            }
            bubble=lerp(.43,filmSum*.25,resolution);
        }
        let air=saturate(aeration);
        let frothDensity=air*(.39+1.22*bubble+.12*ripple.x*resolution);
        let white=smoothstep(.16,.86,frothDensity);
        let froth=lerp(float3(.038,.34,.49),float3(.78,.97,1.),white);
        let light=.61+.65*sun*(.42+.58*saturate(dot(n,frame.sun.xyz)));
        color=lerp(color,froth*light,saturate(air*.12+white*.81));
    }
    return float4(aerial(mist(color,delta),p),0.);
}

float3 celLight(float3 color) {
    let y=max(dot(color,float3(.2126,.7152,.0722)),0.);
    let width=clamp(.55*fwidth(y),.005,.16);
    let edges=float4(.045,.135,.31,.68);
    let coverage=smoothstep(edges-width,edges+width,float4(y));
    let bands=.016+dot(coverage,float4(.063,.127,.234,.49));
    let ink=lerp(float3(.48,.72,1.),float3(1.),coverage.y);
    let paint=color*(bands/max(y,.016))*ink;
    return lerp(color,paint,.87*(1.-smoothstep(.95,1.7,y)));
}

float silhouette(float2 uv,float center) {
    let dx=float2(frame.motion.z*1.2,0.);
    let dy=float2(0.,frame.motion.w*1.2);
    float2 lo=abs(float2(image.SampleLevel(linearClamp,uv-dx,0.).a,image.SampleLevel(linearClamp,uv-dy,0.).a));
    float2 hi=abs(float2(image.SampleLevel(linearClamp,uv+dx,0.).a,image.SampleLevel(linearClamp,uv+dy,0.).a));
    // Inverse W varies linearly along a projected plane. Compare opposing
    // slopes so a foreshortened road stays clean until its orientation changes.
    let scale=max(max(lo,hi),float2(max(center,.0001)));
    let crease=abs(lo+hi-2.*center)/scale;
    let peak=max(crease.x,crease.y);
    let coverage=smoothstep(.001,.009,max(scale.x,scale.y));
    return smoothstep(.007,.14,peak)*coverage*(center>0. ? .94 : .60);
}

float4 develop(float2 ndc, bool cel) {
    let uv=(ndc*float2(.5,-.5)+.5)*frame.crop.xy+frame.crop.zw;
    let pixel=image.SampleLevel(linearClamp,uv,0.);
    float3 scene=pixel.rgb;
    if(frame.optics.y>1.5) {
        // An sRGB attachment encodes linear RGB on write. Supply the same
        // transfer explicitly for the corresponding unorm presentation.
        float3 c=saturate(scene);
        if(frame.eye.w<.5)
            c=lerp(12.92*c,1.055*pow(c,1./2.4)-.055,step(.0031308,c));
        return float4(c,frame.optics.w>.5 ? pixel.a : 1.);
    }
    if(frame.optics.y>.5) {
        float3 encoded=sqrt(saturate(1.-exp(-scene)));
        if(frame.eye.w>.5)
            encoded=lerp(encoded/12.92,pow((encoded+.055)/1.055,2.4),step(.04045,encoded));
        return float4(encoded,frame.optics.w>.5 ? pixel.a : 1.);
    }
    if(pixel.a>0. && frame.motion.y>0.) {
        // Project the course displacement over a 1/120 s exposure.
        let sourceNdc=(uv-.5)*float2(2.,-2.);
        float4 along=frame.camera.z;
        if(frame.course.z<0.) {
            // The world slides past the convoy along the current tangent.
            along=frame.camera.x*frame.route[16].z+frame.camera.z*frame.route[16].w;
        } else if(frame.course.x!=0.) {
            // Recover the trackside point from inverse clip W. The derivative
            // of the arc includes the faster travel of the outer verge.
            let h=frame.inverseCamera.apply(float4(sourceNdc,0.,1.));
            let p=frame.eye.xz+(h.xz-frame.eye.xz*h.w)/pixel.a;
            if(p.y>frame.course.y) {
                let k=frame.course.x;
                along=frame.camera.x*(k*(p.y-frame.course.y))+frame.camera.z*(1.-k*p.x);
            }
        }
        let step=along*(-frame.motion.y/120.);
        let flow=(step.xy-sourceNdc*step.w)*float2(.5,-.5)*pixel.a;
        float weight=1.;
        [ForceUnroll] for(int k=-4;k<=4;k++) {
            let tap=k==0 ? pixel : image.SampleLevel(linearClamp,uv+flow*(float(k)/8.),0.);
            let valid=1.-smoothstep(.15,.5,abs(tap.a-pixel.a)/max(pixel.a,.0001));
            scene+=tap.rgb*valid;
            weight+=valid;
        }
        scene/=weight;
    }
    float3 glow=0.;
    // Sparse taps suit broad highlights. Hosts with point lights bring a halo.
    if(frame.detail[1].w<.5) [ForceUnroll] for(int j=-2;j<=2;j++)
        [ForceUnroll] for(int i=-2;i<=2;i++) {
            let tap=(i==0 && j==0) ? pixel.rgb : image.SampleLevel(linearClamp,uv+float2(i,j)*frame.motion.zw*2.,0.).rgb;
            glow+=max(tap-.72,0.)*float((3-abs(i))*(3-abs(j)));
        }
    if(cel) scene=celLight(scene);
    float3 hdr=scene+glow*(.34/81.);
    if(frame.grade.w<1.) {
        let y=dot(hdr,float3(.2126,.7152,.0722));
        hdr=frame.grade.rgb*lerp(float3(y),hdr,frame.grade.w);
    }
    if(frame.detail[0].w>.5)
        hdr=lerp(hdr,float3(.005,.004,.013),silhouette(uv,abs(pixel.a)));
    let shown=display(hdr);
    return float4(dither(shown.rgb,uv/frame.motion.zw),shown.a);
}

[shader("fragment")]
float4 finish(float2 ndc:TEXCOORD0):SV_Target { return develop(ndc,false); }

[shader("fragment")]
float4 finishCel(float2 ndc:TEXCOORD0):SV_Target { return develop(ndc,true); }

float4 apertureView(float2 ndc,bool cel) {
    let aspect=frame.optics.z;
    let p=(ndc-frame.aperture.zw)*float2(aspect,1.);
    float radius=length(p)*rsqrt(1.+aspect*aspect);
    if(frame.aperture.y>.5) {
        // Fold five points onto the straight edge from tip to inner corner.
        let sector=1.2566370614;
        let a=atan2(p.x,p.y+1e-7);
        let t=abs(a-sector*round(a/sector));
        radius*=.42*cos(t)+(1.-.42*cos(sector*.5))/sin(sector*.5)*sin(t);
    }
    let delta=radius-abs(frame.aperture.x);
    let feather=max(fwidth(delta),1e-6);
    if(frame.aperture.x<0.) {
        if(delta < -4.*feather) discard;
        return develop(ndc,cel);
    }
    if(delta>feather) discard;
    return float4(develop(ndc,cel).rgb,1.-smoothstep(-feather,feather,delta));
}

[shader("fragment")]
float4 reveal(float2 ndc:TEXCOORD0):SV_Target { return apertureView(ndc,false); }

[shader("fragment")]
float4 revealCel(float2 ndc:TEXCOORD0):SV_Target { return apertureView(ndc,true); }

#include "study.slang"

// Static assemblies with one mineral material per triangle. Keep the
// coverage decision from shade for reproducible redraws on Apple GPUs.
// Restrict the material set before lighting so unrelated paths can fold.
[shader("fragment")]
float4 shadeTerrain(Surface s):SV_Target {
    if(dot(s.normal.xyz,s.normal.xyz)<1e-12) discard;
    s.point.w=select(s.point.w>MineralMidpoint,MatRock,MatSoil);
    let p=s.point.xyz;
    let eye=frame.eye.xyz;
    return float4(aerial(mist(shadeMaterial(s,eye,float4(0.)),eye-p),p),0.);
}

[shader("fragment")]
float4 shadeLake(Surface s):SV_Target {
    if(dot(s.normal.xyz,s.normal.xyz)<1e-12) discard;
    s.point.w=1.4;
    return shadeWater(s,true);
}

[shader("fragment")]
float4 shadeDry(Surface s):SV_Target {
    if(dot(s.normal.xyz,s.normal.xyz)<1e-12) discard;
    let p=s.point.xyz;
    let eye=frame.eye.xyz;
#if PRISM_DISPLAY
    if(frame.optics.y>2.5 && abs(s.point.w-MatDisplay)<.5)
        return float4(solid(s,eye),publishesDepth() ? -s.clip.w : 0.);
#endif
    return float4(aerial(mist(solid(s,eye),eye-p),p),abs(s.point.w-MatTrackside)<.5?s.clip.w:(publishesDepth() ? -s.clip.w : 0.));
}
