#include "../../../crates/world/src/shaders/lens.slang"
#include "../../../crates/world/src/shaders/sunlight.slang"

static const float RIM=9.;
static const float LEDGE=-7.;
static const float3 FIRE=float3(1.,.30,.055);
static const float3 HOT=float3(1.,.70,.32);
static const float3 FAIRY=float3(.10,1.,.30);
static const float3 SAFFRON=float3(.92,.41,.02);
static const float3 WOAD=float3(.07,.32,.80);
static const float3 MOON=float3(.50,.66,1.);
static const float3 MIST=float3(.011,.021,.033);
// Layers of the small pictures.
static const float PIG=0.,PIG_N=1.,SPEAR=5.,STONEWORK=6.,GRASS=7.;

struct Placed { float3 at; float yaw; float size; uint stare,called,seed; float2 step; float2 spare; }
struct Lamp { float3 at; float reach; float3 colour; float spare; }
struct Emitter {
    float3 at; float born;
    float3 dir; uint kind;
    float3 colour; float size;
    float spread,speed,life,again;
}
[[vk::binding(0,1)]] StructuredBuffer<Placed> crowd;
[[vk::binding(1,1)]] StructuredBuffer<Transform> bones;
[[vk::binding(2,1)]] StructuredBuffer<Lamp> lamps;
[[vk::binding(3,1)]] StructuredBuffer<float4> holes; // xyz, radius
[[vk::binding(4,1)]] StructuredBuffer<Emitter> emitters;
[[vk::binding(5,1)]] Texture2DArray<float4> large;
[[vk::binding(6,1)]] Texture2DArray<float4> small;
[[vk::binding(7,1)]] SamplerState repeat;
[[vk::binding(0,2)]] Texture2D<float4> plate;
[[vk::binding(1,2)]] Texture2D<float4> halo;
[[vk::binding(2,2)]] SamplerState smooth;

struct Screen { float4 clip:SV_Position; float2 ndc:TEXCOORD0; }
[shader("vertex")]
Screen cover(uint v:SV_VertexID) {
    let p=float2(float((v<<1u)&2u),float(v&2u))*2.-1.;
    return Screen(float4(p,1.,1.),p);
}
float3 ray(float2 ndc) {
    let q=frame.inverseCamera.apply(float4(ndc,1.,1.));
    return normalize(q.xyz-frame.eye.xyz*q.w);
}
float luma(float3 c) { return dot(c,float3(.3,.59,.11)); }
uint mixed(uint n) {
    n=(n^(n>>16))*0x45d9f3bu; n=(n^(n>>16))*0x45d9f3bu;
    return n^(n>>16);
}
float unit(inout uint n) { n=mixed(n+0x9e3779b9u); return float(n>>8)/16777216.; }
float grain(float3 q) {
    let i=int3(floor(q)); var f=frac(q); f=f*f*(3.-2.*f);
    float r[8];
    [ForceUnroll] for(int k=0;k<8;k++) {
        let c=i+int3(k&1,(k>>1)&1,k>>2);
        r[k]=float(mixed(uint(c.x)*73856093u^uint(c.y)*19349663u^uint(c.z)*83492791u)>>8)/16777216.;
    }
    let a=lerp(float4(r[0],r[2],r[4],r[6]),float4(r[1],r[3],r[5],r[7]),f.x);
    let b=lerp(a.xz,a.yw,f.y);
    return lerp(b.x,b.y,f.z);
}
float cloud(float3 q) { return .5*grain(q)+.27*grain(q*2.1+7.)+.15*grain(q*4.3+3.)+.08*grain(q*8.7); }

float3 heaven(float3 d) {
    let up=saturate(d.y);
    return lerp(float3(.026,.050,.062),float3(.0035,.007,.019),smoothstep(0.,.34,up))
        +float3(.030,.010,.004)*exp(-11.*up);
}
[shader("fragment")]
float4 sky(Screen o):SV_Target {
    let d=ray(o.ndc);
    var c=heaven(d);
    if(d.y>-.02) {
        let q=d*170.; let i=floor(q);
        var n=mixed(uint(int(i.x))*73856093u^uint(int(i.y))*19349663u^uint(int(i.z))*83492791u);
        let star=unit(n);
        c+=step(.985,star)*smoothstep(.42,.05,length(frac(q)-.5))*(.12+.7*unit(n))*(.7+.3*sin(frame.motion.x*3.+star*900.));
        let m=normalize(float3(-.27,.105,.96));
        let face=dot(d,m);
        let disc=smoothstep(.99835,.99850,face);
        c=lerp(c,float3(1.,.93,.74)*(.45+1.1*cloud(d*38.)),disc);
        c+=lerp(MOON,float3(1.,.85,.6),.4)*(.16*pow(saturate(face),220.)+.045*pow(saturate(face),14.));
        let w=d.xz/(d.y+.16);
        let k=smoothstep(.44,.78,cloud(float3(w*1.1+frame.motion.x*.012,frame.motion.x*.01)));
        let lit=.35+1.6*pow(saturate(face),6.);
        c=lerp(c,float3(.016,.026,.042)*lit+float3(.020,.007,.003)*exp(-5.*d.y),k*.88*(1.-.6*disc));
        // Two lines of hills.
        let round=atan2(d.x,d.z);
        let ridge=.012+.055*cloud(float3(round*2.6,4.,1.)); let front=.004+.030*cloud(float3(round*6.,9.,1.));
        c=lerp(c,lerp(MIST,c,.35),smoothstep(ridge+.0018,ridge,d.y));
        c=lerp(c,MIST*.55,smoothstep(front+.0018,front,d.y));
    }
    return float4(c,0.);
}

