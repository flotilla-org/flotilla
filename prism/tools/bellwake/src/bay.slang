#include "../../../crates/world/src/shaders/lens.slang"
#include "../../../crates/world/src/shaders/sunlight.slang"

struct Weather { float4 boat; float4 clock; }
[[vk::binding(0,1)]] ConstantBuffer<Weather> scene;
[[vk::binding(0,2)]] Texture2D<float4> plate;
static const float3 SUN=float3(-.331,.138,.934);
float hash(float2 p){
    var q=frac(p.xyx*float3(.1031,.1030,.0973));
    // A tiny rounding change before frac can swap a crest for a trough.
    // Preserve the original Metal order on the Vulkan path as well.
    let f=q.yzx+33.33;
    q+=mad(q.z,f.z,mad(q.y,f.y,q.x*f.x));
    return frac((q.x+q.y)*q.z);
}
float noise(float2 p){
    // Form neighbouring lattice coordinates before converting to float.
    let i=int2(floor(p)); let f=frac(p);
    let u=f*f*(3.-2.*f);
    return lerp(lerp(hash(i),hash(i+int2(1,0)),u.x),lerp(hash(i+int2(0,1)),hash(i+1),u.x),u.y);
}
float3 horizon(){
    return lerp(float3(1.,.59,.395),float3(.201,.068,.199),scene.boat.w);
}
float3 skyColor(float3 d){
    let n=scene.boat.w;
    let h=saturate(d.y);
    let v=length(d-SUN);
    let high=lerp(float3(.036,.408,.748),float3(.003,.009,.054),n);
    var c=lerp(horizon(),high,smoothstep(.01,.28,h));
    c+=float3(.6,.30,.06)*exp(-3.2*v)*(1.-n);
    return c;
}
struct Screen{float4 clip:SV_Position;float2 ndc:TEXCOORD0;}
[shader("vertex")]
Screen cover(uint v:SV_VertexID){
    let p=float2(float((v<<1u)&2u),float(v&2u))*2.-1.;
    return Screen(float4(p,1.,1.),p);
}
float3 ray(float2 ndc){
    let pos=frame.inverseCamera.apply(float4(ndc,1.,1.));
    return normalize(pos.xyz-frame.eye.xyz*pos.w);
}
[shader("fragment")]
float4 sky(Screen o):SV_Target{
    var d=ray(o.ndc);
    let above=step(0.,d.y);
    d.y=abs(d.y);
    let n=scene.boat.w;
    let v=length(d-SUN);
    var c=skyColor(d);
    let disc=1.-smoothstep(.076,.078,v);
    c+=lerp(float3(.61,.28,.05),float3(.16,.36,.54),n)*exp(-9.*v);
    c=lerp(c,lerp(float3(2.2,1.6,.74),float3(1.45,1.71,2.03),n),disc);
    let field=d.xz/(.75+d.y)*208.;
    let seed=hash(floor(field));
    let star=1.-smoothstep(.0,.18,length(frac(field)-.5));
    c+=smoothstep(.18,.78,n)*step(.94,seed)*star*(1.+.58*sin(241.*seed+scene.clock.x*2.));
    return float4(lerp(horizon(),c,smoothstep(.0,.095,d.y)),above);
}

