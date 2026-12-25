#include "water.slang"

// Light-emitting and glassy things, drawn over the resolved water. They
// carry their own extinction and fade against the depth kept in alpha.
[[vk::binding(0,2)]] Texture2D<float4> behind;
struct Medusa { float4 at; float4 lean; float4 tint; } // position, bell radius; axis, phase; colour, seed
[[vk::binding(1,2)]] StructuredBuffer<Medusa> medusae;
[[vk::binding(2,2)]] StructuredBuffer<float4> thread; // position, metres from the crown
[[vk::binding(3,2)]] ConstantBuffer<float4> colony;   // points, metres per point, length, metres where the spiral starts

// Narrow-band emitters lose less than broad daylight does. Keep some of the
// warm end alive at the distances this film looks across.
static const float3 GLOW_EXTINCTION=float3(.115,.056,.036);
struct Soft {
    float4 clip:SV_Position;
    float2 uv:TEXCOORD0;
    float4 color:TEXCOORD1; // radiance, occlusion
    float4 data:TEXCOORD2;  // kind-specific
}
[shader("vertex")] ScreenPoint cover(uint id:SV_VertexID) { return fullscreen(id,.5); }
[shader("fragment")] float4 carry(ScreenPoint s):SV_Target { return behind.Load(int3(int2(s.clip.xy),0)); }

float soften(float4 clip,float depth) {
    float a=behind.Load(int3(int2(clip.xy),0)).a;
    float w=1./clip.w;
    return a<-.0004 ? saturate((-1./a-w)/depth+.5) : 1.;
}
float focalScale() { return length(float3(frame.camera.x.y,frame.camera.y.y,frame.camera.z.y))*.5/frame.motion.w; }
static const Soft NOTHING={float4(0.,0.,-1.,1.),float2(0.),float4(0.),float4(0.)};

struct Bokeh { float2 half; float gain; float w; float4 clip; float blur; }
// Grow a disc by the circle of confusion and hold its energy.
Bokeh disc(float3 p,float radius) {
    Bokeh b;
    b.clip=frame.camera.apply(float4(p,1.));
    b.w=max(b.clip.w,.01);
    float f=focalScale();
    float sharp=radius/b.w*f;
    float blur=water.focus.y*f*abs(1./b.w-1./water.focus.x);
    float r=sqrt(sharp*sharp+blur*blur+.55);
    b.gain=sharp*sharp/(r*r);
    b.blur=saturate(blur/max(r,.01));
    b.half=r*frame.motion.zw*2.;
    return b;
}
float2 corner(uint id) {
    uint c=id%6u;
    return float2(c==1u||c==2u||c==4u ? 1. : -1.,c==2u||c==4u||c==5u ? 1. : -1.);
}

// ---- marine snow and plankton in a box that wraps around the lens ----
[shader("vertex")]
Soft snow(uint id:SV_VertexID,uint k:SV_InstanceID) {
    const float box=15.;
    float3 h=hash3(k),g=hash3(k+65537u);
    if(h.x>water.deep.y*1.01) return NOTHING;
    float t=water.clock.x;
    float3 drift=float3(.05*t+.06*sin(t*.31+g.x*TAU),-.045*t*(.4+g.y)+.03*sin(t*.5+g.z*TAU),.03*t+.06*cos(t*.27+g.y*TAU));
    float3 cell=float3(g.z,h.y,h.z)*box+drift-frame.eye.xyz;
    float3 off=cell-box*floor(cell/box)-.5*box;
    float3 p=frame.eye.xyz+off;
    float range=length(off);
    if(p.y>-.06||range<.16) return NOTHING;
    float size=lerp(.0006,.0030,g.x*g.x*g.x);
    Bokeh b=disc(p,size);
    float fade=(1.-smoothstep(box*.34,box*.5,max(max(abs(off.x),abs(off.y)),abs(off.z))))*smoothstep(.16,.45,range);
    float3 ray=off/range;
    float toward=saturate(dot(ray,frame.sun.xyz));
    float3 light=waterRadiance(-ray,p.y)*.55+waterRadiance(float3(0.,1.,0.),p.y)*.30;
    if(water.clock.w>.001) light+=sunAt(p.y)*causticLight(p,2.)*visibility(p,float3(0.))*(.10+.9*pow(toward,5.));
    light+=lampLight(p,ray,1.)*.55;
    float3 c=light*float3(.95,.97,.90)*.85;
    // Dinoflagellates answer each other's flashes in passing fronts.
    float beat=sin(t*(.6+1.7*g.y)+TAU*h.y+2.2*sin(p.x*.35+t*.4)+1.8*sin(p.z*.31-t*.33));
    float spark=pow(saturate(beat),24.)*step(.55,h.z);
    c+=lerp(float3(.06,.55,1.),float3(.15,1.,.72),step(.8,g.z))*spark*water.deep.x*(1.+5.*g.x);
    Soft s;
    s.uv=corner(id);
    s.clip=b.clip; s.clip.xy+=s.uv*b.half*b.clip.w;
    s.color=float4(c*exp(-water.extinction.xyz*range),.65)*b.gain*fade;
    s.data=float4(b.blur,.05,0.,0.);
    return s;
}
[shader("fragment")]
float4 mote(Soft s):SV_Target {
    float r=length(s.uv);
    if(r>1.) discard;
    float point=exp(-3.2*r*r)*(1.-r*r)*2.6;
    // Out of focus: a flat disc with a slightly brighter rim.
    float plate=(1.-smoothstep(.86,1.,r))*(.82+.45*smoothstep(.55,.93,r));
    return s.color*lerp(point,plate,smoothstep(.5,.95,s.data.x))*soften(s.clip,s.data.y);
}