// Light. The moon casts shadows, the pit burns from below, and lamps are
// whatever is alight this frame.
struct Skin { float3 p,n,colour; float metal,gloss; float3 glow; }
float below(float y) { return lerp(.35,1.7,smoothstep(0.,-26.,y)); }
float3 shine(Skin s) {
    let to=frame.eye.xyz-s.p;
    let v=normalize(to);
    var n=s.n; n=dot(n,v)<0.?normalize(n-v*dot(n,v)*1.02):n;
    let deep=saturate(-s.p.y*.45);
    let moon=saturate(dot(n,frame.sun.xyz))*visibility(s.p,n)*(1.-deep);
    let matte=s.colour*(1.-.75*s.metal);
    let mirror=lerp(float3(.035),s.colour,s.metal);
    let up=.5+.5*n.y;
    var c=matte*(moon*MOON*.62+lerp(float3(.018,.015,.022),float3(.034,.050,.085),up)*(1.-.6*deep));
    // The pit.
    let r=length(s.p.xz);
    let inside=smoothstep(RIM+.5,RIM-.4,r);
    let hot=inside*(s.p.y<-.35?below(s.p.y):.35*smoothstep(2.6,-.35,s.p.y));
    c+=matte*FIRE*hot*(.22+.95*saturate(-n.y*.85+.15));
    let bounce=reflect(-v,n);
    c+=mirror*(heaven(bounce)*2.2+FIRE*hot*1.3*saturate(-bounce.y));
    let tight=lerp(9.,70.,s.gloss);
    c+=mirror*MOON*moon*pow(saturate(dot(bounce,frame.sun.xyz)),tight)*(1.+tight*.1);
    [loop] for(int i=0;i<14;i++) {
        let l=lamps[i];
        if(l.reach<=0.) break;
        let d=l.at-s.p; let far=length(d);
        let e=saturate(1.-far/(l.reach*2.2));
        if(e<=0.) continue;
        let a=d/max(far,.05);
        let fall=e*e/(1.+far*far*3.2/l.reach);
        c+=l.colour*fall*(matte*saturate(dot(n,a)*.8+.2)
            +mirror*pow(saturate(dot(bounce,a)),tight*.6)*(1.+tight*.07));
    }
    // A cold edge keeps black shapes apart at night.
    let edge=pow(1.-saturate(dot(n,v)),3.5);
    c+=edge*MOON*(.05+.10*up)*(1.-deep)*(.4+luma(s.colour));
    return c+s.glow;
}
float4 seen(float3 p,float3 c) {
    let far=length(frame.eye.xyz-p);
    let out=smoothstep(12.,34.,length(p.xz));
    c=lerp(c,MIST+float3(.010,.006,.004),saturate(out*.95));
    return float4(c,1./max(far,.05));
}

// Plain solids. The top byte picks what they are made of.
struct V { float3 p:POSITION; uint colour:COLOR; }
struct Surface {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    nointerpolation float4 ink:TEXCOORD1;
}
float3 pigment(uint word) {
    let c=float3(float((word>>16)&255u),float((word>>8)&255u),float(word&255u))/255.;
    return c*c;
}
[shader("vertex")]
Surface place(V v) {
    return Surface(frame.camera.apply(float4(v.p,1.)),v.p,float4(pigment(v.colour),float(v.colour>>24)));
}
[shader("vertex")]
float4 placeSun(V v):SV_Position { return frame.light.apply(float4(v.p,1.)); }

float3 embers(float2 q,float t) {
    let a=cloud(float3(q*.55,t*.35)); let b=cloud(float3(q*1.6+a*2.,t*.6+9.));
    let within=smoothstep(2.9,.3,frame.eye.y);
    return lerp(float3(1.,.20,.028)*lerp(.8,.45,within),float3(1.,.46,.12)*lerp(1.2,2.4,within),smoothstep(.40,.74,b));
}
[shader("fragment")]
float4 solid(Surface o):SV_Target {
    let kind=int(o.ink.w+.5);
    let p=o.p;
    var n=normalize(cross(ddx(p),ddy(p))+float3(1e-8,0.,0.));
    let v=normalize(frame.eye.xyz-p);
    n*=dot(n,v)<0.?-1.:1.;
    let round=atan2(p.x,p.z);
    let wall=float3(round*RIM*2./(6.2831853*RIM)*4.5,-p.y*.155,STONEWORK);
    let turf=float3(p.xz*.19,GRASS);
    // Both are read here because sampling may not sit in a branch.
    let gx=float2(round,0.);
    let seam=ddx(p.xz); let seamY=ddy(p.xz);
    let r2=max(dot(p.xz,p.xz),.01);
    let k=9./6.2831853;
    let dx=float2(k*(p.z*seam.x-p.x*seam.y)/r2,-.155*ddx(p.y));
    let dy=float2(k*(p.z*seamY.x-p.x*seamY.y)/r2,-.155*ddy(p.y));
    let st=float2(round*k,-p.y*.155);
    let stone=small.SampleGrad(repeat,float3(st,STONEWORK),dx,dy);
    let stoneX=small.SampleGrad(repeat,float3(st+float2(.004,0.),STONEWORK),dx,dy).a;
    let stoneY=small.SampleGrad(repeat,float3(st+float2(0.,.004),STONEWORK),dx,dy).a;
    let grass=small.Sample(repeat,turf);
    let patch=small.Sample(repeat,float3(turf.yx*.37+.3,GRASS));
    var s=Skin(p,n,o.ink.rgb,0.,.2,float3(0.));
    if(kind==1) return seen(p,o.ink.rgb*2.2);
    if(kind==2) {
        let radial=-float3(p.x,0.,p.z)/max(length(p.xz),.1);
        let along=float3(-radial.z,0.,radial.x);
        s.n=normalize(radial+(along*(stoneX-stone.a)+float3(0.,-1.,0.)*(stoneY-stone.a))*2.4);
        s.colour=stone.rgb*1.5+.01;
        let depth=smoothstep(.2,-27.,p.y-min(frame.eye.y+1.,0.));
        // Brightness means thin ground, so the pit must glow from any angle.
        // From inside, the wall goes dark and burns through its cracks instead.
        let within=smoothstep(2.9,.3,frame.eye.y);
        var heat=lerp(float3(1.,.21,.028)*.95,float3(1.,.30,.05)*1.05,depth);
        heat*=lerp(1.,lerp(.10,1.1,depth*depth),within);
        let crack=smoothstep(.42,.05,stone.a);
        let flow=.72+.55*cloud(float3(round*5.,p.y*.35-frame.motion.x*1.6,frame.motion.x*.3));
        s.glow=heat*flow*(.16+stone.a*stone.a*1.25+crack*(.35+1.1*depth))*lerp(1.,.62,within)
            +within*crack*FIRE*flow*(.25+.9*depth);
        // Every four metres a ring of pig-light, so falling has a speed.
        let ring=abs(frac(p.y*.25+.5)-.5)*4.;
        let tick=step(.35,frac(round*24.));
        s.glow+=FAIRY*smoothstep(.09,.0,ring)*tick*.9*smoothstep(-1.5,-3.,p.y);
    } else if(kind==3) {
        let worn=smoothstep(11.6,9.2,length(p.xz));
        var c=lerp(luma(grass.rgb),grass.rgb,.38)*float3(.36,.40,.34)*(.5+patch.a);
        c=lerp(c,float3(.10,.072,.052)*(.5+patch.a),worn*.8*smoothstep(.25,.7,patch.a+.2));
        s.colour=c*.8;
        s.n=normalize(n+float3(ddx(grass.a),0.,ddy(grass.a))*.8);
    } else if(kind==4) {
        return seen(p,embers(p.xz,frame.motion.x));
    } else if(kind==5) {
        s.metal=.8; s.gloss=.4;
        s.glow=FIRE*saturate((p.y-1.05)*4.)*.5;
    }
    return seen(p,shine(s));
}

