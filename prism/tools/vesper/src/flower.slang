#include "../../../crates/world/src/shaders/lens.slang"
#include "../../../crates/world/src/shaders/sunlight.slang"
#include "flower_grid.slang"
static const float PI=3.14159265;
float3 random3(float p){
    var q=frac(p*float3(.1031,.1030,.0973));
    q+=dot(q,q.yzx+33.33);
    return frac((q.xxy+q.yzz)*q.zyx);
}
float3 radial(float a){return float3(cos(a),0.,sin(a));}
static const float3 Y=float3(0.,1.,0.);
struct Surface{
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    float3 n:TEXCOORD1;
    float4 data:TEXCOORD2;
}
struct Whorl{float layer; float angle; float opened; float3 seed;}
Whorl whorl(uint id){
    let i=float(id);
    if(i>=66.){return Whorl(-1.,i-66.,0.,random3(i));}
    let k=floor(sqrt(i+6.25)-2.5);
    let r=random3(i+19.);
    let a=(i-k*(k+5.)+.12*r.x)*PI/(3.+k)+k*2.4;
    let start=.35+1.20*k+1.15*r.y+.36*cos(a);
    return Whorl(k/5.,a,smoothstep(start,start+4.3,frame.motion.x),r);
}
// Outside sepals reflex first. The midrib and the rolled margins open separately.
float3 blade(Whorl w,float x,float u){
    let k=w.layer;
    let t=frame.motion.x;
    // A tapered peduncle and three long folded leaves.
    if(k<0.){
        let stem=float3(.32*u*u,-9.*u+.15,.34*sin(4.*u));
        if(w.angle==0.){return stem+radial(x*PI)*(.115+.34*exp(-u*35.));}
        let axis=radial(w.angle*2.4+.45*u);
        let width=.77*sin(PI*u);
        return axis*(.07+u*4.2)+Y*(-w.angle*.96+1.55*sin(u*3.3)+width*x*x*.37)
            +cross(axis,Y)*width*x+float3(0.,0.,.34*sin(w.angle*.43));
    }
    let phase=w.seed.x*6.28;
    let f=w.opened;
    let a=w.angle+.39*u*(1.-f)+.21*sin(phase+u*3.)*u;
    let outwards=radial(a);
    let side=cross(Y,outwards);
    let len=1.+.15*(w.seed.z-.5);
    let bud=float2((.36+.93*sin(u*PI))*(1.-.59*k)-.34*u,3.55*u*(1.-.32*k));
    let tilt=-.32+1.69*k+.29*(w.seed.y-.5);
    let arch=float2(.36+u*(4.12-2.3*k),u*(tilt+1.04*sin(PI*u)+.53*u*u*u)+.62*k*u);
    let axis=lerp(bud,arch,f)*len;
    let width=pow(max(.00001,sin(PI*pow(max(.00001,u),1.14))),.69);
    let halfSpan=width*(1.10-.77*k)*(.68+.57*f);
    let frill=sin(31.*u+phase+4.*x)+.35*sin(71.*u-5.*x);
    let curl=halfSpan*x*x*(.34+.19*cos(u*6.+phase)+.065*frill);
    let flex=.055*sin(2.4*t+phase+5.*u)*u*u;
    let ridge=.008*cos(x*24.)*width;
    return outwards*(axis.x-(1.-f)*curl)+side*(x*halfSpan)
        +Y*(axis.y+.46*k+f*(curl+flex+ridge+.22*x*width*sin(phase+4.*u)));
}
float2 uv(uint v){
    let stride=PETAL_COLS+1u;
    return float2(float(v%stride)/(.5*float(PETAL_COLS))-1.,float(v/stride)/float(PETAL_ROWS));
}
[shader("vertex")]
Surface leaf(uint v:SV_VertexID,uint i:SV_InstanceID){
    let w=whorl(i);
    let s=uv(v);
    let p=blade(w,s.x,s.y);
    let dx=blade(w,s.x+.001,s.y)-blade(w,s.x-.001,s.y);
    let dy=blade(w,s.x,min(1.,s.y+.001))-blade(w,s.x,max(0.,s.y-.001));
    let n=normalize(cross(dx,dy)+Y*1e-10);
    return Surface(frame.camera.apply(float4(p,1.)),p,n,float4(s,w.layer,w.seed.x));
}
[shader("vertex")]
float4 leafSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{
    let s=uv(v);
    return frame.light.apply(float4(blade(whorl(i),s.x,s.y),1.));
}
// A Fibonacci disc. The two lobes part along a longitudinal furrow.
float openingTime(float seed){return 11.8+2.3*seed;}
float3 filament(float i,float u,float t){
    let r=sqrt((i+.5)/float(PINS));
    let a=i*2.39996323;
    let seed=random3(i+5.);
    let f=smoothstep(8.+2.*(1.-r),12.+seed.y*2.,t);
    let wave=sin(t*3.2-r*7.+a+.6*seed.x);
    let radius=r*(.43+u*u*(.12+f*(.47+.13*wave)));
    let h=.45+u*(.66+.29*r*r+.2*seed.z+f*(.83-.65*r+.13*wave));
    return radial(a+u*(.45+.14*f*wave))*radius+Y*h;
}
Surface stamen(uint v,uint i,bool cast){
    let j=float(v/(PIN_COLS+1u));
    let a=float(v%(PIN_COLS+1u))*2.*PI/float(PIN_COLS);
    let u=min(1.,j/float(STEM_ROWS));
    let head=max(0.,j-float(STEM_ROWS))*PI/float(HEAD_ROWS);
    let t=frame.motion.x;
    let p=filament(float(i),u,t);
    let dir=normalize(p-filament(float(i),u-.01,t));
    let axis=normalize(cross(dir,float3(1.,0.,0.)));
    let seed=random3(float(i)).x;
    let roll=seed*PI;
    let right=axis*cos(roll)+cross(dir,axis)*sin(roll);
    let side=cross(dir,right);
    let across=cos(a);
    let around=sin(a);
    let radialN=right*across+side*around;
    var q=p+.011*radialN;
    var norm=radialN;
    var profile=u;
    if(head>0.){
        // Ellipse closing to a shared tip. Depress the centre as the
        // walls separate, with the same displacement in the shadow pass.
        let open=smoothstep(-.32,.40,t-openingTime(seed));
        let h=.5-.5*cos(head);
        let r=.011*(1.-h)+.039*max(0.,sin(head));
        let width=1.+.14*open;
        let x=across*r/.045;
        let groove=exp(-17.*x*x);
        let recess=(.009+.022*open)*h*groove;
        q=p+r*(right*across*width+side*around*.89)+dir*(.14*h-recess);
        let slope=34.*x*recess/(.045*width);
        let axial=-.61*cos(head);
        norm=normalize((right*across/width+side*around/.89)*sin(head)
             +(dir-right*slope)*axial);
        // The shaft reaches profile 1 at the base of the anther.
        profile=1.+x;
    }
    return Surface(cast?frame.light.apply(float4(q,1.)):frame.camera.apply(float4(q,1.)),q,norm,float4(profile,head,2.,seed));
}
[shader("vertex")]
Surface pin(uint v:SV_VertexID,uint i:SV_InstanceID){return stamen(v,i,false);}
[shader("vertex")]
float4 pinSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{return stamen(v,i,true).clip;}