// ---- the plunge, and one whale's breath ----
[shader("vertex")]
Soft bubble(uint id:SV_VertexID,uint k:SV_InstanceID) {
    float3 h=hash3(k+301u),g=hash3(k+90001u);
    float t=water.clock.x;
    float3 p; float size; float fade=1.;
    if(k<2600u) {
        float age=t-water.burst.w-h.x*h.x*1.1;
        if(age<=0.||age>9.) return NOTHING;
        size=lerp(.0011,.017,pow(g.x,7.));
        float rise=.17+.19*sqrt(size/.012);
        float a=TAU*h.y;
        float spread=.10+1.25*sqrt(g.y);
        float down=1.9*g.z*(1.-exp(-2.6*age));
        p=water.burst.xyz+float3(cos(a)*spread,-down+rise*age-.15,sin(a)*spread+.75*h.z);
        p.xz+=float2(sin(age*7.+h.z*TAU),cos(age*6.3+g.z*TAU))*(.012+size*.9)*min(age,1.);
        p.xz+=.16*float2(sin(p.y*2.1+t),cos(p.y*1.7-t*.8));
        fade=1.-smoothstep(5.5,9.,age);
    } else {
        if(water.vent.w<=0.) return NOTHING;
        // Bursts of breath leave together and spread as they climb.
        float life=17.;
        float seat=float((k-2600u)%5u)+h.x*h.x*.42;
        float age=fmod(t+life-seat*life/5.,life);
        size=lerp(.004,.034,pow(g.x,3.));
        p=water.vent.xyz+float3(0.,age*(.42+.35*sqrt(size/.03)),0.);
        float cone=.05+.10*age;
        p.x+=cone*(g.y-.5)*1.6+.10*sin(p.y*1.1+t*.9)+.02*sin(age*8.+TAU*h.y);
        p.z+=cone*(g.z-.5)*1.6+.10*cos(p.y*.9-t*.7)+.02*cos(age*7.+TAU*h.z);
        fade=water.vent.w*smoothstep(0.,.25,age)*(1.-smoothstep(12.,17.,age));
    }
    if(p.y>waveHeight(p.xz)-size) return NOTHING;
    float range=distance(p,frame.eye.xyz);
    Bokeh b=disc(p,size);
    if(b.clip.w<.05) return NOTHING;
    Soft s;
    s.uv=corner(id);
    s.uv.y*=lerp(1.,.8,smoothstep(.004,.02,size)); // large bubbles flatten
    s.clip=b.clip; s.clip.xy+=s.uv*b.half*b.clip.w;
    s.color=float4(p,fade*smoothstep(.05,.22,b.clip.w));
    s.data=float4(b.blur,size,b.gain,range);
    return s;
}
[shader("fragment")]
float4 pearl(Soft s):SV_Target {
    float r2=dot(s.uv,s.uv);
    if(r2>1.) discard;
    float3 ray=viewRay(float2(s.clip.x*frame.motion.z*2.-1.,1.-s.clip.y*frame.motion.w*2.));
    float3 right=normalize(cross(float3(0.,1.,0.),ray)),up=cross(ray,right);
    float z=sqrt(1.-r2);
    float3 n=right*s.uv.x+up*s.uv.y-ray*z;
    // Beyond the critical angle an air bubble is a perfect mirror.
    float c=z;
    float total=smoothstep(.70,.62,c);
    float3 r=reflect(ray,n);
    float fresnel=lerp(.03+.97*pow(1.-c,4.),1.,total);
    float3 y=s.color.xyz;
    float3 sky=waterRadiance(r,y.y);
    if(r.y>.66) sky+=airRadiance(r,2.)*downwelling(y.y,water.attenuation)*.55;
    float3 sun=sunAt(y.y)*(pow(saturate(dot(r,frame.sun.xyz)),90.)*26.+pow(saturate(dot(refract(ray,n,1.),-frame.sun.xyz)),6.)*.05);
    float3 color=(sky*1.5+sun)*fresnel;
    float body=fresnel*(1.-smoothstep(.93,1.,sqrt(r2)));
    float soft=lerp(1.,.6,s.data.x);
    float gain=s.color.w*s.data.z*soften(s.clip,.03);
    return float4(color*exp(-water.extinction.xyz*s.data.w)*body*soft,body*.85)*gain;
}