// Forged models.
struct M {
    float3 p:POSITION; float4 n:NORMAL; float2 uv:TEXCOORD0; float4 c:COLOR;
    uint4 j:BLENDINDICES; float4 w:BLENDWEIGHT;
}
struct Model {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    float3 n:TEXCOORD1;
    float2 uv:TEXCOORD2;
    float3 c:TEXCOORD3;
    float3 own:TEXCOORD4; // on the model, unturned
    nointerpolation uint who:TEXCOORD5;
}
float3 turned(float3 p,float yaw) {
    let s=sin(yaw); let c=cos(yaw);
    return float3(p.x*c+p.z*s,p.y,-p.x*s+p.z*c);
}
struct Bent { float3 p,n; }
// Keep the same landmarks on all three meshes, including the sun pass.
Bent walk(float3 p,float3 n,Placed g) {
    let time=frame.motion.x;
    let build=float(g.seed&255u)/127.5-1.;
    let fold=float((g.seed>>16)&255u)/255.;
    let offset=float(g.seed>>24)/256.;
    let alert=g.stare==1u||g.stare==2u;
    let side=sign(p.x);
    let front=p.z>-.10;
    let leg=1.-smoothstep(.035,.205,p.y);
    let joint=smoothstep(.035,.125,p.y)*(1.-smoothstep(.125,.205,p.y));
    let ear=smoothstep(.565,.725,p.y)*smoothstep(.055,.155,abs(p.x))*smoothstep(.06,.16,p.z);
    let neck=smoothstep(.10,.30,p.z)*(1.-leg);

    // A turn changes the projected ground coordinate abruptly. Use duel
    // time for the cycle and speed for reach. Diagonal pairs share a beat.
    let gait=saturate(g.step.y);
    let cycle=time*(2.2-.16*build)+offset;
    let phase=frac(cycle+((p.x>0.)==front?0.:.5));
    let swing=saturate((phase-.56)/.44);
    let lift=4.*swing*(1.-swing);
    let reach=.5-saturate(phase/.56)+smoothstep(0.,1.,swing);
    let beat=sin(cycle*6.2831853);
    let breath=sin(time*2.6+offset*6.2831853);

    // Broad, low shoulders or a rangier back, with similar ground coverage.
    let scale=float3(1.+.13*build,1.-.065*build,1.-.06*build);
    // Preserve the disc of the nose across the lower polygon counts.
    let muzzle=smoothstep(.36,.49,p.z);
    p.x*=1.+.23*muzzle;
    p.z+=.054*muzzle;
    p*=scale;
    n/=scale;
    p.z+=gait*(leg*.30*reach+joint*(front?.046:-.043)*lift);
    p.y+=leg*.075*lift*gait;
    p.x+=(1.-leg)*.014*beat*gait;
    p.y+=(1.-leg)*(.016*(beat*beat-.5)*gait+.007*breath);

    let flick=sin(time*5.+offset*6.2831853+side);
    let droop=ear*(alert?.12:.85*fold+.15+.09*flick);
    p.x+=side*(.044*droop-.026*ear);
    p.y+=.025*ear-.087*droop;
    p.z-=.038*droop;

    let look=alert?.42:.10*sin(time*.7+offset*6.2831853);
    let a=look*neck;
    let pivot=float3(0.,.44,.12)*scale;
    let q=p-pivot;
    let s=sin(a); let c=cos(a);
    p=pivot+float3(q.x,q.y*c+q.z*s,q.z*c-q.y*s);
    n=float3(n.x,n.y*c+n.z*s,n.z*c-n.y*s);
    Bent b; b.p=g.at+g.size*turned(p,g.yaw); b.n=turned(n,g.yaw); return b;
}
[shader("vertex")]
Model herd(M v,uint i:SV_InstanceID) {
    let b=walk(v.p,v.n.xyz,crowd[i]);
    return Model(frame.camera.apply(float4(b.p,1.)),b.p,b.n,v.uv,v.c.rgb,v.p,i);
}
[shader("vertex")]
float4 herdSun(M v,uint i:SV_InstanceID):SV_Position {
    return frame.light.apply(float4(walk(v.p,v.n.xyz,crowd[i]).p,1.));
}
[shader("fragment")]
float4 pigs(Model o):SV_Target {
    let g=crowd[o.who];
    let hide=small.Sample(repeat,float3(o.uv,PIG)).rgb;
    let code=small.Sample(repeat,float3(o.uv,PIG_N)).rgb;
    let near=g.spare.x;
    var n=normalize(o.n);
    // The picture loader treats every colour as sRGB. Undo that for normals.
    let own=select(code<=.0031308,code*12.92,1.055*pow(max(code,1e-5),1./2.4)-.055)*2.-1.;
    n=normalize(lerp(n,turned(normalize(own),g.yaw),near));
    // The far meshes average fur and crest, which comes out paler.
    let c=lerp(o.c*float3(.56,.52,.50),hide,near);
    let vary=.6+.8*float((g.seed>>8)&255u)/255.;
    let snout=smoothstep(.405,.484,o.own.z);
    let nostril=float2(abs(o.own.x)-.033,o.own.y-.426)*float2(1.,.76);
    let pore=snout*smoothstep(.021,.009,length(nostril));
    let ear=smoothstep(.569,.708,o.own.y)*smoothstep(.065,.142,abs(o.own.x));
    let belt=smoothstep(.115,.045,abs(o.own.z-.09+.18*o.own.x))*float((g.seed&7u)==1u);
    let fur=c*float3(.15,.111,.094)*vary+float3(.089,.061,.034)*belt;
    let pink=float3(.53,.16,.118);
    var s=Skin(o.p,n,lerp(fur,pink,snout+.48*ear)*(1.-.96*pore),0.,.16+.32*snout,float3(0.));
    let side=(g.stare==1u||g.called==1u)?SAFFRON:WOAD;
    let e=length(float3(abs(o.own.x),o.own.yz)-float3(.118,.535,.262));
    let eye=smoothstep(.052,.030,e);
    // Quiet eyes are nearly shut. A count opens every eye at once.
    let gaze=g.stare==0u?float3(.05,.026,.012):(g.stare==3u?float3(1.,.40,.06)*2.:side*6.+.4);
    let through=saturate(dot(-n,frame.sun.xyz));
    s.glow=gaze*eye+pink*(ear*(.048+.13*through)+.12*snout*(1.-pore));
    // Phosphorescent guard hairs pick out the wave of backs lifting.
    let rim=pow(1.-saturate(dot(n,normalize(frame.eye.xyz-o.p))),2.);
    let win=g.spare.y<0.?WOAD:SAFFRON;
    s.glow+=win*abs(g.spare.y)*smoothstep(.25,.49,o.own.y)*(.07+rim*.86)*vary;
    if(g.called!=0u) {
        let vein=smoothstep(.055,.0,abs(grain(o.own*float3(9.,8.,7.)+float(g.seed&31u))-.5));
        s.glow+=lerp(FAIRY,side,.55)*(rim*.75+vein*1.5+.05);
    } else if(g.stare==1u||g.stare==2u) s.glow+=side*rim*.45;
    return seen(o.p,shine(s));
}

