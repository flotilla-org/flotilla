#include "water.slang"

// Flocking through a grid instead of neighbour searches. Every fish deposits
// its velocity into a cell, then steers by the local mean and by the density
// gradient. Integer sums make the result independent of execution order.
struct Fish { float4 at; float4 going; } // position, tail phase; velocity, bank
static const int SIDE=64;
static const float CELL=.55;
static const float FIXED=256.;
struct Swim {
    float4 step;      // seconds, step, fish, hollow radius
    float4 centre;    // eye of the mill, spin
    float4 shape;     // half extents, rest density
    float4 threats[4]; // position, reach
    float4 darts[4];  // velocity, unused
    float4 lens;      // the camera displaces fish too
    float4 grid;      // offset in cells, cosine and sine of a turn about Y in zw
}
[[vk::binding(0,2)]] ConstantBuffer<Swim> swim;
[[vk::binding(1,2)]] RWStructuredBuffer<Fish> fish;
[[vk::binding(2,2)]] RWStructuredBuffer<Atomic<int>> cells;
[[vk::binding(3,2)]] RWStructuredBuffer<Atomic<uint>> draws; // five words per level
[[vk::binding(4,2)]] RWStructuredBuffer<uint> chosen;

int cellIndex(int3 c) { c=clamp(c,int3(0),int3(SIDE-1)); return 4*(c.x+SIDE*(c.y+SIDE*c.z)); }
// A fixed grid herds fish into lanes along its axes. Shift and turn it at
// random every step, and the average is isotropic (Malevanets and Kapral).
float3 gridTurn(float3 v) { return float3(swim.grid.z*v.x+swim.grid.w*v.z,v.y,swim.grid.z*v.z-swim.grid.w*v.x); }
float3 gridBack(float3 v) { return float3(swim.grid.z*v.x-swim.grid.w*v.z,v.y,swim.grid.z*v.z+swim.grid.w*v.x); }
float3 cellSpace(float3 p) { return gridTurn(p-swim.centre.xyz)/CELL+float(SIDE)*.5+swim.grid.xyx*float3(1.,1.,.618); }

[shader("compute")] [numthreads(64,1,1)]
void clearCells(uint3 id:SV_DispatchThreadID) { cells[id.x].store(0); }

[shader("compute")] [numthreads(64,1,1)]
void spawn(uint3 id:SV_DispatchThreadID) {
    if(id.x>=uint(swim.step.z)) return;
    float3 h=hash3(id.x),g=hash3(id.x+7919u);
    float a=TAU*h.x,r=lerp(swim.step.w+.3,swim.shape.x,sqrt(h.y));
    Fish f;
    f.at=float4(swim.centre.xyz+float3(r*cos(a),(h.z*2.-1.)*swim.shape.y*.8,r*sin(a)),TAU*g.x);
    f.going=float4(float3(-sin(a),0.,cos(a))*(1.2+.4*g.y),0.);
    fish[id.x]=f;
}

[shader("compute")] [numthreads(64,1,1)]
void deposit(uint3 id:SV_DispatchThreadID) {
    if(id.x>=uint(swim.step.z)) return;
    Fish f=fish[id.x];
    int c=cellIndex(int3(floor(cellSpace(f.at.xyz))));
    cells[c].add(int(FIXED));
    int3 v=int3(round(f.going.xyz*FIXED));
    cells[c+1].add(v.x); cells[c+2].add(v.y); cells[c+3].add(v.z);
}

float value(int3 i) {
    uint3 h=uint3(i)*uint3(0x9e3779b9u,0x85ebca6bu,0xc2b2ae35u);
    uint x=h.x^h.y^h.z; x=(x^(x>>15))*0x2c1b3c6du; x=(x^(x>>12))*0x297a2d39u;
    return float((x^(x>>15))>>8)/16777216.;
}
float noise(float3 p) {
    int3 i=int3(floor(p)); float3 f=frac(p); f=f*f*(3.-2.*f);
    return lerp(lerp(lerp(value(i),value(i+int3(1,0,0)),f.x),lerp(value(i+int3(0,1,0)),value(i+int3(1,1,0)),f.x),f.y),
        lerp(lerp(value(i+int3(0,0,1)),value(i+int3(1,0,1)),f.x),lerp(value(i+int3(0,1,1)),value(i+int3(1,1,1)),f.x),f.y),f.z);
}
float3 eddies(float3 p) {
    // Off the axes, so its lattice never lines up with the mill.
    p=float3(.36*p.x+.48*p.y-.8*p.z,-.8*p.x+.6*p.y,.48*p.x+.64*p.y+.6*p.z);
    return 2.*float3(noise(p),noise(p+31.7),noise(p+77.1))-1.;
}