// ---- medusae ----
float contraction(float t) { float x=frac(t); return x<.28 ? smoothstep(0.,.28,x) : exp(-(x-.28)*4.2)*(1.-smoothstep(.85,1.,x)); }
void frameOf(float3 axis,out float3 x,out float3 z) {
    x=normalize(cross(axis,float3(.13,.02,1.))); z=cross(x,axis);
}
float3 bellPoint(float a,float v,float c,float seed) {
    float th=v*1.92;
    float r=sin(min(th,1.72)+max(th-1.72,0.)*.2)*(1.+.12*(1.-c)*v-.24*c*v*v);
    float lobe=smoothstep(.72,1.,v);
    r*=1.+.045*lobe*cos(a*16.);
    float y=(.70+.20*c)*cos(th)-.05*lobe*cos(a*16.)-.03*sin(a*3.+seed*9.)*v;
    return float3(r*cos(a),y,r*sin(a));
}
float3 medusaCentre(Medusa m,out float c) {
    float t=water.clock.x*(.33+.12*m.tint.w)+m.lean.w;
    c=contraction(t);
    float bob=(floor(t)+smoothstep(.05,.7,frac(t)))*.34*m.at.w;
    float3 p=m.at.xyz+m.lean.xyz*(bob-.34*m.at.w*8.);
    return p+.25*m.at.w*float3(sin(t*.7+m.tint.w*20.),0.,cos(t*.55+m.tint.w*13.));
}
static const uint BELL_AROUND=72u,BELL_DOWN=22u;
struct Bell { float4 clip:SV_Position; float3 p:TEXCOORD0; float3 n:TEXCOORD1; float4 where:TEXCOORD2; float4 tint:TEXCOORD3; }
[shader("vertex")]
Bell bell(uint id:SV_VertexID,uint k:SV_InstanceID) {
    Medusa m=medusae[k];
    uint quad=id/6u,q=id%6u;
    uint i=quad%BELL_AROUND+(q==1u||q==2u||q==4u ? 1u : 0u),j=quad/BELL_AROUND+(q==2u||q==4u||q==5u ? 1u : 0u);
    float a=TAU*float(i)/float(BELL_AROUND),v=float(j)/float(BELL_DOWN);
    float c;
    float3 centre=medusaCentre(m,c);
    float3 x,z; frameOf(m.lean.xyz,x,z);
    float3 l=bellPoint(a,v,c,m.tint.w);
    float3 da=bellPoint(a+.02,v,c,m.tint.w)-bellPoint(a-.02,v,c,m.tint.w);
    float3 dv=bellPoint(a,v+.02,c,m.tint.w)-bellPoint(a,max(v-.02,0.),c,m.tint.w);
    float3 n=v<.03 ? float3(0.,1.,0.) : normalize(cross(dv,da));
    Bell b;
    b.p=centre+m.at.w*(x*l.x+m.lean.xyz*l.y+z*l.z);
    b.n=x*n.x+m.lean.xyz*n.y+z*n.z;
    b.where=float4(a,v,c,m.lean.w);
    b.tint=m.tint;
    b.clip=frame.camera.apply(float4(b.p,1.));
    return b;
}
[shader("fragment")]
float4 veil(Bell b):SV_Target {
    float3 d=frame.eye.xyz-b.p;
    float range=length(d);
    float nv=abs(dot(normalize(b.n),d/range));
    float a=b.where.x,v=b.where.y,c=b.where.z;
    float t=water.clock.x;
    float px=fwidth(a*16.)+.001;
    float rim=pow(1.-nv,2.4);
    float hide=smoothstep(0.,.16,nv); // antialias the grazing silhouette
    float canal=pow(.5+.5*cos(a*16.),18.)*smoothstep(.22,.5,v)*(1.-smoothstep(.2,1.4,px));
    float branch=pow(.5+.5*cos(a*48.+4.*sin(v*21.)),10.)*smoothstep(.55,.9,v)*(1.-smoothstep(.2,.8,px));
    float4 horseshoe=float4(cos(a*2.),sin(a*2.),0.,0.);
    float gonad=exp(-pow((v-.30-.055*abs(horseshoe.x))/.055,2.))*(.35+.65*abs(horseshoe.x));
    float margin=smoothstep(.93,.985,v);
    float bead=pow(.5+.5*cos(a*32.),8.);
    // A travelling alarm: one lit arc chasing itself round the margin.
    float arc=pow(.5+.5*cos(a-t*2.7-b.where.w*3.),14.)*smoothstep(.55,1.,v);
    float3 tint=b.tint.rgb;
    float3 warm=float3(1.,.36,.20);
    float3 e=tint*(.055+.62*rim+.32*canal+.16*branch)*(.65+.5*c);
    e+=lerp(tint,warm,.72)*gonad*1.15;
    e+=lerp(tint,float3(.7,1.,1.),.5)*(margin*(.35+2.*bead)+arc*(1.6+2.6*canal));
    float3 ambient=waterRadiance(normalize(b.n),b.p.y)*(.05+.35*rim);
    float3 color=(e*water.deep.z+ambient)*exp(-GLOW_EXTINCTION*range);
    float fade=hide*soften(b.clip,.05)*smoothstep(.15,.6,range);
    return float4(color,.10+.25*rim)*fade;
}
static const uint STRANDS=22u,LINKS=30u;
struct Ribbon { float3 p; float half; float4 color; float along; };
Soft ribbon(Ribbon a,float3 tangent,float side) {
    // Face the lens. Never thinner than a pixel; dim instead.
    float3 d=frame.eye.xyz-a.p;
    float4 c=frame.camera.apply(float4(a.p,1.));
    float w=max(c.w,.05);
    float unit=w/focalScale();
    float wide=max(a.half,unit*.75);
    float3 across=normalize(cross(tangent,d)+.00001);
    Soft s;
    s.clip=frame.camera.apply(float4(a.p+across*wide*side,1.));
    s.uv=float2(side,a.along);
    float range=length(d);
    s.color=float4(a.color.rgb*exp(-GLOW_EXTINCTION*range),a.color.a)*(a.half/wide)*smoothstep(.12,.5,range);
    s.data=float4(0.,.05,0.,0.);
    return s;
}
float3 strandPoint(Medusa m,float3 centre,float3 x,float3 z,float c,uint n,float u) {
    bool arm=n>=18u;
    float a=TAU*(arm ? float(n-18u)/4.+.12 : float(n)/18.+.02*sin(float(n)*5.));
    float r=arm ? .16 : .93*(1.-.22*c);
    float3 h=hash3(n*31u+uint(m.tint.w*977.));
    float len=arm ? 2.1+.5*h.x : 3.6+3.4*h.x;
    float t=water.clock.x;
    float lag=t*.9-u*3.4+h.y*TAU;
    float sway=u*(.25+.55*u);
    float2 o=float2(cos(a),sin(a))*(r*(1.+.25*u*(1.-u)-(arm ? -.4*u : .35*u)))
        +sway*float2(sin(lag)+.4*sin(lag*2.3+1.),cos(lag*.83+h.z*4.)+.4*cos(lag*1.9));
    float y=(arm ? .10 : -.30+.06*c)-len*u*(1.+.06*c);
    return centre+m.at.w*(x*o.x+m.lean.xyz*y+z*o.y);
}
[shader("vertex")]
Soft strand(uint id:SV_VertexID,uint k:SV_InstanceID) {
    Medusa m=medusae[k/STRANDS];
    uint n=k%STRANDS,q=id%6u;
    uint link=id/6u+(q==1u||q==2u||q==4u ? 1u : 0u);
    float side=q==2u||q==4u||q==5u ? 1. : -1.;
    float u=float(link)/float(LINKS);
    float c; float3 centre=medusaCentre(m,c);
    float3 x,z; frameOf(m.lean.xyz,x,z);
    float3 p=strandPoint(m,centre,x,z,c,n,u);
    float3 dp=strandPoint(m,centre,x,z,c,n,u+.02)-strandPoint(m,centre,x,z,c,n,u-.02);
    bool arm=n>=18u;
    Ribbon r;
    r.p=p; r.along=u;
    r.half=m.at.w*(arm ? .095*(1.-.75*u)*(1.+.45*sin(u*46.+float(n))) : .0075*(1.-.6*u));
    float run=pow(saturate(.5+.5*sin(u*9.-water.clock.x*3.1+float(n)*1.7)),9.);
    float3 tint=lerp(m.tint.rgb,arm ? float3(1.,.42,.32) : float3(.45,.9,1.),arm ? .45 : .25);
    r.color=float4(tint*(arm ? .26 : 1.1)*(.35+1.7*run)*(1.-.75*u)*water.deep.z,arm ? .16 : .1);
    return ribbon(r,normalize(dp),side);
}
[shader("fragment")]
float4 filament(Soft s):SV_Target {
    float x=1.-s.uv.x*s.uv.x;
    return s.color*x*soften(s.clip,s.data.y);
}