Bent posed(M v,uint i) {
    let b=i*16u;
    float3 p=0.; float3 n=0.;
    if(i<2u) {
        [ForceUnroll] for(int k=0;k<4;k++) {
            let m=bones[b+v.j[k]];
            p+=v.w[k]*m.apply(float4(v.p,1.)).xyz;
            n+=v.w[k]*m.apply(float4(v.n.xyz,0.)).xyz;
        }
    } else {
        let m=bones[32u+i-2u];
        p=m.apply(float4(v.p,1.)).xyz; n=m.apply(float4(v.n.xyz,0.)).xyz;
    }
    Bent r; r.p=p; r.n=normalize(n); return r;
}
[shader("vertex")]
Model body(M v,uint i:SV_InstanceID) {
    let b=posed(v,i);
    return Model(frame.camera.apply(float4(b.p,1.)),b.p,b.n,v.uv,v.c.rgb,v.p,i);
}
[shader("vertex")]
float4 bodySun(M v,uint i:SV_InstanceID):SV_Position { return frame.light.apply(float4(posed(v,i).p,1.)); }
[shader("fragment")]
float4 dressed(Model o):SV_Target {
    let cloth=large.Sample(repeat,float3(o.uv,float(o.who&1u)));
    let arms=small.Sample(repeat,float3(o.uv,SPEAR));
    let spear=o.who>=2u;
    let t=spear?arms:cloth;
    let metal=smoothstep(.35,.75,t.a);
    // The forge bleached the boar crest and mantle. Put the red-brown back.
    let top=max(t.r,max(t.g,t.b)); let low=min(t.r,min(t.g,t.b));
    let bristle=(o.who==0u?1.:0.)*(1.-metal)*smoothstep(.60,.66,o.own.y)*smoothstep(.42,.22,(top-low)/max(top,.01));
    let dye=lerp(t.rgb,luma(t.rgb)*float3(.21,.050,.016),bristle);
    let v=normalize(frame.eye.xyz-o.p);
    let n=normalize(o.n);
    var s=Skin(o.p,n,dye*lerp(1.25,1.5,metal),metal,lerp(.15,.75,metal),float3(0.));
    let side=(o.who&1u)==0u?SAFFRON:WOAD;
    let owned=spear?((o.who&1u)==0u?SAFFRON:WOAD):side;
    // Each figure carries a little of its own colour, so it reads at any size.
    let rim=pow(1.-saturate(dot(n,v)),2.6);
    s.glow=owned*rim*(spear?.4:.10)+dye*(1.-metal)*.05;
    if(spear) s.glow+=owned*smoothstep(.27,.42,o.own.z)*1.1*(.7+.3*sin(frame.motion.x*9.));
    return seen(o.p,shine(s));
}

