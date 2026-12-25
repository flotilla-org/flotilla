#include "water.slang"

// ---- wave field: a sum of cosines on the tile's reciprocal lattice ----
struct Wave { float4 k; } // kx, kz, amplitude, phase at t
[[vk::binding(0,2)]] StructuredBuffer<Wave> waves;
[[vk::binding(1,2)]] [format("rgba16f")] WTexture2D<float4> field;
[[vk::binding(2,2)]] ConstantBuffer<float4> tile; // metres, first, count

[shader("compute")] [numthreads(8,8,1)]
void raise(uint3 id:SV_DispatchThreadID) {
    uint width,height;
    field.GetDimensions(width,height);
    float2 q=(float2(id.xy)+.5)/float2(width,height)*tile.x;
    float3 sum=0.;
    uint first=uint(tile.y),last=first+uint(tile.z);
    for(uint i=first;i<last;i++) {
        float4 w=waves[i].k;
        float phase=dot(w.xy,q)-w.w;
        float s=sin(phase),c=cos(phase);
        sum+=w.z*float3(c,-w.xy*s);
    }
    // Half floats step by a quarter millimetre here, visible at the port.
    // Keep the coarse part exact and the rest beside it. Filtering is linear.
    float coarse=round(sum.x*64.)/64.;
    field.Store(id.xy,float4(coarse,sum.yz,sum.x-coarse));
}

// ---- caustics: a refracted wavefront mesh, weighted by its area ratio ----
struct Front { float4 clip:SV_Position; float2 start:TEXCOORD0; }
[[vk::binding(4,2)]] ConstantBuffer<float4> plane; // focal depth, index of refraction, grid cells, pixels
[shader("vertex")]
Front refractFront(uint id:SV_VertexID) {
    uint cells=uint(plane.z);
    uint2 c=uint2(id%(cells+1u),id/(cells+1u));
    // Overlap the tile, so light crossing the seam arrives from both sides.
    float2 uv=float2(c)/float(cells)*1.12-.06;
    float2 q=uv*water.tiles.x;
    float4 a=swell.SampleLevel(tiled,uv,0.);
    float4 b=ripple.SampleLevel(tiled,q/water.tiles.y,3.4);
    float3 n=normalize(float3(-a.y-b.y,1.,-a.z-b.z));
    float3 flat=refract(-water.air.xyz,float3(0.,1.,0.),1./1.333);
    float3 ray=refract(-water.air.xyz,n,1./plane.y);
    float2 hit=q+(ray.xz/-ray.y-flat.xz/-flat.y)*plane.x;
    Front f;
    f.start=q;
    float2 at=hit/water.tiles.x;
    f.clip=float4(at.x*2.-1.,1.-at.y*2.,.5,1.);
    return f;
}
[shader("fragment")]
float4 focusFront(Front f):SV_Target {
    float2 x=ddx(f.start),y=ddy(f.start);
    float texel=water.tiles.x/plane.w;
    float gain=abs(x.x*y.y-x.y*y.x)/(texel*texel);
    return float4(float3(min(gain,24.)),1.);
}

