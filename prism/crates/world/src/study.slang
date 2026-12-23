// Worlds.metal in local coordinates, looking toward -Z. The main world
// looks toward +Z. Reflect the ray and projected hit at the boundary.
struct Patch { float beat, swell, glow, tension; };
float2 rotate(float2 p, float a) {
    return p*cos(a) + float2(-p.y,p.x)*sin(a);
}

float meld(float a, float b, float k) {
    float h = max(k-abs(a-b),0.f);
    return min(a,b) - h*h*.25/k;
}

// Pinch and roll three pairs of lobes around the long axis.
float porcelain(float3 p, Patch c) {
    float t = c.beat;
    p.xz = rotate(p.xz, t*.41 + p.y*(1.35+.52*sin(.63*t)+.48*c.tension));
    p.y *= 1.06 + .085*c.swell;
    float r = .32 + .085*c.swell;
    float d = 10.;
    for (int i=-1; i<=1; i++) {
        float phase = .87*t + float(i)*2.1;
        float3 q = p - float3(0., float(i)*.68, .13*cos(phase));
        q.xy = rotate(q.xy, .62*sin(phase));
        q.x = abs(q.x) - .29 - .095*cos(phase);
        q.y *= .80;
        d = meld(d, length(q)-r, .31);
    }
    return d + .026*sin(10.*p.x+2.*p.y)*cos(6.*p.z-t*.5);
}

// A torsion spring folded into repeating octahedra with diagonal braces.
float jewels(float3 p, Patch c) {
    float t = c.beat;
    p.xz = rotate(p.xz, .32*t + p.y*(.72 + .28*cos(t*.52)+.5*c.tension));
    p.y += .09*sin(5.*p.z + 3.14159*t);
    p.y /= 1. - .12*c.swell;
    float bound = abs(p.y)-1.29;
    float level = p.y/.38;
    float row = round(level);
    p.y -= row*.38;
    float a = atan2(p.z,p.x);
    float sector = 2.*3.14159265/9.;
    p.xz = rotate(p.xz, -sector*round(a/sector));
    p.x -= .47 + .066*cos(level*1.6-1.35*t)+.099*c.swell;
    p = abs(p);
    float gem = (p.x+p.y+p.z - (.106+.045*c.swell+.037*cos(2.*row+t)))*.57735;
    float wire = min(min(length(p.xy),length(p.xz)),length(float2(p.x,(p.y-p.z)*.707)));
    return max(bound,min(gem,wire-.009));
}


float field(float3 p, Patch c, bool crystal) {
    return crystal ? jewels(p,c) : porcelain(p,c);
}

float3 gradient(float3 p, Patch c, bool crystal) {
    float2 e = float2(.002,0.);
    return normalize(float3(
        field(p+e.xyy,c,crystal)-field(p-e.xyy,c,crystal),
        field(p+e.yxy,c,crystal)-field(p-e.yxy,c,crystal),
        field(p+e.yyx,c,crystal)-field(p-e.yyx,c,crystal)));
}

float3 material(float3 p, float3 ray, Patch c, bool crystal, float3 mist) {
    float3 n = gradient(p,c,crystal);
    float3 key = normalize(float3(-.65,.85,.54));
    float rim = pow(saturate(1.+dot(n,ray)),2.);
    float ao = saturate(field(p+n*.14,c,crystal)/.14);
    float3 col;
    if (crystal) {
        float gold = smoothstep(.36,.84,sin(6.*p.y-c.beat*1.57+2.*p.z));
        float3 ink = lerp(float3(.012,.69,.84),float3(1.6,.34,.044),gold);
        float facet = pow(saturate(dot(n,key)*.5+.5),3.);
        col = ink*(.055+.71*facet+rim*1.7+.63*c.glow*ao);
        col *= .48 + 1.45*smoothstep(-.4,.8,p.z);
        col += mist;
    } else {
        float3 grain = float3(1.,.38,.12);
        float rings = length(p.xy+float2(.17,.12))+p.z*.22+.044*sin(6.*p.y+c.beat*.52);
        n = normalize(n+.043*cos(rings*155.)*grain);
        float light = saturate(.53+.56*dot(n,key));
        float3 clay = lerp(float3(.27,.006,.137),float3(1.62,.52,.21),light*light);
        col = clay*(.19+.93*light)*(.14+.92*ao);
        col += float3(.09,.64,1.15)*rim*(.33+c.glow);
    }
    float3 r = reflect(ray,n);
    float strip = pow(saturate(dot(r,key)), crystal ? 16. : 45.);
    float edge = pow(saturate(dot(r,normalize(float3(1.,.2,-.48)))),13.);
    col += (strip*float3(2.,1.87,1.4)+edge*float3(.39,1.,1.8))*(.6+1.6*c.glow);
    return col;
}

struct StudySample {
    float4 color:SV_Target;
    float depth:SV_Depth;
};

[shader("fragment")]
StudySample study(float4 position:SV_Position, uint sample:SV_SampleIndex) {
    Patch c = {frame.patchControls.x, frame.patchControls.y, frame.patchControls.z, frame.patchControls.w};
    bool crystal = frame.optics.x>1.5;
    // One of the four original subpixel rays per MSAA sample.
    float2 offset = (sample<2u ? float2(.25,.65) : float2(.65,-.25)) * ((sample&1u)==0u ? 1. : -1.);
    float2 ndc = (floor(position.xy)+.5)*frame.motion.zw*float2(2.,-2.)+float2(-1.,1.) + offset*frame.motion.zw;
    float2 uv = ndc*float2(frame.optics.z,1.)/min(frame.optics.z,9./16.);
    let world = frame.inverseCamera.apply(float4(ndc,.5,1.));
    float3 center = float3(0.,1.65,0.);
    float3 flip = float3(1.,1.,-1.);
    float3 ro = (frame.eye.xyz-center)*flip;
    float3 ray = normalize(world.xyz-frame.eye.xyz*world.w)*flip;
    float3 bg = crystal ? float3(.001,.004,.014) : float3(.022,.006,.032);
    bg += (crystal ? float3(.0,.072,.082) : float3(.19,.024,.01))
        * exp(-1.5*length(uv+float2(.5,-.66)));
    float distance = length(ro)-1.65;
    float aura = 0.;
    float3 p = ro;
    bool hit = false;
    for (int i=0;i<(crystal ? 160 : 100);i++) {
        p = ro + distance*ray;
        float d = field(p,c,crystal);
        if (d < .001) { hit = true; break; }
        if (crystal) aura += exp(-48.*d)*d;
        distance += d*(crystal ? .46 : .58);
        if (distance > length(ro)+1.65) break;
    }
    float3 mist = aura*float3(.02,.39,.57)*(.7+c.glow);
    StudySample result;
    result.color = float4(bg+mist,0.);
    result.depth = 1.;
    if (hit) {
        float4 clip = frame.camera.apply(float4(center+p*flip,1.));
        result.depth = clip.z/clip.w;
        result.color = float4(material(p,ray,c,crystal,mist),1.);
    }
    return result;
}