// Standing stones and kerbs. `stare` is the picture, `called` who lit the carving.
Bent stood(float3 p,float3 n,Placed g) {
    p.x+=p.y*g.step.x; p.z+=p.y*g.step.y;
    Bent b; b.p=g.at+g.size*turned(p,g.yaw); b.n=turned(n,g.yaw); return b;
}
[shader("vertex")]
Model stand(M v,uint i:SV_InstanceID) {
    let b=stood(v.p,v.n.xyz,crowd[i]);
    return Model(frame.camera.apply(float4(b.p,1.)),b.p,b.n,v.uv,v.c.rgb,v.p,i);
}
[shader("vertex")]
float4 standSun(M v,uint i:SV_InstanceID):SV_Position { return frame.light.apply(float4(stood(v.p,v.n.xyz,crowd[i]).p,1.)); }
[shader("fragment")]
float4 stones(Model o):SV_Target {
    let g=crowd[o.who];
    let t=small.Sample(repeat,float3(o.uv,float(g.stare))).rgb;
    var s=Skin(o.p,normalize(o.n),t*.62,0.,.2,float3(0.));
    // A groove is darker than the stone around it. Lichen and moss specks are finer than that.
    let line=luma(small.SampleBias(repeat,float3(o.uv,float(g.stare)),1.6).rgb);
    let round=luma(small.SampleBias(repeat,float3(o.uv,float(g.stare)),4.6).rgb);
    let cut=smoothstep(.22,.55,1.-line/max(round,.004));
    let pulse=.75+.25*sin(frame.motion.x*2.4+o.own.y*7.);
    if(g.called==1u) s.glow=SAFFRON*cut*4.5*pulse;
    else if(g.called==2u) s.glow=WOAD*cut*6.*pulse;
    else s.glow=FAIRY*cut*.03*pulse;
    return seen(o.p,shine(s));
}

// Grass needs no buffers: nine corners a blade, placed by its number.
struct Blade { float4 clip:SV_Position; float3 p:TEXCOORD0; float3 n:TEXCOORD1; float high:TEXCOORD2; }
[shader("vertex")]
Blade grow(uint v:SV_VertexID,uint i:SV_InstanceID) {
    var r=mixed(i*747796405u+11u);
    let a=unit(r)*6.2831853;
    let far=10.05+8.5*pow(unit(r),1.5);
    let c=float3(sin(a),0.,cos(a));
    let clump=grain(float3(c.xz*far*.9,2.));
    let tall=(.14+.42*unit(r))*smoothstep(.22,.62,clump)*(.55+.09*(far-9.));
    let ground=far<13.?lerp(.45,.3,(far-9.65)/3.35):(far<15.?lerp(.3,1.5,(far-13.)*.5):lerp(1.5,0.,(far-15.)*.5));
    let turn=unit(r)*6.2831853;
    let across=float3(cos(turn),0.,sin(turn));
    let lean=float3(unit(r)-.5,0.,unit(r)-.5)*.7;
    static const float2 shape[9]={float2(-1.,0.),float2(1.,0.),float2(-.7,.5),float2(-.7,.5),float2(1.,0.),float2(.7,.5),float2(-.7,.5),float2(.7,.5),float2(0.,1.)};
    let q=shape[v];
    let wind=.16*sin(frame.motion.x*1.7+c.x*far*.6)+.07*sin(frame.motion.x*4.1+float(i&63u));
    let p=c*far+float3(0.,ground-.03,0.)+across*q.x*.018*(1.+far*.05)
        +float3(0.,q.y*tall,0.)+(lean+float3(wind,0.,wind*.6))*q.y*q.y*tall;
    return Blade(frame.camera.apply(float4(p,1.)),p,normalize(float3(-c.x*.5,1.,-c.z*.5)+lean),q.y);
}
[shader("fragment")]
float4 blades(Blade o):SV_Target {
    let c=lerp(float3(.008,.011,.008),float3(.075,.082,.048),o.high);
    var s=Skin(o.p,normalize(o.n),c,0.,.3,float3(0.));
    return seen(o.p,shine(s));
}