struct V {float3 p:POSITION; uint colour:COLOR;}
struct Surface {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    nointerpolation uint2 key:TEXCOORD1;
}
// The second instance is an upside down world, clipped at Y=0. Alpha
// identifies water for the resolve. The entire image shares one depth test.
[shader("vertex")]
Surface place(V v,uint instance:SV_InstanceID){
    let p=v.p*float3(1.,1.,-1.);
    var q=p;
    if(instance==1u) q.y=-q.y;
    return Surface(frame.camera.apply(float4(q,1.)),p,uint2(v.colour,instance));
}
[shader("vertex")]
float4 castSun(V v):SV_Position {
    return frame.light.apply(float4(v.p*float3(1.,1.,-1.),1.));
}
float3 pigment(uint word){
    let c=float3(float((word>>16)&255u),float((word>>8)&255u),float(word&255u))/255.;
    return c*c;
}
[shader("fragment")]
float4 gouache(Surface o):SV_Target{
    let p=o.p;
    let night=scene.boat.w;
    let mat=(o.key.x>>24)&127u;
    let mirror=o.key.y==1u;
    var eye=frame.eye.xyz;
    if(mirror) eye.y=-eye.y;
    let dist=length(eye-p);
    let view=(eye-p)/max(dist,.001);
    var normal=normalize(cross(ddx(p),ddy(p))+float3(.00000001,0.,0.));
    normal*=dot(normal,view)<0.?-1.:1.;
    let ink=pigment(o.key.x);
    let back=scene.boat.xyz-frame.eye.xyz;
    let between=dot(p-frame.eye.xyz,back)/dot(back,back);
    if(p.y<0. || (o.key.x<0x80000000u && mat!=6u && between<.74 && length(p.xz-frame.eye.xz)<6.1 && p.y>.39 && mat!=4u)) discard;
    let v=visibility(p,normal);
    let incidence=dot(normal,frame.sun.xyz);
    let d=.15+.85*saturate(.55+incidence*.66)*(.33+.67*v);
    let cool=float3(.41,.42,.76);
    var c=ink*lerp(cool,float3(1.24,1.045,.86),d)*(.28+.78*d);
    c+=float3(.026,.013,.041)*(1.-d);
    c*=lerp(float3(1.),mat==6u?float3(.82,.72,.86):float3(.164,.22,.56),night);
    if(mat==6u) c+=ink*float3(.34,.26,.25)+float3(.016,.006,.004);
    let rim=pow(1.-saturate(dot(normal,view)),3.)*saturate(incidence+.23);
    c+=rim*lerp(float3(.45,.33,.15),float3(.11,.21,.34),night);
    if(mat==1u) c=ink*(.78+night*2.6);
    if(mat==2u) c=ink*(1.54+night*1.1);
    if(mat==3u){
        let sun=dot(normal,float3(-.25,.83,.49));
        let crest=.15+.72*saturate(.65+sun*.85);
        c=lerp(lerp(float3(.91,.355,.295),float3(1.12,.89,.65),crest),
            lerp(float3(.062,.048,.168),float3(.189,.096,.228),crest),night);
    }else if(mat==5u){
        c=lerp(ink*(.49+.39*d),float3(.009,.011,.074)+ink*.14*d,night);
        c=lerp(c,horizon(),.18+.45*exp(-p.y*.083));
    }else{
        c=lerp(c,horizon(),(1.-exp(-.006*max(0.,dist-10.)))*.86);
    }
    if(mat==4u) c=lerp(ink,float3(.08,.94,1.34),night);
    if(mat==8u) c=ink*(.53+.63*d)+float3(.016,.042,.086)*d;
    if(mat==7u) c=ink*3.;
    return float4(c,mirror?0.:1.);
}
// Gather the ink that is brighter than paper before rippling it. The glow
// can cross a silhouette, but a mirror sample cannot borrow its sky.
[[vk::binding(1,2)]] Texture2D<float4> glow;
[[vk::binding(2,2)]] SamplerState linearClamp;
[shader("fragment")]
float4 lights(Screen o):SV_Target{
    let at=int2(o.clip.xy)*4;
    var c=float3(0.);
    [ForceUnroll] for(int y=0;y<4;y++)
    [ForceUnroll] for(int x=0;x<4;x++){
        let v=plate[at+int2(x,y)].rgb;
        let high=max(v.r,max(v.g,v.b));
        c+=v*smoothstep(1.,1.45,high);
    }
    return float4(c/16.,1.);
}
float3 scatter(float2 uv){
    var a=float3(0.);
    [ForceUnroll] for(int y=-2;y<=2;y++)
    [ForceUnroll] for(int x=-2;x<=2;x++){
        let v=float2(float(x),float(y));
        let c=glow.SampleLevel(linearClamp,uv+v*frame.motion.zw*6.,0.).rgb;
        a+=c*exp(-.54*dot(v,v));
    }
    return a*.075;
}
float3 sea(float3 rayD,int2 at,float3 original){
    let t=scene.clock.x;
    let n=scene.boat.w;
    let fade=saturate(-rayD.y*1.56);
    let d=frame.eye.y/max(.012,-rayD.y);
    let p=frame.eye.xz+d*rayD.xz;
    let flow=p*.82+float2(.26*t,-.18*t);
    let curl=noise(flow*.86);
    let wave=noise(flow*1.84+curl*2.+float2(0.,t*.48));
    let rip=noise(p*6.2+float2(t,-.77*t)+wave*3.);
    let offset=float2(curl-.5,(wave-.5)*1.24+(rip-.5)*.59);
    let pixel=int2(offset*(.005+.028*fade)/frame.motion.w);
    let uv=clamp(at+pixel,int2(0),int2(1./frame.motion.zw)-1);
    let sample=plate[uv];
    let refl=lerp(sample.rgb,original,sample.a);
    let jade=lerp(float3(.005,.195,.265),float3(.003,.016,.068),n);
    let reef=lerp(float3(.012,.52,.413),float3(.009,.094,.159),n);
    let shoal=noise(.145*p+curl*.44);
    var c=lerp(jade,reef,shoal*shoal);
    c+=float3(.03,.069,.079)*(wave-.26);
    c=lerp(refl,c,.28+.56*sqrt(fade));
    let toSun=length(rayD.xz-SUN.xz+offset*.22);
    let glint=smoothstep(.71,.81,rip*.45+wave*.66)*(1.-smoothstep(30.,92.,d));
    c+=float3(.27,.48,.52)*glint*fade;
    c+=lerp(float3(1.,.57,.15),float3(.32,.69,1.),n)*exp(-7.7*toSun)*(.19+glint*3.6);
    let shadow=length(p-scene.boat.xz);
    c*=1.-(.44-.28*saturate(scene.boat.y/3.))*exp(-.81*shadow*shadow);
    return lerp(c,horizon(),smoothstep(90.,175.,d));
}
[shader("fragment")]
float4 tide(Screen o):SV_Target{
    let at=int2(o.clip.xy);
    let source=plate[at];
    var c=source.rgb;
    if(source.a<.999){
        c=lerp(sea(ray(o.ndc),at,c),c,source.a);
    }
    let halo=scatter(o.clip.xy*frame.motion.zw);
    c+=halo*lerp(.26,1.12,scene.boat.w);
    let grain=hash(o.clip.xy)-.5;
    c*=1.-.087*dot(o.ndc,o.ndc);
    c+=grain*(.012+c*.034);
    return float4(saturate(c),1.);
}

