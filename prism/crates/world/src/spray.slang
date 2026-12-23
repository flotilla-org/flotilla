#include "world.slang"

float3 sprayLighting(float3 center,float3 light,float tail) {
    for(uint i=0;i<frame.lighting.strips;i++) {
        let lamp=strips[i];
        let d=lamp.center.xyz-center;
        let d2=max(dot(d,d),1.);
        let solid=4.*lamp.center.w*lamp.across.w*max(0.,d.y)*rsqrt(d2)/d2;
        light+=lamp.radiance.rgb*solid*(1.-smoothstep(64.,144.,d2));
    }
    // A near-field red lobe behind each lamp cluster.
    for(uint i=0;i<frame.lighting.vehicles;i++) {
        let d=center-vehicles[i].center.xyz;
        let right=vehicles[i].axle.xy;
        let z=dot(d.xz,float2(-right.y,right.x))+2.06;
        let x=abs(dot(d.xz,right))-.56;
        let cone=saturate(-z*5.)/(1.+9.*(x*x+d.y*d.y)+1.8*z*z);
        light+=float3(3.2,.035,.09)*cone*tail;
    }
    return light;
}

// Camera-facing density kernels for a world-space parcel. A projected
// 1/120 s trajectory stretches each footprint along its own apparent motion.
struct Plume {
    float4 clip : SV_Position;
    float2 footprint : TEXCOORD0;
    float4 radiance : TEXCOORD1;
    float3 center : TEXCOORD2;
}

Plume plume(uint id,float4 parcel,float4 motion,bool mirror) {
    float4 p=float4(parcel.xyz,0.);
    float4 q=float4(parcel.xyz+(motion.xyz-float3(0.,0.,frame.motion.y))/240.,0.);
    float4 n=float4(0.,1.,0.,0.);
    place(p,n);
    place(q,n);
    let center=p.xyz;
    if(mirror) { p.y=-p.y; q.y=-q.y; }
    Plume o;
    o.clip=frame.camera.apply(float4(p.xyz,1.));
    let corner=float2((id==1||id==4||id==5)?1.:-1.,(id==2||id==3||id==5)?1.:-1.);
    let distance=max(o.clip.w,.04);
    let focal=float2(length(float3(frame.camera.x.x,frame.camera.y.x,frame.camera.z.x)),
                     length(float3(frame.camera.x.y,frame.camera.y.y,frame.camera.z.y)));
    let step=frame.camera.apply(float4(q.xyz-p.xyz,0.));
    let travel=(step.xy-o.clip.xy*(step.w/distance))/focal;
    let span=length(travel);
    let axis=span>.00001 ? travel/span : float2(1.,0.);
    let width=max(parcel.w,1.8*frame.motion.w*distance/focal.y);
    let major=sqrt(width*width+span*span);
    o.clip.xy+=focal*(axis*(major*corner.x)+float2(-axis.y,axis.x)*(width*corner.y));
    o.footprint=corner;
    o.center=center;
    // Reduce concentration as the shutter streak lengthens or the
    // footprint drops below one pixel. Fade near-camera crossings.
    let extinction=motion.w*parcel.w*parcel.w/(width*major)
        *smoothstep(.35,1.48,distance)*smoothstep(0.,parcel.w,center.y);
    let view=normalize(frame.eye.xyz-p.xyz);
    let sun=mirror ? frame.sun.xyz*float3(1,-1,1) : frame.sun.xyz;
    let forward=pow(saturate(dot(-view,sun)),6.);
    // Single scattering from the same six travelling panels as the bodywork.
    float3 light=float3(.18,.31,.48)+float3(.96,.65,.4)*forward;
    light=sprayLighting(center,light,1.);
    let glint=parcel.w<.03 ? 1.85 : 1.;
    o.radiance=float4(light*glint,extinction);
    return o;
}
[shader("vertex")]
Plume sprayView(uint id:SV_VertexID,float4 parcel:TEXCOORD0,float4 motion:TEXCOORD1) {
    return plume(id,parcel,motion,false);
}
[shader("vertex")]
Plume sprayMirror(uint id:SV_VertexID,float4 parcel:TEXCOORD0,float4 motion:TEXCOORD1) {
    return plume(id,parcel,motion,true);
}
[shader("fragment")]
float4 scatterSpray(Plume p):SV_Target {
    let r2=dot(p.footprint,p.footprint);
    if(r2>=1.) discard;
    let light=frame.light.apply(float4(p.center,1.));
    let shadow=depthMap.SampleCmpLevelZero(comparison,light.xy*float2(.5,-.5)+.5,light.z-.00023);
    let alpha=1.-exp(-p.radiance.a*(1.-r2)*(1.-r2));
    return float4(p.radiance.rgb*(.47+.74*shadow)*alpha,alpha);
}