// Everything that burns. Each corner works out its own particle from the clock.
struct Spark {
    float4 clip:SV_Position;
    float2 st:TEXCOORD0; // -1 to 1
    float3 p:TEXCOORD1;
    nointerpolation float4 colour:TEXCOORD2; // w: opacity
    nointerpolation float4 data:TEXCOORD3; // kind, age, first frame, second frame
    nointerpolation float4 more:TEXCOORD4; // mix, lod, soft, mirror
}
// Fire quads cover only the middle of a frame, where the gas is.
static const float CROP=.76;
float3 dragged(float3 v,float t) { return v*(1.-exp(-1.5*t))/1.5-float3(0.,3.6*t*t,0.); }
[shader("vertex")]
Spark burn(uint corner:SV_VertexID,uint word:COLOR) {
    static const float2 square[6]={float2(-1.,-1.),float2(1.,-1.),float2(-1.,1.),float2(-1.,1.),float2(1.,-1.),float2(1.,1.)};
    let q=square[corner];
    let e=emitters[word>>12];
    let k=word&4095u;
    let now=frame.motion.x;
    var r=mixed(k*2654435761u^asuint(e.born)^(asuint(e.at.x)*31u)^(asuint(e.at.z)*17u));
    var age=0.;
    if(e.again>0.) {
        if(e.kind>=7u||e.kind==5u) {
            let turns=now/e.life+(e.kind==5u?e.spread*.37:unit(r));
            // A new seed each life, so a loop never repeats itself.
            r=mixed(k*2654435761u^uint(int(floor(turns)))*97u^(asuint(e.at.x)*31u));
            age=frac(turns)*e.life;
        }
    } else {
        let late=e.kind==3u?.22:(e.kind==4u?.10:(e.kind>=7u?.10:0.));
        age=now-e.born-unit(r)*late*e.life;
    }
    let t=age/e.life;
    Spark o;
    o.clip=float4(2.,2.,2.,1.); o.st=q; o.p=0.; o.colour=0.; o.data=float4(float(e.kind),t,0.,0.); o.more=float4(0.,0.,.3,1.);
    if(age<0.||t>=1.) return o;
    let a=unit(r)*6.2831853;
    let disc=float3(cos(a),0.,sin(a))*sqrt(unit(r))*e.spread;
    let h=unit(r); let g=unit(r);
    let eye=frame.eye.xyz;
    var p=e.at; var along=float3(0.,1.,0.); var wide=e.size; var tall=e.size;
    var colour=e.colour; var opacity=0.;
    if(e.kind<=2u) {
        // Flat on the backs of the pigs.
        let far=e.kind==0u?e.size*(1.-pow(1.-t,3.)):e.size*1.3;
        p+=float3(q.x,0.,q.y)*far;
        o.data.z=e.speed; o.data.w=e.dir.y; o.more.z=.35;
        o.p=p; o.colour=float4(colour,0.); o.clip=frame.camera.apply(float4(p,1.));
        return o;
    }
    if(e.kind==6u) {
        along=e.dir; let mid=e.at+e.dir*(q.y*.5+.5);
        let across=normalize(cross(along,eye-mid)+float3(1e-5,0.,0.));
        p=mid+across*q.x*e.size*3.;
        o.p=p; o.colour=float4(colour*(1.-t),0.); o.data.z=length(e.dir); o.more.z=.12;
        o.clip=frame.camera.apply(float4(p,1.));
        return o;
    }
    float3 v=0.;
    if(e.kind==7u||e.kind==10u) {
        let ball=normalize(float3(unit(r),unit(r),unit(r))*2.-1.+1e-4);
        let rim=e.kind==10u;
        let radial=float3(cos(a),0.,sin(a));
        let push=normalize(e.dir+ball*.62+(rim?radial*.92:disc*.22));
        v=push*e.speed*(.25+.95*h*h)+e.dir*(length(e.dir)>1.1?e.speed:0.);
        p+=(rim?radial*e.spread*(.72+.28*g):disc)+dragged(v,age);
        v=v*exp(-1.5*age)-float3(0.,7.2*age,0.);
        colour*=lerp(1.,.15,t)*(1.-t*t)*(.6+.8*g);
        wide=e.size*(1.-.5*t)*(.6+.8*g); tall=max(wide,length(v)*.017);
    } else if(e.kind==8u) {
        let rise=e.speed*(.45+.9*h)*age;
        let sway=float3(sin(age*2.3+a*3.),0.,cos(age*1.9+g*9.))*.22*age;
        p+=disc+float3(0.,rise,0.)+sway;
        v=float3(sway.x*.8,e.speed*(.45+.9*h),sway.z*.8);
        colour*=smoothstep(0.,.08,t)*(1.-t)*(.45+.55*sin(age*17.*(.5+g)+g*40.)*.8+.3)*(.4+1.2*g);
        wide=e.size*(.5+.8*g); tall=max(wide,length(v)*.012);
    } else if(e.kind==9u) {
        let spin=a+(4.2*e.speed*age)*(h>.5?1.:-1.);
        let radius=e.spread*(.35+.75*g)*(1.-.62*t);
        let rise=e.dir.y*(t*.75+.25*t*t)*(.4+.75*h);
        p+=float3(cos(spin)*radius,rise+.1,sin(spin)*radius);
        v=float3(-sin(spin),e.dir.y/e.life*.35,cos(spin));
        colour*=smoothstep(0.,.1,t)*smoothstep(1.,.45,t)*(.4+g);
        wide=e.size*(.35+.6*g)*(1.-.5*t); tall=wide*6.5;
    }
    if(e.kind>=7u) {
        let toward=normalize(eye-p);
        let axis=normalize(v-toward*dot(v,toward)+float3(0.,1e-4,0.));
        let across=normalize(cross(axis,toward));
        // Never thinner than a pixel: dim it instead.
        let pixel=length(eye-p)*frame.motion.w*.85;
        let grow=max(1.,pixel/max(wide,1e-4));
        colour/=grow; wide*=grow; tall=max(tall,wide);
        p+=across*q.x*wide+axis*q.y*tall;
        o.more.z=.08;
    } else {
        let toward=normalize(eye-p);
        let right=normalize(cross(float3(0.,1.,0.),toward));
        let high=normalize(cross(toward,right));
        var size=e.size;
        if(e.kind==3u) {
            size*=(.75+.6*h)*(.65+.9*t);
            p+=disc+float3(0.,e.speed*age*(.5+.7*g)+size*.18,0.);
            o.data.z=lerp(22.,50.,t); o.data.w=o.data.z;
            opacity=.62*smoothstep(0.,.18,t)*(1.-t);
            // Lit once, from the middle.
            float3 lit=MOON*.10+FIRE*.10;
            [loop] for(int i=0;i<14;i++) {
                let l=lamps[i]; if(l.reach<=0.) break;
                let far=length(l.at-p); let w=saturate(1.-far/(l.reach*2.2));
                lit+=l.colour*w*w/(1.+far*far*2./l.reach)*.35;
            }
            colour*=lit*3.;
        } else if(e.kind==4u) {
            size*=1.5+.9*h;
            p+=disc+float3(0.,e.speed*age*.5+size*.36,0.);
            o.data.z=1.+t*36.; o.data.w=min(o.data.z+1.,63.); o.more.x=frac(o.data.z);
            opacity=.92*(1.-t); colour*=(1.-.4*t);
        } else {
            size*=1.;
            p+=float3(0.,size*.42,0.);
            o.data.z=24.+t*39.; o.data.w=o.data.z-39.; o.more.x=smoothstep(.72,1.,t);
            opacity=.35;
        }
        // Whoever is inside a blast still has to see the rings, so fire thins near the lens.
        if(e.kind==4u) { let thin=lerp(.12,1.,smoothstep(4.5,10.5,length(eye-p))); colour*=thin; opacity*=thin; }
        o.more.w=g>.5?1.:-1.;
        o.more.y=clamp(log2(256.*length(eye-p)*frame.motion.w/max(size,.01)*1.2),0.,3.);
        o.st*=CROP;
        p+=(right*q.x+high*q.y)*size*.5*CROP;
        o.more.z=.5;
    }
    o.p=p; o.colour=float4(colour,opacity); o.clip=frame.camera.apply(float4(p,1.));
    return o;
}
float2 cell(float2 st,float at,float mirror) {
    let n=floor(clamp(at,0.,63.));
    let uv=clamp(float2(st.x*mirror,-st.y)*.5+.5,.02,.98);

    return (float2(fmod(n,8.),floor(n/8.))+uv)/8.;
}
[shader("fragment")]
float4 glow(Spark o):SV_Target {
    let kind=int(o.data.x+.5);
    let far=length(o.p-frame.eye.xyz);
    let back=plate[int2(o.clip.xy)].a;
    let room=(back>0.?1./back:1e4)-far;
    let soft=saturate(room/o.more.z)*saturate((far-1.6)*.6);
    if(soft<=0.) discard;
    let t=o.data.y;
    let r=length(o.st);
    if(kind>=7) {
        let d=saturate(1.-r); return float4(o.colour.rgb*d*d*soft*1.6,0.);
    }
    if(kind==0) {
        let edge=smoothstep(1.,.96,r)*smoothstep(.76,.97,r);
        let rag=.55+.9*grain(float3(o.st*7.,t*5.));
        return float4(o.colour.rgb*edge*edge*rag*pow(1.-t,1.6)*soft,0.);
    }
    if(kind==1) {
        // Thirteen places, filled as the count climbs.
        let time=o.data.w;
        let q=r*1.3;
        let turn=atan2(o.st.y,o.st.x)/6.2831853+time*.045;
        let n=frac(turn+1.)*13.; let slot=floor(n); let x=(frac(n)-.5)*q*.483;
        let lit=slot<o.data.z?1.:.12;
        let stroke=smoothstep(.040,.016,abs(x+(q-1.)*.22))*smoothstep(.17,.13,abs(q-.98));
        let line=smoothstep(.030,.010,abs(q-1.19))+.6*smoothstep(.02,.006,abs(q-.78));
        let sweep=pow(frac(turn-time*.9),5.);
        let haze=.045*smoothstep(1.2,.3,q)*grain(float3(o.st*5.,time*2.));
        let flame=.7+.6*grain(float3(o.st*14.,time*6.));
        return float4(o.colour.rgb*((stroke*lit*2.+line*(.55+1.6*sweep))*flame+haze)*soft,0.);
    }
    if(kind==2) {
        let q=r*1.3; let d=abs(q-1.);
        return float4(o.colour.rgb*(smoothstep(.055,.018,d)+.25*smoothstep(.25,0.,d))*(.75+.4*grain(float3(o.st*9.,frame.motion.x*5.)))*soft,0.);
    }
    if(kind==6) {
        let y=(o.st.y*.5+.5)*o.data.z;
        let wave=.32*sin(y*7.-frame.motion.x*24.)*sin(y*2.3+frame.motion.x*9.);
        let d=abs(o.st.x-wave); let e=abs(o.st.x+wave);
        return float4(o.colour.rgb*(smoothstep(.16,.02,d)+.5*smoothstep(.13,.02,e)+.16*smoothstep(1.,0.,abs(o.st.x)))*soft,0.);
    }
    let layer=kind==5?3.:2.;
    let a=large.SampleLevel(repeat,float3(cell(o.st,o.data.z,o.more.w),layer),o.more.y);
    let b=large.SampleLevel(repeat,float3(cell(o.st,o.data.w,o.more.w),layer),o.more.y);
    let border=smoothstep(CROP,CROP*.8,max(abs(o.st.x),abs(o.st.y)));
    let f=lerp(a,b,o.more.x)*border;
    if(kind==3) return float4(o.colour.rgb,1.)*saturate(f.a*1.7)*o.colour.w*soft;
    // Break up the hot middle, where the frames are all one white.
    let churn=cloud(float3(o.st*3.2+o.more.w*7.,t*4.+o.colour.r));
    let heat=saturate(f.r*1.05)*(kind==5?.45+.55*churn:smoothstep(.34,1.12,f.r*.35+churn));
    // Cooler flame loses its green and blue first.
    let bright=max(o.colour.r,max(o.colour.g,o.colour.b));
    let tint=pow(o.colour.rgb/bright,float3(1.6-.9*heat*heat));
    return float4(tint*bright*heat*(.10+1.1*heat*heat)*soft,saturate(f.a*1.7)*o.colour.w*soft);
}

