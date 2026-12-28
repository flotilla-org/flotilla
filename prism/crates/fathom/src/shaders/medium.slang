#include "water.slang"

// The water between the lens and every surface. Three steps: march focused
// and shadowed sunlight at half resolution, average its 4x4 dither pattern
// along depth, then attenuate the lit image and add the closed-form part.
[[vk::binding(0,2)]] Texture2D<float4> lit;
[[vk::binding(1,2)]] Texture2D<float4> shafts;

// Distance along a normalized ray, from negative inverse clip W.
float rangeOf(float invw,float3 ray) { return invw<-.0004 ? -1./(invw*dot(ray,cameraForward())) : 400.; }
// Signed height of the lens port above the waves, for this pixel.
float freeboard(float3 ray) {
    if(frame.eye.y>1.2) return 1.;
    if(frame.eye.y< -1.2) return -1.;
    float3 p=frame.eye.xyz+ray*PORT;
    return p.y-waveHeight(p.xz);
}
float phase(float c,float g) { return (1.-g*g)/(4.*3.14159*pow(max(1.+g*g-2.*g*c,.0001),1.5)); }

[shader("vertex")] ScreenPoint cover(uint id:SV_VertexID) { return fullscreen(id,.5); }

float4 integrateShafts(ScreenPoint s,bool paired) {
    int2 pixel=int2(s.clip.xy);
    float invw=lit.Load(int3(pixel*2+(pixel&1),0)).a;
    float3 ray=viewRay(s.ndc);
    float wet=freeboard(ray);
    if(wet>.01) return float4(0.,0.,0.,invw);
    float range=rangeOf(invw,ray);
    float3 sum=0.;
    // Upward rays leave the water at the surface even when nothing hit.
    if(ray.y>.001) range=min(range,max(.4-frame.eye.y,0.)/ray.y);
    float day=water.clock.w;
    if(day>.001) {
        const int steps=40;
        // Sixteen offsets on a 4x4 block. settle() averages exactly one block.
        int2 m=pixel&3;
        int bayer=((m.x^m.y)&1)*8+(m.y&1)*4+(((m.x^m.y)>>1)&1)*2+((m.y>>1)&1);
        float jitter=(float(bayer)+.5)/16.;
        float far=min(range,85.);
        float cosine=dot(ray,-frame.sun.xyz)*-1.;
        float g=water.sunlight.w;
        float lobe=.60*phase(cosine,g)+.28*phase(cosine,.42)+.12*.0796;
        float last=0.;
        for(int i=0;i<steps;i++) {
            // Denser near the lens, where a shaft covers more pixels.
            float u=(float(i)+jitter)/float(steps);
            float t=far*u*(.28+.72*u);
            float width=far*(.28+1.44*u)/float(steps);
            float3 p=frame.eye.xyz+ray*t;
            if(p.y>.3) break;
            float lod=clamp(log2(max(t*frame.motion.w*2.4,width*.10)*1024./water.tiles.x),0.,6.);
            float3 beam=causticLight(p,lod);
            // Shafts read by contrast. Keep the mean and stretch around it.
            beam=max(lerp(float3(1.),beam,1.65),0.);
            float shade;
            if(paired) shade=filteredVisibility(p);
            else shade=visibility(p,float3(0.));
            sum+=sunAt(p.y)*beam*shade*exp(-water.extinction.xyz*t)*width;
        }
        sum*=lobe*water.scattering.xyz*3.1*day;
    }
    // Point sources: isotropic airlight in closed form, attenuated to the lamp.
    float3 glow=0.;
    for(uint i=0;i<uint(water.focus.z);i++) {
        Lamp l=water.lamps[i];
        float3 d=l.at.xyz-frame.eye.xyz;
        float along=dot(d,ray);
        float h=sqrt(max(dot(d,d)-along*along,0.)+l.at.w*l.at.w);
        float a=(atan((range-along)/h)+atan(along/h))/h;
        glow+=l.glow.rgb*a*exp(-water.extinction.xyz*float3(.4,.9,1.)*length(d));
    }
    sum+=glow*water.scattering.xyz;
    return float4(sum,invw);
}

[shader("fragment")] float4 gather(ScreenPoint s):SV_Target { return integrateShafts(s,false); }
[shader("fragment")] float4 gatherPaired(ScreenPoint s):SV_Target { return integrateShafts(s,true); }

[shader("fragment")]
float4 settle(ScreenPoint s):SV_Target {
    int2 p=int2(s.clip.xy);
    float4 mid=lit.Load(int3(p,0));
    uint width,height; lit.GetDimensions(width,height);
    int2 last=int2(int(width),int(height))-1;
    float3 sum=0.; float weight=0.;
    [unroll] for(int j=-2;j<=1;j++) [unroll] for(int i=-2;i<=1;i++) {
        float4 tap=lit.Load(int3(clamp(p+int2(i,j),int2(0),last),0));
        // Compare inverse depth, relative to the nearer of the two.
        float w=1.-smoothstep(.10,.45,abs(tap.a-mid.a)/max(max(-tap.a,-mid.a),.012));
        sum+=tap.rgb*w; weight+=w;
    }
    return float4(weight>0. ? sum/weight : mid.rgb,mid.a);
}