// ---- the evening above. Baked once, then sampled by ray and roughness ----
[[vk::binding(3,2)]] [format("rgba16f")] WTexture2D<float4> sheet;
float lattice(float2 q) {
    int2 cell=int2(floor(q));
    uint4 x=uint4(cell.x)+uint4(0,1,0,1),z=uint4(cell.y)+uint4(0,0,1,1);
    uint4 h=(x*0x9e3779b9u)^(z*0x85ebca6bu);
    h=(h^(h>>16))*0x7feb352du; h=(h^(h>>15))*0x846ca68bu;
    float4 v=float4(h>>8)/16777216.;
    float2 u=frac(q); u=u*u*u*(u*(u*6.-15.)+10.);
    return lerp(lerp(v.x,v.y,u.x),lerp(v.z,v.w,u.x),u.y);
}
float billows(float2 q,int octaves) {
    float sum=0.,weight=.5;
    for(int i=0;i<octaves;i++) {
        sum+=weight*lattice(q);
        q=float2(.8*q.x-.6*q.y,.6*q.x+.8*q.y)*2.07+17.3;
        weight*=.52;
    }
    return sum;
}
float cloudDensity(float2 p) {
    float2 warp=float2(billows(p*.7+3.1,4),billows(p*.7+41.7,4))-.5;
    float body=billows(p*float2(.62,1.15)+1.9*warp,8);
    return smoothstep(.45,.78,body);
}
[shader("compute")] [numthreads(8,8,1)]
void evening(uint3 id:SV_DispatchThreadID) {
    uint width,height;
    sheet.GetDimensions(width,height);
    float3 r=skyRay((float2(id.xy)+.5)/float2(width,height));
    float3 sun=water.air.xyz;
    float facing=dot(r,sun);
    float toward=.5+.5*dot(normalize(r.xz+.00001),normalize(sun.xz));
    float low=exp(-r.y*5.2),haze=exp(-r.y*19.);
    float3 zenith=float3(.052,.135,.335);
    float3 warm=lerp(float3(.34,.27,.40),float3(1.32,.60,.235),toward*toward);
    float3 sky=lerp(zenith,warm,saturate(low*.86));
    sky=lerp(sky,lerp(float3(.42,.33,.44),float3(1.9,1.02,.46),toward*toward),haze*.72);
    float g=max(facing,0.);
    sky+=float3(1.5,.72,.25)*(.34*pow(g,7.)+.95*pow(g,60.)+2.6*pow(g,700.));
    if(r.y>.012) {
        // Broken stratocumulus lit from beneath its sunward edge.
        float2 p=r.xz/(r.y+.09)*1.05+float2(3.7,9.2);
        float d=cloudDensity(p);
        float2 along=normalize(sun.xz);
        float shade=0.;
        [unroll] for(int i=1;i<=4;i++) shade+=cloudDensity(p+along*(.11*float(i)));
        float lit=exp(-.95*shade)*(.55+.45*toward);
        float3 body=lerp(float3(.135,.125,.21),float3(.38,.24,.27),low);
        float3 cloud=body+float3(2.35,1.02,.42)*lit+float3(2.9,1.6,.75)*pow(g,14.)*(1.-.8*d)*lit;
        float veil=d*.93*smoothstep(.012,.10,r.y);
        sky=lerp(sky,cloud,veil);
        // Thin cirrus catches the last warm light above the deck.
        float2 c=r.xz/(r.y+.3)*float2(1.4,4.6);
        float wisp=smoothstep(.5,.86,billows(c+2.*billows(c*.4,3),6));
        sky+=float3(.55,.33,.27)*wisp*.42*(1.-veil)*smoothstep(.05,.4,r.y);
    }
    sheet.Store(id.xy,float4(sky,1.));
}

// The disc stays analytic. Its angular size sits far below a sky texel.
float3 sunDisc(float3 r,float softness) {
    float c=1.-dot(r,water.air.xyz);
    float a=.00006+softness;
    return float3(1.,.70,.40)*(.0042/(a))*exp(-c/a);
}

// The stock submerged background draws last and wins equal depth.
[shader("vertex")] ScreenPoint skyScreen(uint id:SV_VertexID) { return fullscreen(id,max(.00001,.99999*clearDepth())); }
[shader("fragment")]
float4 openSky(ScreenPoint s):SV_Target {
    float3 r=viewRay(s.ndc);
    return float4(airRadiance(r,0.)+min(sunDisc(r,.00002),float3(55.)),0.);
}