// Light held in the air: columns over broken ground, haze in the shaft, and
// moonlit mist on the bank.
[shader("fragment")]
float4 air(Screen o):SV_Target {
    let c=plate[int2(o.clip.xy)];
    let d=ray(o.ndc);
    let eye=frame.eye.xyz;
    let end=c.a>0.?1./c.a:60.;
    float3 add=0.;
    let flat=max(length(d.xz),.02);
    [loop] for(int i=0;i<16;i++) {
        let h=holes[i];
        if(h.w<=0.) break;
        let to=h.xyz-eye;
        let at=clamp(dot(to.xz,d.xz)/(flat*flat),0.,end);
        let q=eye+d*at-h.xyz;
        let high=max(q.y,0.);
        let wide=h.w*(.85+.10*high);
        let off=length(q.xz)/wide;
        let way=q.xz/max(length(q.xz),.05)*1.8;
        let streak=.45+1.1*grain(float3(way.x+h.x,high*.35-frame.motion.x*1.3,way.y+h.z));
        let run=min(2.*wide/flat,2.5*wide+2.);
        add+=lerp(HOT,FIRE,saturate(high*.5))*exp(-off*off*2.2)*exp(-high*.75)*streak*run
            *smoothstep(-1.5,.0,q.y+1.)*.085*min(h.w,1.6);
    }
    // Inside the pit the air itself burns, more with depth.
    let mid=eye+d*min(end*.5,14.);
    let in_pit=smoothstep(-.4,-3.,min(eye.y,mid.y+1.))*smoothstep(RIM+.5,RIM-1.,length(mid.xz));
    add+=in_pit*FIRE*.011*min(end,26.)*smoothstep(2.,-24.,mid.y)*(.6+.8*cloud(float3(mid.xz*.4,mid.y*.3-frame.motion.x*.9)));
    // Low mist outside the ring.
    let out=smoothstep(9.5,17.,length((eye+d*min(end,40.)).xz))*(1.-smoothstep(.0,.14,d.y));
    let bank=out*(1.-exp(-min(end,60.)*.018))*(.5+.8*cloud(float3((eye+d*min(end,30.)).xz*.13+frame.motion.x*.05,1.)));
    return float4(c.rgb*(1.-.5*bank)+float3(.016,.026,.037)*bank+add,c.a);
}