struct Stroke {
    float4 ends:POSITION;
    float radius:TEXCOORD0;
    uint colour:COLOR;
}
struct Pen {
    float4 clip:SV_Position;
    float2 point:TEXCOORD0;
    nointerpolation float2 size:TEXCOORD1;
    nointerpolation float3 colour:TEXCOORD2;
}
[shader("vertex")]
Pen rule(Stroke a,uint id:SV_VertexID){
    let delta=a.ends.zw-a.ends.xy;
    let len=length(delta);
    let tangent=len>.0001?delta/max(len,.00001):float2(1.,0.);
    let normal=float2(-tangent.y,tangent.x);
    let scale=min(1./(720.*frame.motion.w),1./(1152.*frame.motion.z));
    let end=(id==1u||id==2u||id==4u)?1.:0.;
    let side=(id==2u||id==4u||id==5u)?1.:-1.;
    let r=a.radius+1./scale;
    let st=float2(lerp(-r,len+r,end),r*side);
    let p=a.ends.xy+tangent*st.x+normal*st.y;
    let ndc=p*scale*frame.motion.zw*float2(2.,-2.)+float2(-1.,1.);
    return Pen(float4(ndc,0.,1.),st*scale,float2(len,a.radius)*scale,pigment(a.colour));
}
[shader("fragment")]
float4 letter(Pen p):SV_Target{
    let closest=float2(clamp(p.point.x,0.,p.size.x),0.);
    let opacity=saturate(.5+p.size.y-length(p.point-closest));
    return float4(p.colour*opacity,opacity);
}