// ---- the siphonophore: a thread of cloned bodies hung with tentacles ----
float3 threadAt(float s) {
    float i=clamp(s/colony.y,0.,colony.x-1.001);
    uint a=uint(i);
    float3 p=lerp(thread[a].xyz,thread[a+1u].xyz,i-float(a));
    float t=water.clock.x;
    return p+float3(.10*sin(s*.31+t*.35),.13*sin(s*.23-t*.27),.10*cos(s*.27+t*.31));
}
float signal(float s) {
    // Waves of light leave the free end and wind into the coil.
    float d=frac((water.deep.w*8.5-s)/46.)*46.;
    return exp(-d*.42)*smoothstep(0.,.35,d)+1.15*exp(-pow((d-1.)*1.6,2.));
}
float3 threadColor(float s,float h) {
    float3 ice=lerp(float3(.06,.30,1.),float3(.16,.80,.95),h);
    float inner=saturate((s-colony.w)/(colony.z-colony.w));
    // Blue rim, violet middle, ember core.
    float3 c=lerp(ice,float3(.62,.26,1.),smoothstep(.15,.75,inner)*.8);
    return lerp(c,float3(3.4,.95,.24),smoothstep(.55,.95,inner));
}
[shader("vertex")]
Soft stem(uint id:SV_VertexID) {
    uint q=id%6u,link=id/6u+(q==1u||q==2u||q==4u ? 1u : 0u);
    float s=float(link)*.05;
    Ribbon r;
    r.p=threadAt(s); r.half=.0085; r.along=s;
    r.color=float4(threadColor(s,.4)*(.9+7.5*signal(s))*water.spiral.w,.25);
    return ribbon(r,normalize(threadAt(s+.05)-threadAt(s-.05)),q==2u||q==4u||q==5u ? 1. : -1.);
}
[shader("vertex")]
Soft zooid(uint id:SV_VertexID,uint k:SV_InstanceID) {
    float s=(float(k)+.5)*.036;
    if(s>colony.z) return NOTHING;
    float3 h=hash3(k+5003u);
    float3 dir=normalize(threadAt(s+.05)-threadAt(s-.05));
    float3 x=normalize(cross(dir,float3(.1,1.,.2))),y=cross(x,dir);
    float a=float(k)*2.39996+h.x*.7;
    float3 p=threadAt(s)+(x*cos(a)+y*sin(a))*(.022+.030*h.y);
    bool polyp=k%7u==3u;
    Bokeh b=disc(p,polyp ? .012 : lerp(.016,.034,h.z));
    if(b.clip.w<.06) return NOTHING;
    float range=distance(p,frame.eye.xyz);
    float3 c=polyp ? float3(1.,.30,.10)*2.6 : threadColor(s,h.y)*.95;
    c*=(.42+5.2*signal(s))*water.spiral.w;
    Soft o;
    o.uv=corner(id);
    o.clip=b.clip; o.clip.xy+=o.uv*b.half*b.clip.w;
    o.color=float4(c*exp(-GLOW_EXTINCTION*range),polyp ? .3 : .12)*b.gain*smoothstep(.06,.4,b.clip.w);
    o.data=float4(b.blur,.05,polyp ? 1. : 0.,h.x);
    return o;
}
[shader("fragment")]
float4 clone(Soft s):SV_Target {
    float r=length(s.uv);
    if(r>1.) discard;
    // Nectophores are clear bells: a bright skin and a small lit nucleus.
    float skin=smoothstep(.42,.86,r)*(1.-smoothstep(.86,1.,r))*1.5+.10*(1.-r*r)+.9*exp(-26.*dot(s.uv-float2(.12,.2),s.uv-float2(.12,.2)));
    float solid=exp(-3.*r*r)*(1.-r*r)*2.2;
    float shape=lerp(skin,solid,max(s.data.z,smoothstep(.35,.8,s.data.x)));
    return s.color*shape*soften(s.clip,s.data.y);
}
static const uint DROPS=26u;
float3 lurePoint(float s,float3 h,float u) {
    float t=water.clock.x;
    float len=lerp(.7,2.9,h.x*h.x);
    float3 root=threadAt(s);
    float lag=t*.55-u*2.6+s*.55;
    return root+float3(.34*u*u*sin(lag+h.y*2.),-len*(u-.10*u*u),.34*u*u*cos(lag*.8+h.z*2.));
}
[shader("vertex")]
Soft lure(uint id:SV_VertexID,uint k:SV_InstanceID) {
    float s=(float(k)+.5)*.085;
    if(s>colony.z) return NOTHING;
    float3 h=hash3(k+70001u);
    uint q=id%6u,link=id/6u+(q==1u||q==2u||q==4u ? 1u : 0u);
    float u=float(link)/float(DROPS);
    float3 p=lurePoint(s,h,u);
    Ribbon r;
    r.p=p; r.half=.0021; r.along=u;
    float bead=pow(saturate(.5+.5*sin(u*70.+h.y*6.)),6.);
    float run=signal(s-u*1.4);
    float3 tint=lerp(threadColor(s,h.z),float3(1.,.34,.16),.55*bead);
    r.color=float4(tint*(1.5+2.4*bead)*(.40+4.2*run)*(1.-.8*u)*water.spiral.w,.05);
    return ribbon(r,normalize(lurePoint(s,h,u+.02)-lurePoint(s,h,u-.02)),q==2u||q==4u||q==5u ? 1. : -1.);
}