// Halo: halve six times, then add back up.
[shader("fragment")]
float4 shrink(Screen o):SV_Target {
    uint w,h; plate.GetDimensions(w,h);
    let px=1./float2(float(w),float(h));
    let uv=o.ndc*float2(.5,-.5)+.5;
    float3 c=0.; float sum=0.;
    [ForceUnroll] for(int y=-1;y<=1;y++) [ForceUnroll] for(int x=-1;x<=1;x++) {
        let s=min(plate.SampleLevel(smooth,uv+float2(float(x),float(y))*px*1.5,0.).rgb,float3(60.));
        // Weigh by brightness, or one spark makes the whole halo flicker.
        let k=(x==0?2.:1.)*(y==0?2.:1.)/(1.+luma(s)*.35);
        c+=s*k; sum+=k;
    }
    return float4(c/sum,1.);
}
[shader("fragment")]
float4 spread(Screen o):SV_Target {
    uint w,h; plate.GetDimensions(w,h);
    let px=1./float2(float(w),float(h));
    let uv=o.ndc*float2(.5,-.5)+.5;
    float3 c=0.;
    [ForceUnroll] for(int y=-1;y<=1;y++) [ForceUnroll] for(int x=-1;x<=1;x++)
        c+=plate.SampleLevel(smooth,uv+float2(float(x),float(y))*px,0.).rgb*(x==0?2.:1.)*(y==0?2.:1.);
    return float4(c/16.*.86,0.);
}
[shader("fragment")]
float4 finish(Screen o):SV_Target {
    var uv=o.ndc*float2(.5,-.5)+.5;
    let near=halo.SampleLevel(smooth,uv,0.).rgb;
    // Hot air bends the picture.
    let q=float3(o.ndc*float2(frame.motion.w/frame.motion.z,1.)*9.-float2(0.,frame.motion.x*3.),frame.motion.x*1.4);
    let bend=float2(grain(q)-.5,grain(q+31.)-.5)*smoothstep(.5,3.,near.r)*.0045;
    uv+=bend;
    var c=plate.SampleLevel(smooth,uv,0.).rgb;
    c+=near*.085;
    c*=1.15*(1.-.20*dot(o.ndc,o.ndc));
    // Keep hue in the hottest parts for longer than each channel alone would.
    let l=max(c.r,max(c.g,c.b));
    c=lerp(c,float3(l),saturate((l-3.)*.035));
    c=saturate(c*(2.51*c+.03)/(c*(2.43*c+.59)+.14));
    var n=mixed(uint(o.clip.x)+uint(o.clip.y)*4099u);
    return float4(c+(unit(n)-.5)/255.,1.);
}

struct Stroke { float4 ends:POSITION; float radius:TEXCOORD0; uint colour:COLOR; }
struct Pen {
    float4 clip:SV_Position;
    float2 point:TEXCOORD0;
    nointerpolation float2 size:TEXCOORD1;
    nointerpolation float3 colour:TEXCOORD2;
}
// Marks are laid out 720 units high, whatever the window.
[shader("vertex")]
Pen rule(Stroke a,uint id:SV_VertexID) {
    let delta=a.ends.zw-a.ends.xy;
    let len=length(delta);
    let along=len>.0001?delta/max(len,.00001):float2(1.,0.);
    let across=float2(-along.y,along.x);
    let scale=1./(720.*frame.motion.w);
    let end=(id==1u||id==2u||id==4u)?1.:0.;
    let side=(id==2u||id==4u||id==5u)?1.:-1.;
    let r=a.radius+1./scale;
    let st=float2(lerp(-r,len+r,end),r*side);
    let p=a.ends.xy+along*st.x+across*st.y;
    let ndc=p*scale*frame.motion.zw*float2(2.,-2.)+float2(-1.,1.);
    return Pen(float4(ndc,0.,1.),st*scale,float2(len,a.radius)*scale,pigment(a.colour));
}
[shader("fragment")]
float4 letter(Pen p):SV_Target {
    let closest=float2(clamp(p.point.x,0.,p.size.x),0.);
    let opacity=saturate(.5+p.size.y-length(p.point-closest));
    return float4(p.colour*opacity,opacity);
}