[shader("compute")] [numthreads(64,1,1)]
void advance(uint3 id:SV_DispatchThreadID) {
    if(id.x>=uint(swim.step.z)) return;
    Fish f=fish[id.x];
    float3 p=f.at.xyz,v=f.going.xyz;
    float dt=swim.step.y;
    float3 quirk=hash3(id.x);

    float3 g=cellSpace(p)-.5;
    int3 base=int3(floor(g));
    float3 u=g-float3(base);
    float rho=0.;
    float3 flow=0.,slope=0.;
    for(int i=0;i<8;i++) {
        int3 o=int3(i&1,(i>>1)&1,(i>>2)&1);
        int c=cellIndex(base+o);
        float3 w=lerp(1.-u,u,float3(o));
        float n=float(cells[c].load())/FIXED;
        float weight=w.x*w.y*w.z;
        rho+=weight*n;
        flow+=weight*float3(float(cells[c+1].load()),float(cells[c+2].load()),float(cells[c+3].load()))/FIXED;
        slope+=n*(2.*float3(o)-1.)*float3(w.y*w.z,w.x*w.z,w.x*w.y);
    }
    float3 mean=flow/max(rho,.001);
    slope=gridBack(slope);

    float3 q=p-swim.centre.xyz;
    float radial=length(q.xz);
    float3 out3=float3(q.x,0.,q.z)/max(radial,.05);
    float cruise=lerp(1.15,1.65,quirk.x);
    float3 a=2.2*(mean-v)*saturate(rho*.5);
    // Pressure opens crowded water. A slight pull closes thin places.
    float crowd=rho/swim.shape.w;
    a-=slope/swim.shape.w*(crowd>1. ? 5.5*min(crowd-1.,3.) : -.35);
    // The mill: a hollow, rolling column that leans with the swell.
    float3 spin=float3(-out3.z,0.,out3.x)*swim.centre.w;
    a+=.85*(spin*cruise-v);
    float hollow=swim.step.w*(1.+.28*sin(q.y*.55+swim.step.x*.5)+.18*sin(atan2(q.z,q.x)*2.+swim.step.x*.33));
    a+=out3*5.*max(hollow-radial,0.);
    float waist=1.+.17*sin(q.y*.62-swim.step.x*.41);
    float3 e=q/(swim.shape.xyz*float3(waist,1.,waist));
    float shell=length(e);
    a-=normalize(q/(swim.shape.xyz*swim.shape.xyz)+.00001)*7.*max(shell-.92,0.);
    a-=out3*.9*(1.-smoothstep(.2,1.,crowd))*smoothstep(hollow,hollow+1.5,radial);
    a+=eddies(p*.42+float3(0.,swim.step.x*.21,quirk.z*.3))*1.15;
    a+=(quirk-.5)*.7;
    a.y-=6.*max(p.y+1.1,0.);

    // Flight. The wall opens ahead of a threat and closes behind it.
    float alarm=0.;
    for(int i=0;i<5;i++) {
        float4 t=i<4 ? swim.threats[i] : swim.lens;
        if(t.w<=0.) continue;
        float3 dart=i<4 ? swim.darts[i].xyz : float3(0.);
        float3 d=p-t.xyz-dart*.22;
        float r=length(d);
        float near=saturate(1.-r/t.w);
        if(near<=0.) continue;
        float3 away=d/max(r,.05);
        float3 side=dart-away*dot(dart,away);
        a+=(away*46.+normalize(side+.0001)*9.)*near*near*(i<4 ? 1. : .8);
        alarm=max(alarm,near);
    }
    float speed=length(v);
    float brisk=cruise+5.2*alarm;
    a+=v/max(speed,.05)*(brisk-speed)*(speed>brisk ? 1.5 : 3.);
    float limit=9.+40.*alarm;
    a*=min(1.,limit/max(length(a),.001));
    v+=a*dt;
    v.y*=1.-.55*dt;
    speed=length(v);
    v*=clamp(speed,.45,7.)/max(speed,.001);
    p+=v*dt;

    // Fish roll into turns, which is what makes a school flash.
    float3 heading=normalize(v);
    float3 left=normalize(cross(float3(0.,1.,0.),heading)+.0001);
    float bank=clamp(dot(a,left)*.16+.35*(noise(p*.8+swim.step.x*.6)-.5),-1.15,1.15);
    f.at=float4(p,fmod(f.at.w+dt*(6.+5.4*speed),TAU*64.));
    f.going=float4(v,lerp(f.going.w,bank,1.-exp(-7.*dt)));
    fish[id.x]=f;
}