float hash(float2 p){
    var q=frac(p.xyx*float3(.1031,.1030,.0973));
    q+=dot(q,q.yzx+33.33);
    return frac((q.x+q.y)*q.z);
}
[shader("fragment")]
float4 shade(Surface o):SV_Target{
    let x=o.data.x;
    let u=o.data.y;
    let k=o.data.z;
    let seed=o.data.w;
    let eye=normalize(frame.eye.xyz-o.p);
    let L=frame.sun.xyz;
    let n=normalize(o.n);
    let normal=dot(n,eye)<0.?-n:n;
    let sun=visibility(o.p,dot(n,L)<0.?-n:n);
    let light=dot(normal,L);
    let rim=pow(1.-saturate(dot(normal,eye)),3.);
    let shine=pow(saturate(dot(normal,normalize(eye+L))),36.);
    var c=float3(0.);
    if(k>1.5){
        let amber=float3(1.,.22+.39*seed,.044);
        let shaft=lerp(float3(.18,.014,.03),amber,x*x)*(.29+sun*1.45*abs(light));
        let age=frame.motion.x-openingTime(seed);
        let emptied=smoothstep(0.,.70,age);
        let d=abs(x-1.);
        let seam=exp(-43.*d*d);
        let lip=exp(-75.*(d-.24)*(d-.24));
        let dust=1.-.20*emptied+.28*lip;
        let skin=amber*(.44+.72*seed+sun*(.26+.95*abs(light))+.21*rim)
            *(.71+.29*sin(u))*dust;
        let core=lerp(float3(1.35,.57,.075),float3(.27,.047,.008),emptied);
        let sac=lerp(skin,core*(.66+.34*sun),seam*(.53+.36*emptied));
        c=lerp(shaft,sac,smoothstep(0.,.32,u))+sun*shine*.74;
    }else{
        let v=x*(1.-.14*cos(5.*u))+.023*sin(7.*u+seed*5.+3.*x);
        let veins=pow(.5+.5*cos(63.*v),10.)+.45*pow(.5+.5*cos(211.*v),6.);
        let silk=.85+.15*sin(327.*v+sin(71.*v));
        let edge=smoothstep(.92,1.,abs(x))+.8*smoothstep(.94,1.,u);
        let mid=exp(-abs(x)*48.);
        let green=float3(.009,.145,.132)*(.55+u);
        let rose=lerp(float3(.23,.002,.042),float3(1.21,.038,.068),u);
        let lip=lerp(rose,float3(1.65,.50,.24),smoothstep(.72,1.22,u+.17*k));
        let base=lerp(green,lip,smoothstep(.04,.33,k+.14*seed));
        let branches=pow(.5+.5*cos(80.*(u-.49*abs(v)+.17*v*v)),12.);
        let cell=float2(v*12.,u*34.);
        let fleck=length(frac(cell)-.5);
        let freckles=(1.-smoothstep(.045,.27,fleck))*step(.61,hash(floor(cell)+seed))
            *smoothstep(.28,.55,u)*(1.-smoothstep(.58,.86,u))*step(.3,k);
        let pigment=base*(silk+.22*veins+.38*mid+.19*branches)*(1.-.91*freckles);
        c=pigment*(.065+.10*u+.15*max(0.,normal.y)+sun*(.08+1.23*abs(light)));
        c+=pigment*float3(2.,.59,.16)*exp(-1.65*length(o.p-Y*1.48));
        c+=float3(.28,.58,.74)*(.17*rim+sun*shine*.6);
        c+=(edge+.11*veins)*lerp(float3(.09,.55,.38),float3(1.,.46,.15),step(.1,k))*(.32+sun*.88);
    }
    return float4(c,o.clip.w);
}
struct Screen{float4 clip:SV_Position;float2 ndc:TEXCOORD0;}
[shader("vertex")]
Screen cover(uint v:SV_VertexID){
    let p=float2(float((v<<1u)&2u),float(v&2u))*2.-1.;
#ifdef WORLD_DEPTH
    // Preserve clear depth for the unbounded sky.
    return Screen(float4(p,1.,1.),p);
#else
    return Screen(float4(p,.9999999,1.),p);
#endif
}
[shader("fragment")]
float4 night(Screen o):SV_Target{
    let q=frame.inverseCamera.apply(float4(o.ndc,.5,1.));
    let d=normalize(q.xyz/q.w-frame.eye.xyz);
    let p=d.xz/(1.25-d.y);
    var c=float3(.001,.005,.012)+float3(.009,.076,.099)*smoothstep(-1.,.45,d.y);
    for(int i=0;i<4;i++){
        let st=p*(4.+float(i)*5.)+float(i)*33.;
        let cell=floor(st);
        let at=frac(st)-.2-.6*float2(hash(cell),hash(cell+31.));
        let b=length(at);
        let l=pow(hash(cell+73.),8.);
        c+=float3(.012,.084,.082)*l*(1.-smoothstep(.08,.33,b));
    }
    let haze=pow(saturate(dot(d,normalize(float3(-1.,-.64,.23)))),8.);
    c+=float3(.005,.065,.093)*haze;
    return float4(c,0.);
}
// Same grains, new destinations. Sample a pair of lobes in local wing
// coordinates. The root is a hinge, so foreshortening follows the observer.
float3 flight(float t){
    let lift=smoothstep(16.,24.,t);
    return float3(-.22-5.*lift,3.85+1.5*lift+.15*sin(t*3.),.42*sin(t*1.53));
}
float3 moth(float3 r,float3 s,float t,out float3 colour,out float size){
    let side=r.x<.5?-1.:1.;
    let fore=s.z<.58;
    let u=sqrt(s.y);
    let v=r.z*2.-1.;
    let chord=pow(sin(PI*u),.62);
    var span=u*(fore?2.28:1.48);
    var along=fore?.19+u*1.38+v*chord*.73:-.08-u*.64+v*chord*.78;
    if(!fore){along-=1.07*exp(-115.*(u-.79)*(u-.79))*pow(saturate(-v),3.);}
    let eye=length(float2(u-.73,v*.24+.03));
    let band=cos(23.*u+v*v*2.);
    let vein=pow(.5+.5*cos(v*23.+3.*u),8.);
    let rim=step(.93,abs(v))+step(.955,u);
    colour=lerp(float3(.028,.52,.64),float3(.25,3.,2.7),s.x);
    size=.56+vein*.41+.21*band;
    if(band>.86 || rim>0.){colour=float3(3.8,1.48,.22);size=.85;}
    if(eye<.114){size=eye<.073?.09:1.;colour=float3(5.,2.4,.55);}
    if(eye<.031){size=1.;colour=float3(.5,4.,4.);}
    if(r.y<.08){
        span=.062*v*sin(u*PI);
        along=1.43*u-.86;
        if(r.y<.022){span=.42*u*u;along=.49+.78*u;}
        colour=float3(4.,2.3,.76);
        size=.85;
    }
    let flap=.37+.55*sin(t*5.6-2.6*smoothstep(21.,24.,t)-.65*u+.36*along);
    let bank=.16*sin(t*1.9);
    let yaw=.23*sin(t*1.54);
    let axis=radial(yaw);
    return flight(t)-axis*along+cross(Y,axis)*(side*span*cos(flap+side*bank))
        +Y*(span*sin(flap+side*bank)+.22*along+.05*r.y);
}
// Circle radius in fractions of image height. Both paths use the same pull.
float focusRadius(float reciprocal,float t){
    let center=Y*(1.55+.25*smoothstep(6.,12.,t));
    let plane=length(frame.eye.xyz-center)-.96*(1.-smoothstep(2.,8.,t));
    let coc=min(1.,abs(reciprocal-1./max(.2,plane))*19.);
    return coc*.005*(1.-smoothstep(14.,17.,t));
}
struct Dust{float4 clip:SV_Position;float2 uv:TEXCOORD0;float4 tint:TEXCOORD1;}
[shader("vertex")]
Dust grain(uint v:SV_VertexID,uint i:SV_InstanceID){
    static const float2 corners[]={float2(-1.,-1.),float2(1.,-1.),float2(-1.,1.),float2(-1.,1.),float2(1.,-1.),float2(1.,1.)};
    let s=random3(float(i)+82.);
    let r=random3(float(i)+4371.);
    let t=frame.motion.x;
    let pinId=float(i%PINS);
    let release=openingTime(random3(pinId).x)+.70*s.x;
    let age=max(0.,t-release);
    let a=6.28*s.y;
    // A released grain no longer follows its swaying parent.
    let base=filament(pinId,1.,release);
    let dir=normalize(base-filament(pinId,.99,release));
    var p=base+dir*.12;
    p+=age*(radial(a+age*.37)*(.34+r.z*.78)+Y*(.17+.63*r.x));
    var strength=smoothstep(0.,.43,age)*(1.-smoothstep(3.,7.,age));
    if(i<1300u){
        p=(s-.5)*17.+.39*radial(a+t*.47)+Y*.12*t;
        strength=.11+.08*sin(a+t);
    }
    var colour=float3(6.,2.8,.48)*(.5+r.y);
    var size=.011+.027*r.y*r.y;
    if(i>=3200u){
        let gather=smoothstep(13.8+.9*r.z,16.9+.8*s.x,t);
        var tint:float3;
        var scale:float;
        let dest=moth(r,s,t,tint,scale);
        p=lerp(p,dest,gather);
        strength=lerp(.31*strength,.89,gather);
        colour=lerp(colour,tint,gather);
        size=lerp(size,.062*scale,gather);
        // The last scales to come loose hang in the wake of the wings.
        if(i>14900u){
            let lag=max(t-16.9-4.8*s.z,0.);
            let tau=min(lag,2.4);
            let tail=moth(r,s,t-tau,tint,scale)+tau*(radial(a+tau)*.64-Y*.64);
            p=lerp(p,tail,gather);
            strength*=1.-smoothstep(.1,2.4,lag);
        }
    }
    var q=frame.camera.apply(float4(p,1.));
    let uv=corners[v];
    var radius=size*sqrt(strength);
#ifdef WORLD_DEPTH
    // Approximate a disc blur by adding its per-axis variance to the
    // Gaussian. Amplitude falls with the area ratio to preserve flux.
    let blur=2.*q.w*focusRadius(1./max(q.w,1e-5),t);
    let area=radius*radius;
    let spread=area+1.95*blur*blur;
    strength*=area/max(spread,1e-12);
    radius=sqrt(spread);
#endif
    q.xy+=uv*float2(frame.motion.z/frame.motion.w,1.)*radius;
    return Dust(q,uv,float4(colour,strength));
}
[shader("fragment")]
float4 glow(Dust o):SV_Target{
    let a=exp(-3.9*dot(o.uv,o.uv))*o.tint.w;
    return float4(o.tint.rgb*a,a);
}
#ifdef WORLD_DEPTH
[[vk::binding(1,1)]] Texture2D<float2> axial;
[shader("fragment")]
float4 focusedGlow(Dust o):SV_Target{
    // Fragment position w is reciprocal clip w. Reject occluded light
    // against the closest opaque sample, including thin filament edges.
    if(o.clip.w<axial[int2(o.clip.xy)].x) discard;
    let a=exp(-3.9*dot(o.uv,o.uv))*o.tint.w;
    return float4(o.tint.rgb*a,a);
}
#endif
[[vk::binding(0,1)]] Texture2D<float4> source;
[shader("fragment")]
float4 focus(Screen o):SV_Target{
    let at=int2(o.clip.xy);
    let c=source[at];
    let t=frame.motion.x;
#ifdef WORLD_DEPTH
    let centerDepth=axial[at].y;
#else
    let centerDepth=c.w;
#endif
    let radius=focusRadius(centerDepth,t)/frame.motion.w;
    if(t>=17.) return float4(c.rgb,1.);
    var sum=c.rgb;
    var total=1.;
    uint width,height;
    source.GetDimensions(width,height);
    for(int i=0;i<28;i++){
        let a=float(i)*2.39996;
        let dp=float2(cos(a),sin(a))*radius*sqrt((float(i)+.5)/28.);
        let tap=clamp(at+int2(round(dp)),int2(0),int2(width,height)-1);
        let sample=source[tap];
#ifdef WORLD_DEPTH
        let tapDepth=axial[tap].y;
#else
        let tapDepth=sample.w;
#endif
        let weight=1.-smoothstep(.005,.035,abs(tapDepth-centerDepth));
        sum+=sample.rgb*weight;
        total+=weight;
    }
    return float4(sum/total,1.);
}