// ---- the two-sided surface, a radial grid that follows the lens ----
struct Sea { float4 clip:SV_Position; float3 p:TEXCOORD0; float2 q:TEXCOORD1; }
#include "../ocean_grid.slang"
float2 meshLevels(float r) {
    float span=r*max(TAU/float(SPOKES),.0377);
    return max(float2(0.),log2(max(span,.0001)*512./water.tiles.xy));
}
[shader("vertex")]
Sea sea(uint id:SV_VertexID) {
    uint ring=id/(SPOKES+1u),spoke=id%(SPOKES+1u);
    float r=ring==0u ? 0. : .03*pow(5800.,float(ring)/float(RINGS));
    // Crowd the spokes into view, where crests are silhouettes.
    float u=float(spoke)/float(SPOKES)*2.-1.;
    float3 ahead=cameraForward();
    float a=atan2(ahead.z,ahead.x)+.5*TAU*u*(.30+.70*u*u*u*u);
    float2 q=frame.eye.xz+r*float2(cos(a),sin(a));
    float2 lod=meshLevels(r);
    float h=waveHeight(q,lod);
    Sea s;
    s.p=float3(q.x,h,q.y);
    s.q=q;
    s.clip=frame.camera.apply(float4(s.p,1.));
    return s;
}
struct Cut { float4 color:SV_Target; uint samples:SV_Coverage; }
[shader("fragment")]
Cut meniscus(Sea s, bool front:SV_IsFrontFace) {
    Cut o;
    float2 u=s.q/water.tiles.x,v=s.q/water.tiles.y;
    float4 a=swell.Sample(tiled,u),b=ripple.Sample(tiled,v);
    // What the mips averaged away returns as roughness.
    float level=log2(max(length(ddx(v)),length(ddy(v)))*512.+.0001);
    float lost=.0085*smoothstep(0.,7.,level);
    float3 n=normalize(float3(-a.y-b.y,1.,-a.z-b.z));
    float3 delta=frame.eye.xyz-s.p;
    float range=length(delta);
    // No water inside the housing. A lens at the waterline sees both worlds.
    // Cut by samples, since a discard would alias.
    float cut=saturate((range-PORT)/(fwidth(range)+.000001)+.5);
    o.samples=(1u<<uint(round(cut*4.)))-1u;
    if(cut<=.125) discard;
    float3 v3=delta/range;
    float invw=-s.clip.w;
    // The radial grid winds front-facing from below. A grazing triangle
    // can have a smooth normal pointing up even on its submerged side.
    // Keep the smooth crest test, but never reflect air on the underside.
    float2 mesh=meshLevels(length(s.q-frame.eye.xz));
    float4 ma=swell.SampleLevel(tiled,u,mesh.x),mb=ripple.SampleLevel(tiled,v,mesh.y);
    bool above=dot(float3(-ma.y-mb.y,1.,-ma.z-mb.z),delta)>0.;
    if(above && !front) {
        // From the air. Fresnel sky, a glitter path and light through crests.
        if(dot(n,v3)<.02) n=normalize(n+v3*(.02-dot(n,v3)));
        float3 r=reflect(-v3,n);
        r.y=abs(r.y);
        float f=.02+.98*pow(1.-saturate(dot(n,v3)),5.);
        float3 mirror=airRadiance(r,sqrt(lost)*26.)+min(sunDisc(r,.0004+lost),float3(40.));
        float3 down=refract(-v3,n,.75);
        float3 body=submergedField(down)*float3(.30,.42,.44);
        float back=pow(saturate(dot(-v3,normalize(water.air.xyz+float3(0.,.1,0.)))),3.);
        body+=float3(.05,.36,.30)*back*saturate(.25+2.6*s.p.y+.6*length(n.xz))*.9;
        float3 c=lerp(body,mirror,f);
        float3 far=airRadiance(normalize(float3(-v3.x,.012,-v3.z)),2.);
        o.color=float4(lerp(far,c,exp(-range*range*.000055)),invw);
        return o;
    }
    // From below. Snell's window, bounded by total internal reflection.
    float3 up=-v3;
    if(dot(up,n)<.01) n=normalize(n+up*(.01-dot(up,n)));
    float cosine=dot(up,n);
    float k=1.-1.333*1.333*(1.-cosine*cosine);
    float3 r=reflect(up,-n);
    float3 inside=waterRadiance(normalize(float3(r.x,-abs(r.y),r.z)),s.p.y)*1.15;
    // Focused light comes back off the haze under every trough.
    float3 c=inside*(.75+.25*causticLight(s.p-float3(0.,5.,0.),1.5));
    float edge=fwidth(k)+.0001+lost*2.;
    float window=smoothstep(-edge,edge,k);
    if(window>0.) {
        float ct=sqrt(max(k,0.));
        float3 t=normalize(1.333*up+(ct-1.333*cosine)*n);
        float rs=(1.333*cosine-ct)/(1.333*cosine+ct),rp=(cosine-1.333*ct)/(cosine+1.333*ct);
        float f=saturate(.5*(rs*rs+rp*rp));
        t.y=max(t.y,.004);
        float3 through=airRadiance(t,sqrt(lost)*18.)*1.25+min(sunDisc(normalize(t),.00045+lost*.6),float3(90.));
        c=lerp(c,through,window*(1.-f));
    }
    o.color=float4(c,invw);
    return o;
}