float bodyLength(uint i) { return lerp(.17,.255,hash3(i+104729u).y); }

uint detailLevel(uint3 id) {
    uint count=uint(swim.step.z);
    if(id.x>=count) return 3u;
    // Classify the same displayed centre that swimming() uses between school ticks.
    float3 p=fish[id.x].at.xyz+fish[id.x].going.xyz*water.shoal.w;
    float4 c=frame.camera.apply(float4(p,1.));
    float margin=.3*max(frame.camera.x.x,1.)+.6;
    if(c.w<-.3||any(abs(c.xy)>float2(c.w+margin))) return 3u;
    float d=distance(p,frame.eye.xyz);
    // Pixels per body decide the level, not metres.
    float pixels=bodyLength(id.x)/max(c.w,.05)*length(float3(frame.camera.x.y,frame.camera.y.y,frame.camera.z.y))*.5/frame.motion.w;
    if(pixels<.8) return 3u;
    uint level=pixels>150. ? 0u : (pixels>24. ? 1u : 2u);
    return level;
}

// Atomic append makes overlapping fragments depend on GPU dispatch order.
// Pack three independent counts into one word. Each group has only 64 fish,
// so adding ranks never carries into the next byte.
groupshared uint ranks[64];
void scanBlock(uint lane,uint initial) {
    ranks[lane]=initial;
    GroupMemoryBarrierWithGroupSync();
    for(uint n=1u;n<64u;n*=2u) {
        uint sum=ranks[lane]+(lane>=n ? ranks[(lane-n)&63u] : 0u);
        GroupMemoryBarrierWithGroupSync();
        ranks[lane]=sum;
        GroupMemoryBarrierWithGroupSync();
    }
}

[shader("compute")] [numthreads(64,1,1)]
void choose(uint3 id:SV_DispatchThreadID, uint lane:SV_GroupIndex) {
    uint count=uint(swim.step.z);
    uint level=detailLevel(id);
    uint bit=level<3u ? 1u<<(8u*level) : 0u;
    scanBlock(lane,bit);
    if(id.x<count) chosen[3u*count+id.x]=(level<<8u)|(((ranks[lane]-bit)>>(8u*level))&255u);
    if(lane==63u) {
        uint outAt=4u*count+3u*(id.x/64u);
        for(uint l=0;l<3u;l++) chosen[outAt+l]=(ranks[lane]>>(8u*l))&255u;
    }
}

// Each lane scans a contiguous run of blocks. Three groups, one per LOD.
[shader("compute")] [numthreads(64,1,1)]
void offsets(uint3 group:SV_GroupID, uint lane:SV_GroupIndex) {
    uint count=uint(swim.step.z);
    uint blocks=(count+63u)/64u;
    uint lo=blocks*lane/64u, hi=blocks*(lane+1u)/64u;
    uint start=4u*count+group.x;
    uint total=0;
    for(uint i=lo;i<hi;i++) total+=chosen[start+3u*i];
    scanBlock(lane,total);
    if(lane==63u) draws[group.x*5u+1u].store(ranks[lane]);
    uint offset=ranks[lane]-total;
    for(uint i=lo;i<hi;i++) {
        uint address=start+3u*i;
        uint size=chosen[address];
        chosen[address]=offset;
        offset+=size;
    }
}

[shader("compute")] [numthreads(64,1,1)]
void scatterFish(uint3 id:SV_DispatchThreadID) {
    uint count=uint(swim.step.z);
    if(id.x>=count) return;
    uint rank=chosen[3u*count+id.x];
    uint level=rank>>8u;
    if(level>=3u) return;
    uint base=chosen[4u*count+3u*(id.x/64u)+level];
    chosen[level*count+base+(rank&255u)]=id.x;
}

// ---- drawing ----
[[vk::binding(5,2)]] StructuredBuffer<Fish> school;
[[vk::binding(6,2)]] StructuredBuffer<uint> visible;
[[vk::binding(7,2)]] ConstantBuffer<float4> batch; // first entry, scale, subsample

