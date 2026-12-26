#ifndef PRISM_DISPLAY
#define PRISM_DISPLAY 0
#endif
// Each facing lane has its own 640-row projection, independent of the first observer.
static const float FacingPixelHeight=1./640.;

// Keep the two captures independently clamped at their shared seam.
float4 captured(float2 uv,float offset) {
    uv.y=clamp(uv.y,.5*FacingPixelHeight,1.-.5*FacingPixelHeight)*.5+offset;
    return facingMap.SampleLevel(facingFilter,uv,0.);
}
// One orthographic view per lane. Each half of the atlas spans 5 m by
// 2.5 m. Alpha is signed distance towards the opposite lane plus 2 m.
float3 longitudinal() {
    return cross(frame.lateral.xyz,float3(0,1,0));
}
uint laneAt(float3 p) {
    return dot(frame.lateral.xyz,p-.5*(frame.centers[0].xyz+frame.centers[1].xyz))>0. ? 1u : 0u;
}
float2 flankUV(float3 local,uint lane) {
    return float2(.5,.25+.5*float(lane))+.2*float2(dot(local,longitudinal()),-local.y);
}
[shader("vertex")]
Surface projectFacing(float4 point:TEXCOORD0,float4 normal:TEXCOORD1,float4 paint:TEXCOORD2,Placement pose) {
    Surface s=projectWorld(point,normal,paint,pose);
    let p=s.point.xyz;
    if(frame.lateral.w<0. && water(s.point.w)) {
        // 16 m square around the fleet, 25 mm per texel.
        s.clip=float4(p.x/8.,-p.z/8.,.5-p.y*.125,1.);
        return s;
    }
    uint lane=laneAt(p);
    float3 local=p-frame.centers[lane].xyz;
    let uv=flankUV(local,lane);
    float depth=dot(local,frame.lateral.xyz)*(lane==0u ? 1. : -1.);
    s.clip=float4(2.*uv.x-1.,1.-2.*uv.y,.5-depth*.25,1.);
    return s;
}
[shader("fragment")]
float4 captureFacing(Surface s):SV_Target {
    let p=s.point.xyz;
    uint lane=laneAt(p);
    if(frame.lateral.w<0. && water(s.point.w)) return float4(normalize(s.normal.xyz).xz,p.y,s.paint.w);
    float3 toward=frame.lateral.xyz*(lane==0u ? 1. : -1.);
    return float4(shadeMaterial(s,p+toward*4.,float4(0.),FacingPixelHeight),2.+dot(toward,p-frame.centers[lane].xyz));
}

float4 otherVehicle(float3 p,float3 ray,float rough) {
    uint target=1u-laneAt(p);
    float3 inward=frame.lateral.xyz*(target==0u ? 1. : -1.);
    float cosine=-dot(inward,ray);
    if(cosine<.22) return float4(0.);
    float3 offset=p-frame.centers[target].xyz;
    float distance=dot(offset,inward);
    float3 step=ray/cosine;
    float3 hit=offset+step*(distance-1.);
    if(abs(hit.y)>1.65 || abs(dot(hit,longitudinal()))>3.6) return float4(0.);
    // Walk from the near side towards the centre plane, then bisect
    // the first crossing. Fixed-point iteration oscillates at wheel arches.
    float nearDepth=1.65;
    float farDepth=nearDepth;
    bool crossed=false;
    [loop] for(int i=0;i<12;i++) {
        farDepth-=.15;
        float3 local=offset+step*(distance-farDepth);
        if(abs(local.y)>1.24 || abs(dot(local,longitudinal()))>2.49) continue;
        float surface=captured(flankUV(local,target),0.).a-2.;
        if(surface>=farDepth) { crossed=true; break; }
    }
    if(!crossed) return float4(0.);
    nearDepth=farDepth+.15;
    [unroll] for(int i=0;i<4;i++) {
        float mid=.5*(nearDepth+farDepth);
        float3 local=offset+step*(distance-mid);
        float surface=captured(flankUV(local,target),0.).a-2.;
        if(surface<mid) nearDepth=mid;
        else farDepth=mid;
    }
    float3 local=offset+step*(distance-farDepth);
    float2 uv=flankUV(local,target);
    float transmission=1.;
    if(frame.lateral.w<0.) {
        // Reject a reflection under a crest, even if the far boat is
        // outside the picture. The depth march is in the boat-to-boat axis.
        float3 end=p+step*(distance-farDepth);
        [unroll] for(int sample=1;sample<=4;sample++) {
            float3 point=lerp(p,end,float(sample)*.25);
            float clearance=point.y-captured(.5+point.xz/16.,.5).z;
            transmission=min(transmission,smoothstep(-.012,.025,clearance));
        }
    }
    // Broaden the footprint with travel and finish. Keep empty samples
    // transparent so the sky survives across the silhouette.
    float radius=clamp(.026*rough*rough*(distance-farDepth)/cosine,.001,.006);
    float4 sum=float4(0.);
    [unroll] for(int j=-1;j<=1;j++) {
        [unroll] for(int k=-1;k<=1;k++) {
            float4 tap=captured(uv+float2(j,k)*radius,0.);
            float weight=(j==0 ? 2. : 1.)*(k==0 ? 2. : 1.);
            sum+=weight*float4(tap.rgb,saturate(tap.a));
        }
    }
    return float4(sum.rgb/max(1.,sum.a),transmission*sum.a*(1./16.)*smoothstep(.22,.46,cosine));
}