// Both sides of each interval use the same archived edge at their join.
struct SheetVertex {
    float4 clip:SV_Position;
    float3 point:TEXCOORD0;
    float4 film:TEXCOORD1;
    float3 light:TEXCOORD2;
}
SheetVertex liftSheet(uint id,float4 a,float4 b,float4 c,float4 d,bool mirror) {
    uint k=id%6;
    bool newer=k==1||k==4||k==5;
    // Three longitudinal cells per tick, six from the root to the lip.
    let lane=float(id/36)+(newer?1.:0.);
    let root=lerp(a,c,lane/3.);
    let lip=lerp(b,d,lane/3.);
    let u=(float((id/6)%6)+float(k==2||k==3||k==5))/6.;
    let age=root.w;
    let phase=(frame.motion.x-age)*72.+root.x*14.;
    let ridge=lip.xyz-root.xyz;
    float3 p=lerp(root.xyz,lip.xyz,u);
    p.y+=length(ridge.xz)*.58*u*(1.-u);
    p.y+=ridge.y*u*(.12*sin(phase+u*6.)+.095*u*sin(phase*3.37+u*4.));
    p.z+=ridge.y*.062*u*sin(phase*2.3+u*5.);
    p.xz-=ridge.xz*(.76*u*(1.-u)+.09*u*sin(phase+u*8.));
    float4 world=float4(p,0.);
    float4 normal=float4(0.,1.,0.,0.);
    place(world,normal);
    SheetVertex o;
    o.point=world.xyz;
    o.film=float4(u,age,lip.w,mirror?-1.:1.);
    o.light=sprayLighting(world.xyz,float3(.22,.4,.55),.38);
    if(mirror) world.y=-world.y;
    o.clip=frame.camera.apply(float4(world.xyz,1.));
    return o;
}
[shader("vertex")]
SheetVertex sheetView(uint id:SV_VertexID,float4 a:TEXCOORD0,float4 b:TEXCOORD1,float4 c:TEXCOORD2,float4 d:TEXCOORD3) {
    return liftSheet(id,a,b,c,d,false);
}
[shader("vertex")]
SheetVertex sheetMirror(uint id:SV_VertexID,float4 a:TEXCOORD0,float4 b:TEXCOORD1,float4 c:TEXCOORD2,float4 d:TEXCOORD3) {
    return liftSheet(id,a,b,c,d,true);
}
[shader("fragment")]
float4 scatterSheet(SheetVertex s):SV_Target {
    let u=s.film.x;
    let age=s.film.y;
    let eye=frame.eye.xyz*float3(1.,s.film.w,1.);
    let view=normalize(eye-s.point);
    let normal=cross(ddx(s.point),ddy(s.point));
    let n=normal*rsqrt(max(1.e-18,dot(normal,normal)));
    let light=frame.light.apply(float4(s.point,1.));
    let shadow=depthMap.SampleCmpLevelZero(comparison,light.xy*float2(.5,-.5)+.5,light.z-.00023);
    let flow=float2(u*9.+age*8.,(frame.motion.x-age)*195.+s.point.x*4.);
    let detail=1.-smoothstep(.16,.5,max(length(ddx(flow)),length(ddy(flow))));
    let cells=aggregateNoise(flow*4.3);
    let strand=aggregateNoise(flow*float2(.36,3.5)+.7*cells);
    let foam=.72*aggregateNoise(flow)+.58*strand+.53*cells;
    let grainy=detail*aggregateNoise(flow*float2(11.,14.));
    let rim=smoothstep(.69,.95,u);
    let holes=saturate(1.29+2.55*foam+grainy-u*u*.92-age*2.4);
    let coverage=holes*(1.-smoothstep(.75,1.,u+.17*min(foam,0.)*(1.-u)));
    let grazing=pow(1.-saturate(abs(dot(n,view))),3.);
    let flash=pow(saturate(dot(reflect(-view,n),frame.sun.xyz)),42.);
    let density=s.film.z*coverage*(.77+.82*rim+.46*grazing)*smoothstep(.30,1.25,length(eye-s.point))
        *smoothstep(0.,.074,u)*smoothstep(0.,.035,s.point.y);
    let alpha=1.-exp(-density);
    let color=s.light*(.55+.75*shadow)*(1.24+rim*.62+foam*.86+.64*grainy)
        +shadow*float3(2.,1.4,.7)*flash;
    return float4(color*alpha,alpha);
}