struct Scale {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    float3 n:TEXCOORD1;
    float4 skin:TEXCOORD2; // along the body, height, length, seed
    float3 up:TEXCOORD3;
}
struct Pose { float3 p,n,up; float size; }
// Local frame: +Z towards the head, Y up, unit length.
Pose swimming(uint i,float3 v,float3 n,float scale,float lead) {
    Fish f=school[i];
    float size=bodyLength(i)*scale;
    float3 z=normalize(f.going.xyz);
    float3 x=normalize(cross(float3(0.,1.,0.),z)+.0001);
    float3 y=cross(z,x);
    float s=sin(f.going.w),c=cos(f.going.w);
    float3 right=x*c+y*s,up=y*c-x*s;
    float speed=length(f.going.xyz);
    float tail=saturate(.55-v.z);
    float phase=f.at.w+v.z*5.2;
    float reach=(.055+.012*speed)*tail*tail;
    float swing=reach*sin(phase);
    float lean=(reach*5.2*cos(phase)-2.*(.055+.012*speed)*tail*sin(phase));
    v.x+=swing;
    n=normalize(n-float3(0.,0.,n.x*lean));
    Pose o;
    o.size=size;
    o.p=f.at.xyz+f.going.xyz*lead+size*(right*v.x+up*v.y+z*v.z);
    o.n=right*n.x+up*n.y+z*n.z;
    o.up=up;
    return o;
}
[shader("vertex")]
Scale fishView(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,uint k:SV_InstanceID) {
    uint i=visible[uint(batch.x)+k];
    Pose o=swimming(i,point.xyz,normal.xyz,1.,water.shoal.w);
    Scale s;
    s.p=o.p; s.n=o.n; s.up=o.up;
    s.skin=float4(point.z,point.y,o.size,float(i&1023u)/1023.);
    s.clip=frame.camera.apply(float4(o.p,1.));
    return s;
}
// Every second fish casts, slightly larger, into the camera-independent map.
[shader("vertex")]
float4 fishShadow(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,uint k:SV_InstanceID):SV_Position {
    Pose o=swimming(k*uint(batch.z),point.xyz,normal.xyz,batch.y,water.shoal.w);
    return frame.light.apply(float4(o.p,1.));
}
[shader("fragment")]
float4 silver(Scale s):SV_Target {
    float3 v=normalize(frame.eye.xyz-s.p);
    float3 n=normalize(s.n);
    if(dot(n,v)<0.) n=-n;
    float y=s.skin.y/.115; // -1 belly, +1 back
    float along=s.skin.x;
    float pixel=fwidth(along)+.0001;
    // Guanine plates tilt a little from scale to scale.
    float detail=saturate(1.-pixel*26.);
    float2 plate=float2(along*46.,s.skin.y*150.);
    plate.x+=.5*floor(plate.y)%2.;
    float3 h=hash3(uint(int(floor(plate.x))+4096)*8192u+uint(int(floor(plate.y))+4096));
    n=normalize(n+(h-.5)*float3(.34,.24,.34)*detail);
    float back=smoothstep(.26,.66,y+.12*sin(along*37.)*detail);
    float nv=saturate(dot(n,v));
    float3 r=reflect(-v,n);
    float3 sun=frame.sun.xyz;
    float shade=visibility(s.p,n);
    float3 light=sunAt(s.p.y)*soften3(causticLight(s.p,1.))*shade;
    // Splayed plates pull in light from higher up than a flat mirror would.
    float3 mirror=waterRadiance(normalize(r+float3(0.,.6,0.)),s.p.y);
    // A broad lobe for tilted plates and a tight one for the flash.
    float rs=saturate(dot(r,sun));
    float flash=1.1*pow(rs,7.)+7.*pow(rs,60.);
    float3 tint=lerp(float3(.93,.96,.94),float3(1.,.86,.66),saturate(.5+.5*sin(9.*nv+4.*along+s.skin.w*5.))*.35);
    float3 flank=tint*(mirror*1.12+light*flash*.42);
    flank+=waterRadiance(n,s.p.y)*.10+light*.16*saturate(dot(n,sun));
    float3 dark=float3(.020,.062,.070)+float3(.02,.05,.03)*h.x*detail;
    float3 dorsal=dark*(waterRadiance(n,s.p.y)*1.5+light*(.55*saturate(dot(n,sun))+.5*pow(rs,24.)));
    float3 c=lerp(flank,dorsal,back);
    // Lateral spots, the gill edge and the eye.
    float spot=smoothstep(.022,.010,length(float2((frac(along*9.)-.5)/9.,s.skin.y-.022)))*step(-.25,along)*step(along,.27);
    c*=1.-.72*spot*detail;
    c*=1.-.35*smoothstep(.012,.0,abs(along-.31+.6*s.skin.y*s.skin.y*30.))*detail;
    float eye=length(float2(along-.405,s.skin.y-.012));
    c=lerp(c,float3(.004),smoothstep(.0165,.0125,eye)*detail);
    c=lerp(c,c*2.2+mirror*.3,smoothstep(.004,.0,abs(eye-.0185))*detail*.5);
    c=lerp(c,dorsal*1.4+flank*.12,smoothstep(-.36,-.42,along)*.75);
    c+=lampLight(s.p,n,.3)*.3;
    return float4(c,-s.clip.w);
}