// Trace against the solved free surface, including regions outside the
// lens. The atlas stores normal XZ, height and entrained air. It has no
// lighting baked in, so the same capture serves the water mirror.
float4 wakeBounce(float3 p,float3 ray,float rough) {
    if(ray.y>=0.) return float4(0.);
    float fall=max(.035,-ray.y);
    float t=max(0.,p.y)/fall;
    [unroll] for(int i=0;i<2;i++) {
        float2 q=p.xz+ray.xz*t;
        float level=captured(.5+q/16.,.5).z;
        t=lerp(t,max(0.,p.y-level)/fall,.67);
    }
    float2 q=p.xz+ray.xz*t;
    float mask=smoothstep(.0,.14,-ray.y)*(1.-smoothstep(6.,7.95,max(abs(q.x),abs(q.y))));
    if(mask<=0.) return float4(0.);
    float2 uv=.5+q/16.;
    float2 w=float2(.001,.0)+float2(min(.012,t*rough*rough*.018),0.);
    float4 water=captured(uv,.5)*4.;
    water+=captured(uv+w,.5)+captured(uv-w,.5);
    water+=captured(uv+w.yx,.5)+captured(uv-w.yx,.5);
    water*=.125;
    float3 n=float3(water.x,sqrt(saturate(1.-dot(water.xy,water.xy))),water.y);
    float3 r=reflect(ray,n);
    float glint=pow(saturate(dot(r,frame.sun.xyz)),130.);
    float f=.021+.979*pow(1.-saturate(-dot(n,ray)),5.);
    float3 color=lerp(float3(.004,.14,.21),skyline(r,rough),f)+float3(2.,1.,.4)*glint;
    return float4(lerp(color,float3(.64,.89,1.),saturate(water.w*1.42)),mask);
}

#if PRISM_DISPLAY
[[vk::binding(8,0)]] Texture2D<float4> displayMap;
#endif
float3 solid(Surface s,float3 eye) {
#if PRISM_DISPLAY
    if(abs(s.point.w-MatDisplay)<.5)
        return displayMap.SampleLevel(facingFilter,s.paint.xy,0.).rgb;
#endif
    if(frame.lateral.w<0. && (abs(s.point.w-MatMetal)<.5 || (s.point.w>MatEnamel-.5 && s.point.w<MatWindow+.5))) {
        let ray=reflect(normalize(s.point.xyz-eye),normalize(s.normal.xyz));
        float4 bounce=wakeBounce(s.point.xyz,ray,s.normal.w);
        if(frame.centers[0].w>0.) {
            float4 hull=otherVehicle(s.point.xyz,ray,s.normal.w);
            float coverage=hull.a*frame.centers[0].w;
            float remaining=bounce.a*(1.-coverage);
            float opacity=coverage+remaining;
            bounce=float4((hull.rgb*coverage+bounce.rgb*remaining)/max(opacity,.00001),opacity);
        }
        return shadeMaterial(s,eye,bounce);
    }
    float4 bounce=float4(0.);
    if(frame.lateral.w>0. && s.point.w>MatEnamel-.5 && s.point.w<MatWindow+.5)
        bounce=otherVehicle(s.point.xyz,reflect(normalize(s.point.xyz-eye),normalize(s.normal.xyz)),s.normal.w);
    return shadeMaterial(s,eye,bounce);
}