// One surface seen through the water in front of it.
float3 steep(float4 scene,float3 ray) {
    float range=rangeOf(scene.a,ray);
    if(scene.a>-.0004&&ray.y>.001) range=min(range,max(-frame.eye.y,.02)/ray.y);
    float3 color=scene.rgb;
    float3 p=frame.eye.xyz+ray*range;
    // Dapple anything solid. The surface itself already bent its light.
    if(scene.a<-.0004&&p.y<-.9&&water.clock.w>.001) {
        float lod=max(0.,log2(range*frame.motion.w*2.*1024./water.tiles.x));
        float3 dapple=soften3(causticLight(p,lod));
        color*=lerp(float3(1.),dapple,.62*saturate((-p.y-.9)*.7)*water.clock.w);
    }
    color*=exp(-water.extinction.xyz*range);
    // Diffuse field of a stratified medium, integrated along the ray.
    float3 rate=water.extinction.xyz-.9*water.attenuation.xyz*ray.y;
    float3 field=submergedField(ray)*downwelling(frame.eye.y,water.attenuation)*water.ambient.rgb*water.extinction.xyz;
    return color+field*(1.-exp(-rate*range))/rate;
}

// Joint upsample: the four nearest half-resolution texels, by depth.
float3 beams(float2 pixel,float a) {
    uint width,height; shafts.GetDimensions(width,height);
    int2 last=int2(int(width),int(height))-1;
    float2 at=(pixel+.5)*.5-.5;
    int2 base=int2(floor(at));
    float2 f=frac(at);
    float3 sum=0.; float weight=0.;
    [unroll] for(int k=0;k<4;k++) {
        int2 o=int2(k&1,k>>1);
        float4 tap=shafts.Load(int3(clamp(base+o,int2(0),last),0));
        float2 b=lerp(1.-f,f,float2(o));
        float w=(b.x*b.y+.002)*(.02+1.-smoothstep(.08,.5,abs(tap.a-a)/max(max(-tap.a,-a),.012)));
        sum+=tap.rgb*w; weight+=w;
    }
    return sum/weight;
}

#ifdef WORLD_SAMPLES
[[vk::binding(2,2)]] Texture2DMS<float4,4> radiance;
#ifndef INVERSE_W_SAMPLES
[[vk::binding(3,2)]] DepthTexture2DMS depths;
#endif

// Use the actual covered colours. At a discontinuity each sample travels
// through a different amount of water, including subpixel silhouettes.
float3 parted(int2 pixel,float4 scene,float3 ray) {
    float nearW=0.,farW=1e6;
    float2 ndc=(float2(pixel)+.5)*frame.motion.zw*float2(2.,-2.)+float2(-1.,1.);
    [unroll] for(int i=0;i<4;i++) {
#ifdef INVERSE_W_SAMPLES
        // Submerged materials encode negative inverse clip W, including
        // zero for unbounded sky, in each sample's half-float alpha.
        float invW=max(0.,-radiance.Load(pixel,i).a);
#else
        float z=depths.Load(pixel,i);
        float invW=z==clearDepth() ? 0. : frame.inverseCamera.apply(float4(ndc,z,1.)).w;
#endif
        nearW=max(nearW,invW);
        farW=min(farW,invW);
    }
    if(nearW-farW<=.12*nearW)
        return steep(scene,ray)+beams(float2(pixel),scene.a);
    float3 sum=0.;
    [unroll] for(int j=0;j<4;j++) {
        float4 sampleColor=radiance.Load(pixel,j);
        sum+=steep(sampleColor,ray)+beams(float2(pixel),sampleColor.a);
    }
    return sum*.25;
}
#else
// A resolved edge holds the average of two depths, and one attenuation of
// that average undoes the antialiasing. Read the coverage back from the
// neighbours, then light each side through its own water.
float3 parted(int2 pixel,float4 scene,float3 ray) {
    float4 front=scene,back=scene;
    static const int2 AROUND[4]={int2(1,0),int2(-1,0),int2(0,1),int2(0,-1)};
    [unroll] for(int k=0;k<4;k++) {
        float4 tap=lit.Load(int3(pixel+AROUND[k],0));
        if(tap.a<front.a) front=tap;
        if(tap.a>back.a) back=tap;
    }
    float gap=back.a-front.a,cover=saturate((back.a-scene.a)/max(gap,1e-6));
    if(gap>-.12*front.a&&cover>.02&&cover<.98)
        return lerp(steep(back,ray)+beams(float2(pixel),back.a),steep(front,ray)+beams(float2(pixel),front.a),cover);
    return steep(scene,ray)+beams(float2(pixel),scene.a);
}

#endif

[shader("fragment")]
float4 immerse(ScreenPoint s):SV_Target {
    int2 pixel=int2(s.clip.xy);
    float3 ray=viewRay(s.ndc);
    float board=freeboard(ray);
    float4 scene=lit.Load(int3(pixel,0));
    if(abs(board)>=.05) return board>0. ? scene : float4(parted(pixel,scene,ray),scene.a);

    // Water climbs the glass. The meniscus bends what is behind it, and so
    // magnifies it: light the texels first, then filter.
    float w=fwidth(board)+.0004;
    float wet=smoothstep(w,-w,board);
    float line=exp(-pow(abs(board+.0035)/(.0075+w),2.));
    uint width,height; lit.GetDimensions(width,height);
    float2 at=float2(pixel)-float2(0.,line*.055*sign(board)*float(height));
    int2 base=int2(floor(at)),last=int2(int(width),int(height))-1;
    float2 f=frac(at);
    float3 dry=0.,color=0.;
    [unroll] for(int k=0;k<4;k++) {
        int2 o=int2(k&1,k>>1),q=clamp(base+o,int2(0),last);
        float2 b=lerp(1.-f,f,float2(o));
        float4 tap=lit.Load(int3(q,0));
        dry+=b.x*b.y*tap.rgb;
        if(wet>0.&&b.x*b.y>0.) color+=b.x*b.y*parted(q,tap,ray);
    }
    dry=dry*(1.-.5*line)+line*line*.30*airRadiance(float3(ray.x,.35,ray.z),3.);
    return float4(lerp(dry,color*(1.-.6*line),wet),scene.a);
}