// ---- plankton drawn to the coil, the last stars of the descent ----
[shader("vertex")]
Soft star(uint id:SV_VertexID,uint k:SV_InstanceID) {
    float3 h=hash3(k+400009u),g=hash3(k+800011u);
    float t=water.clock.x;
    float r=1.+21.*pow(h.x,.78);
    float a=TAU*h.y+t*.05/(1.+.12*r);
    // Denser along the arm that the thread draws.
    float arm=cos(a-r*TAU/1.32);
    a-=.55*sin(a-r*TAU/1.32)*(1.-smoothstep(6.,11.,r));
    float thick=.5+.09*r;
    float3 p=water.spiral.xyz+float3(r*cos(a),(g.x+g.y+hash3(k).x-1.5)*thick*1.5,r*sin(a));
    float range=distance(p,frame.eye.xyz);
    float magnitude=pow(g.z,9.);
    float twinkle=.35+.65*pow(.5+.5*sin(t*(.7+2.4*g.y)+TAU*h.z),3.);
    float sweep=signal(colony.z-(r/8.)*(colony.z-colony.w)*(r/8.));
    Bokeh b=disc(p,lerp(.0022,.0085,magnitude));
    if(b.clip.w<.1) return NOTHING;
    float3 c=lerp(float3(.10,.42,1.),float3(.35,.95,1.),h.z);
    c=lerp(c,float3(1.3,.55,.25),max(step(.90,g.x),1.-smoothstep(1.5,5.,r)*.95-.05));
    c*=(8.+60.*magnitude)*twinkle*(1.+1.4*sweep)*water.spiral.w*smoothstep(1.5,4.5,range);
    Soft s;
    s.uv=corner(id);
    s.clip=b.clip; s.clip.xy+=s.uv*b.half*b.clip.w;
    s.color=float4(c*exp(-GLOW_EXTINCTION*range*.7),0.)*b.gain;
    s.data=float4(b.blur,.05,0.,0.);
    return s;
}
