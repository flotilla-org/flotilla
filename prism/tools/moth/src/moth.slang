#include "../../../crates/world/src/shaders/frame.slang"
#include "../../../crates/world/src/shaders/sunlight.slang"
struct State {float4 clock; float4 pen; float4 bands; float4 pose; float4 tint; float4 size; float4 axisX,axisY,axisZ,origin;}
struct Tile {float4 rect; float4 data; float4 life;}
[[vk::binding(0,1)]] ConstantBuffer<State> state;
[[vk::binding(1,1)]] StructuredBuffer<float> wax;
[[vk::binding(2,1)]] StructuredBuffer<Tile> tiles;
static const float3 brass=float3(.91,.46,.127);
static const float3 jade=float3(.004,.085,.108);
static const float3 ink=float3(.003,.007,.014);
static const float3 cream=float3(.98,.772,.46);
static const float3 hot=float3(.98,.109,.037);
static const float3 light=float3(-.78,.49,.39);
float3 spin(float3 p,float2 a){
    return float3(p.x*a.x-p.z*a.y,p.y*length(a),p.x*a.y+p.z*a.x);
}
bool guest(){return state.origin.w>0.;}
float3 rotateOut(float3 v){
    return state.axisX.xyz*v.x+state.axisY.xyz*v.y+state.axisZ.xyz*v.z;
}
float3 rotateIn(float3 v){
    return float3(dot(v,state.axisX.xyz),dot(v,state.axisY.xyz),dot(v,state.axisZ.xyz));
}
float3 worldNormal(float3 n){
    if(guest())return normalize(rotateOut(spin(n,state.pose.zw)));
    return state.tint.w>0.?normalize(spin(n,state.pose.zw)):n;
}
float3 offset(){return float3(state.pose.x,0.,state.pose.y);}
float3 toWorld(float3 p){
    let v=spin(p,state.pose.zw)+offset();
    return guest()?state.origin.xyz+state.origin.w*rotateOut(v):v;
}
float3 toLocal(float3 p){
    if(guest())p=rotateIn(p-state.origin.xyz)/state.origin.w;
    let a=state.pose.zw;
    return spin(p-offset(),float2(a.x,-a.y)/dot(a,a));
}
float original(float2 p){
    let uv=clamp((p/state.size.x+float2(8,6))*64.,0.,float2(1022,766));
    let i=uint(uv.x)+1024u*uint(uv.y);
    let f=frac(uv);
    return state.size.x*lerp(lerp(wax[i],wax[i+1],f.x),lerp(wax[i+1024],wax[i+1025],f.x),f.y);
}
// Musical growth is a reversible skin around the authored surface.
// Clamp the offset inside the stored distance band and fade at board edges.
float field(float2 p){
    let d=original(p);
    let b=state.bands;
    if(b.x+b.y==0.)return d;
    let margin=min(7.94*state.size.x-abs(p.x),5.94*state.size.x-abs(p.y));
    let wave=.5+.5*cos(abs(p.x)*2.2+p.y*1.7-b.w*4.);
    let reach=.65*b.x+.24*b.y*wave;
    return max(d-min(reach,max(margin,0.)),-1.);
}
Tile tile(float2 p){
    let c=uint2(clamp(floor(p/.625)+float2(24,20),0.,float2(47,39)));
    return tiles[c.x+c.y*48];
}
float box(float2 p,float2 h){
    let q=abs(p)-h;
    return length(max(q,0.))+min(max(q.x,q.y),0.);
}
float bevel(float x,float y,float r){
    let p=float2(x,y)+r;
    return min(max(p.x,p.y),0.)+length(max(p,0.))-r;
}
float2 nearer(float2 a,float d,float id){return d<a.x?float2(d,id):a;}
float2 model(float3 p){
    let q=p.xz;
    let r=length(q);
    let rim=field(q);
    var hit=float2(bevel(rim,abs(p.y+.224)-.224,.105),1.);
    hit=nearer(hit,bevel(r-1.25,abs(p.y+.15)-.31,.06),2.);
    hit=nearer(hit,bevel(r-1.147,abs(p.y-.17)-.05,.028),3.);
    // Turned foot and bearing below the rotating sphere.
    hit=nearer(hit,bevel(r-.285,abs(p.y-.235)-.036,.012),2.);
    hit=nearer(hit,bevel(r-.182,abs(p.y-.274)-.032,.011),2.);
    let t=tile(q);
    let k=t.data.x;
    if(k==0.)return hit;
    // March each emerging part in its own local coordinates. Its centre
    // stays pinned as the enamel rises out of the plate.
    let growth=t.life.x;
    let a=(q-t.rect.xy)/growth;
    let height=p.y/growth;
    var part=float2(10.,0.);
    let h=t.rect.zw;
    let u=t.data.y;
    let d=box(a,h-.099)-.078;
    part=nearer(part,bevel(d,abs(height-.024)-.045,.029),4.);
    if(k<=2.){
        let b=k==1.?a:a.yx;
        let z=k==1.?h:h.yx;
        let v=(u*2.-1.)*z.y*.70;
        // Cut the well into the switch plate, leaving a chamfer at the lip.
        let slot=box(b,float2(.028,z.y*.71))-.029;
        let well=max(slot-max(0.,height-.054)*.45,.034-height);
        if(-well>part.x)part=float2(-well,9.);
        let stem=box(b-float2(0,v),float2(.021,.039))-.008;
        part=nearer(part,bevel(stem,abs(height-.068)-.043,.006),2.);
        let cap=box(b-float2(0,v),float2(z.x*.69,.107))-.035;
        part=nearer(part,bevel(cap,abs(height-.177)-.09,.036),5.);
    }else if(k==3.){
        let rho=length(a);
        part=nearer(part,bevel(rho-h.x*.71,abs(height-.165)-.12,.032),6.);
        part=nearer(part,bevel(rho-h.x*.57,abs(height-.282)-.03,.018),7.);
    }else{
        part=nearer(part,bevel(box(a,h-.182)-.083,abs(height-.114)-.09+.031*step(.5,u),.054),8.);
    }
    return nearer(hit,max(part.x*growth,rim+.012),part.y);

}
float line(float d,float radius){return 1.-smoothstep(radius-.006,radius+.006,abs(d));}
float marks(float a,float n){return abs(frac(a*n/6.2831853+.5)-.5);}
// Box filter a narrow engraving in its own units. Unlike smoothstep,
// coverage falls with line width once both edges fit in one pixel.
float stroke(float d,float radius,float footprint){
    let width=max(footprint,.0001);
    return saturate(min(2.*radius,radius+.5*width-abs(d))/width);
}
// Below two pixels per division, blend towards mean metal coverage.
// The weight is continuous across both the wrap and the scale change.
float scaleMark(float x,float radius,float periods){
    let w=clamp(periods,.001,.5);
    return lerp(stroke(x,radius,w),2.*radius,saturate(periods*2.-1.));
}
float graduation(float angle,float count,float radius,float arcFootprint){
    return scaleMark(marks(angle,count),radius,arcFootprint*count/6.2831853);
}
float3 paint(float3 p,float id,float pitch){
    let detail=1.-smoothstep(.018,.042,pitch);
    let q=p.xz;
    let t=tile(q);
    let a=(q-t.rect.xy)/max(t.life.x,.001);
    let h=t.rect.zw;
    let k=t.data.x;
    let u=t.data.y;
    let theme=t.data.z;
    let localPitch=pitch/max(t.life.x,.001);

    let glow=lerp(float3(.02,2.7,1.6),float3(4.,.38,.025),state.clock.z);
    let pigment=state.tint.w>0.?state.tint.xyz:jade;
    let accent=theme<.28?hot:theme<.65?cream:pigment*1.8;
    if(id==1.){
        let d=field(q);
        var c=lerp(pigment*.33,pigment,step(-.24,p.y));
        // Two gold inlays separated by .043 of enamel. Fuse their
        // widths at the area-weighted centre as the gap disappears.
        let merge=smoothstep(.0215,.0645,pitch);
        let fine=stroke(d+.133,.015,pitch)+stroke(d+.198,.007,pitch);
        let trim=lerp(fine,stroke(d+.154,.022,pitch),merge);
        c=lerp(c,brass,saturate(line(p.y+.27,.025)+trim));
        c+=brass*.35*stroke(d+.31,.006,pitch);
        let b=state.bands;
        if(b.x+b.y+b.z>0.){
            let phase=abs(q.x)*1.7+q.y*1.3-b.w*5.;
            let lightBand=lerp(float3(.03,1.8,1.4),float3(1.4,.09,.63),.5+.5*sin(phase));
            let growth=smoothstep(-.04,.04,original(q));
            c+=lightBand*(growth*(.07+.32*b.x)+b.z*(line(d+.095,.026)+.4*exp(-7.*abs(d+.1))));
            c+=lightBand*growth*line(frac(d*6.+b.w*1.8)-.5,.052)*.4;
        }
        if(state.clock.x>0. && abs(q.x)>3.51 && d<-.21){
            // Arc length along the two half circles and straight rails.
            let v=float2(max(abs(q.x)-4.,0.),q.y);
            let along=atan2(v.x,v.y)*1.81+min(abs(q.x),4.);
            let bead=float2(length(v)-1.81,frac(along/.243)-.5);
            let radius=length(bead*float2(1.,.243));
            let chase=pow(.5+.5*cos(along*1.69-state.clock.y*3.),6.);
            c+=brass*line(radius-.084,.009)+glow*line(radius,.053)*(.07+2.*chase);
        }
        return c;
    }
    if(id==2.)return brass;
    if(id==3.){
        let r=length(q);
        let angle=atan2(q.y,q.x);
        // Rose-engine engraving between the two chapter rings.
        let rose=.715+.147*cos(12.*angle);
        let cut=line(r-rose,.009)+line(r-(1.43-rose),.009);
        let face=ink+float3(.032,.008,.001)+brass*.22*cut*detail;
        let arc=pitch/max(.5,r);
        let ring=stroke(r-.91,.009,pitch)+stroke(r-.52,.008,pitch);
        // As minute marks merge, shift their emphasis to the twelve hours.
        let blend=smoothstep(.021,.085,arc);
        let minute=graduation(angle,60.,.085,arc)*(1.-blend);
        let hour=graduation(angle,12.,lerp(.141/5.,.112,blend),arc);
        let ticks=max(hour*smoothstep(.945-.046*blend-.5*pitch,.945-.046*blend+.5*pitch,r),
                      minute*smoothstep(1.-.5*pitch,1.+.5*pitch,r));
        return lerp(face,brass,saturate(ring+ticks));
    }
    if(id==9.){
        let b=k==1.?a:a.yx;
        let z=k==1.?h:h.yx;
        let y=b.y/z.y;
        return ink*.15+brass*.29*smoothstep(.044,.058,abs(b.x))
             +glow*step(y,1.4*u-.7)*step(abs(y),.72)*line(b.x,.023);
    }
    if(id==4.){
        let d=box(a,h-.099)-.078;
        var c=theme<.27?pigment*.72:ink*1.45;
        c=lerp(c,t.data.w>1.?glow*2.:t.data.w>0.?float3(2.,.42,.05):brass*.66,line(d+.026,.01));
        if(k<=2.){
            let b=k==1.?a:a.yx;
            let z=k==1.?h:h.yx;
            let y=b.y/z.y;
            let slot=box(b,float2(.023,z.y*.71))-.026;
            c=lerp(c,float3(.001),step(slot,0.));
            c+=cream*step(abs(y),.74)*stroke(abs(b.x)-z.x*.60,.045,localPitch)*scaleMark(abs(frac(y*7.+.5)-.5),.067+.052*saturate(localPitch*7./z.y),localPitch*7./z.y);

            let meter=sin(state.clock.y*2.+theme*15.)*.27+u-.5;
            c+=glow*step(y,meter)*step(abs(y),.74)*stroke(b.x+z.x*.60,.05,localPitch)*scaleMark(abs(frac(y*7.+.5)-.5),.106+.052*saturate(localPitch*7./z.y),localPitch*7./z.y);
        }
        if(k==3.){
            let angle=atan2(a.x,a.y);
            c+=step(abs(angle),2.59)*line(length(a)-.834*h.x,.039)*graduation(angle,33.,.116,localPitch/max(.01,length(a)))*(angle<5.*u-2.5?glow:cream*.64);
        }
        return c;
    }
    if(id==5.){
        let y=k==1.?a.y:a.x;
        let z=k==1.?h.y:h.x;
        let d=y-(u*2.-1.)*z*.70;
        return lerp(accent,ink,line(d,.017)+.4*line(abs(d)-.073,.008));
    }
    if(id==6.)return brass*(.55+.45*(1.-graduation(atan2(a.x,a.y),45.,.23,localPitch/max(.01,length(a)))));
    if(id==7.){
        let ang=(u-.5)*5.;
        let b=float2(sin(ang),cos(ang));
        let l=length(a)/h.x;
        return lerp(theme<.5?pigment:ink,cream,line(dot(a,b.yx*float2(-1,1)),.018)*step(.16*h.x,dot(a,b)))+brass*line(l-.17,.022);
    }
    return (u>.5?accent:accent*.26)+line(length(a)-.061,.012)*(u>.5?glow:ink);
}
float3 enamel(float3 c,float3 n,float3 v,float visibility){
    let r=reflect(-v,n);
    let rim=pow(1.-saturate(dot(n,v)),4.);
    let strip=smoothstep(.93,.99,dot(r,normalize(float3(-.64,.57,.48))));
    let soft=pow(saturate(dot(r,normalize(float3(.35,.48,.79)))),12.);
    let fres=lerp(.012,.52,rim);
    // Retain the instrument's softbox as a local fill when viewed against the sun.
    let fill=guest()?.48*saturate(dot(n,worldNormal(light))):0.;
    return c*(.12+fill+1.34*saturate(dot(n,guest()?frame.sun.xyz:light))*visibility)+
        (fres+c*.082)*(6.*strip*visibility+soft*.64+float3(.32,.58,.76)*smoothstep(-.2,.58,r.y));
}
// The same author geometry is also submitted to the single-sample water lenses.
float3 reflectY(float3 p,uint mode){
    if(mode==1u)p.y=2.*frame.waterPlane.x-p.y;
    return p;
}
float coverage(float y,uint mode){
    let depth=frame.waterPlane.x-y;
    if(mode==1u){if(depth>0.) discard;return 1.;}
    if(mode==2u){if(depth < -frame.waterPlane.y) discard;return depth;}
    return 0.;
}
struct Screen{float4 clip:SV_Position;float2 ndc:TEXCOORD0;nointerpolation uint mode:TEXCOORD1;}
[shader("vertex")]
Screen cover(uint v:SV_VertexID,uint mode:SV_InstanceID){
    let p=float2(float((v<<1u)&2u),float(v&2u))*2.-1.;
    return Screen(float4(p,1.,1.),p,mode);
}
struct Pixel{float4 colour:SV_Target;float depth:SV_Depth;}
[shader("fragment")]
Pixel studio(Screen o){
    let farPoint=frame.inverseCamera.apply(float4(o.ndc,1.,1.));
    let eye=toLocal(reflectY(frame.eye.xyz,o.mode));
    var dir=farPoint.xyz-frame.eye.xyz*farPoint.w;
    if(o.mode==1u)dir.y=-dir.y;
    let ray=normalize(spin(guest()?rotateIn(dir):dir,state.pose.zw*float2(1.,-1.)));
    let radiansPerPixel=max(length(ddx(ray)),length(ddy(ray)));
    var p=eye+ray*((.34-eye.y)/ray.y);
    if(guest()){
        // Enter the local volume from any side, including grazing lenses.
        let safe=select(abs(ray)<.000001,float3(.000001),ray);
        let lo=(float3(-8.,-.46,-6.)*float3(state.size.x,1.,state.size.x)-eye)/safe;
        let hi=(float3(8.,.34,6.)*float3(state.size.x,1.,state.size.x)-eye)/safe;
        let entry=min(lo,hi);
        let exit=max(lo,hi);
        let t=max(0.,max(entry.x,max(entry.y,entry.z)));
        if(t>min(exit.x,min(exit.y,exit.z)))discard;
        p=eye+ray*t;
    }
    var id=0.;
    for(int i=0;i<64;i++){
        let m=model(p);
        if(m.x<.0015){id=m.y;break;}
        // Never march past the lip of a taller neighbouring control.
        let cell=frac(p.xz/.625);
        let next=abs((step(0.,ray.xz)-cell)*.625)/(abs(ray.xz)+.00001);
        p+=ray*min(m.x/(1.+.34*state.bands.y),min(next.x,next.y)+.006);
        if(p.y<-.46||(guest()&&p.y>.341))break;
    }
    var c=float3(0.);
    let sun=guest()?normalize(spin(rotateIn(frame.sun.xyz),state.pose.zw*float2(1.,-1.))):
        (state.tint.w>0.?normalize(toLocal(light+offset())):light);
    if(id==0.){
        if(guest())discard;
        p=eye+ray*((-.61/length(state.pose.zw)-eye.y)/ray.y);
        let q=p.xz;
        let d=min(field(q+sun.xz*.47),length(q)-1.3);
        let ao=smoothstep(-.34,.49,d);
        let desk=toWorld(p).xz;
        let grid=length(frac(desk*1.6+.5)-.5);
        c=float3(.016,.024,.044)*(.11+.89*ao)*(.23+1.32*exp(-.022*dot(desk+3.,desk+3.)));
        c+=.023*line(grid,.022)*ao;
        if(state.tint.w>0.){
            // A fixed astrolabe under the travelling instrument.
            let radius=length(desk);
            let angle=atan2(desk.y,desk.x);
            let dial=line(radius-6.82,.008)+line(radius-7.28,.011)+line(radius-7.39,.006);
            let ticks=line(radius-7.,.09+.087*step(marks(angle,24.),.06))*step(marks(angle,144.),.055);
            let arc=pow(.5+.5*cos(angle*3.-state.bands.w*.6),6.);
            c+=ao*(brass*.12+state.tint.xyz*arc*.87)*(dial+ticks);
            let sky=frac(desk*.54)-.5;
            let idCell=floor(desk*.54);
            let spark=frac(52.982*frac(dot(idCell,float2(.06711,.00583))));
            let delta=abs(sky-(frac(spark*float2(55.3,76.9))-.5)*.75);
            let glint=pow(.5+.5*sin(spark*84.+state.bands.w*2.),3.);
            c+=ao*cream*(.06+glint)*exp(-42.*length(delta))*(1.+state.bands.z*2.);
        }
    }else{
        let e=float2(.0025,0.);
        let n=normalize(float3(model(p+e.xyy).x-model(p-e.xyy).x,model(p+e.yxy).x-model(p-e.yxy).x,model(p+e.yyx).x-model(p-e.yyx).x));
        var vis=1.;
        var t=.018;
        if(state.clock.w>0.){
            for(int j=0;j<16;j++){
                let d=model(p+n*.009+sun*t).x;
                vis=min(vis,3.7*d/t);
                t+=clamp(d,.019,.15);
                if(p.y+t*(guest()?sun.y:.49)>.33)break;
            }
        }
        let ao=saturate(.18+.82*model(p+n*.14).x/.14);
        let spot=exp(-.04*dot(p.xz+float2(2.,-1.),p.xz+float2(2.,-1.)));
        if(guest())vis*=visibility(toWorld(p),worldNormal(n));
        let pitch=radiansPerPixel*length(p-eye);
        let surface=paint(p,id,pitch/max(.25,abs(ray.y)));
        var finish=n;
        // Chase the dial cap on a lathe, fade tool marks on small projections.
        if(id==7. && n.y>.95){
            let t=tile(p.xz);
            let a=p.xz-t.rect.xy;
            let r=length(a);
            let tool=sin(r*132.)*.066+sin(r*69.)*.047;
            let slope=(tool*(1.-smoothstep(.012,.024,pitch))+.09*r)*smoothstep(.06,.12,r);
            finish=normalize(n+float3(a.x,0.,a.y)*(slope/max(r,.01)));
        }
        c=enamel(surface,worldNormal(finish),worldNormal(-ray),saturate(vis))*ao*(.42+.86*spot);
        if(id==9.)c+=surface*.44;
        if(id>=4.){
            let g=tile(p.xz).life.x;
            let heat=4.*g*(1.-g)*(state.tint.w>0.?1.:.10);
            let edge=box(p.xz-tile(p.xz).rect.xy,tile(p.xz).rect.zw*g);
            c+=float3(1.9,.47,.057)*heat*(.06+.85*exp(-32.*abs(edge))+.33*pow(1.-abs(n.y),2.));
        }
        let core=length(p.xz);
        c+=float3(1.4,.24,.025)*exp(-3.9*core)*(.6+state.clock.z);
        if(id==3.) {
            let hand=atan2(p.z,p.x)-state.clock.y;
            c+=float3(2.,.51,.06)*line(sin(hand)*core,.012)*step(0.,cos(hand));
        }
    }
    let cursor=eye.xz+ray.xz*(-eye.y/ray.y);
    c+=line(length(cursor-state.pen.xy)-state.pen.z,.014)*state.pen.w*cream;
    let point=toWorld(p);
    let clip=frame.camera.apply(float4(reflectY(point,o.mode),1.));
    if(guest()&&(clip.w<=0.||clip.z<0.||clip.z>clip.w))discard;
    return Pixel(float4(c,coverage(point.y,o.mode)),clip.z/clip.w);
}
struct V{float3 p:POSITION;float3 n:NORMAL;float3 c:COLOR;}
struct Surface{float4 clip:SV_Position;float3 p:TEXCOORD0;float3 n:TEXCOORD1;float3 c:TEXCOORD2;nointerpolation uint mode:TEXCOORD3;}
[shader("vertex")]
Surface place(V v,uint mode:SV_InstanceID){return Surface(frame.camera.apply(float4(reflectY(toWorld(v.p),mode),1.)),v.p,v.n,v.c,mode);}
[shader("fragment")]
float4 jewellery(Surface v):SV_Target{
    let n=normalize(v.n);
    let delta=float3(0.,.79,0.)-v.p;
    let lit=enamel(v.c,worldNormal(n),normalize(reflectY(frame.eye.xyz,v.mode)-toWorld(v.p)),guest()?visibility(toWorld(v.p),worldNormal(n)):1.);
    let detail=1.-smoothstep(.024,.057,max(length(ddx(v.p)),length(ddy(v.p))));
    var c=lit+float3(1.,.28,.038)*(.09+state.clock.z)*saturate(dot(n,normalize(delta)))*.6;
    if(dot(n,delta)<-.29 && dot(delta,delta)<.18){
        let az=atan2(n.z,n.x)-state.clock.y;
        let spiral=sin(8.*az+5.*n.y);
        let heat=.5+.5*spiral*(1.-n.y*n.y);
        let band=line(n.y,.045)+line(abs(n.y)-.69,.022);
        let vein=1.-smoothstep(.03,.14,marks(az,8.)*length(n.xz));
        let fire=float3(1.,.23+.22*heat,.036)*(.45+state.clock.z);
        let etched=lerp(lit*(.42+.52*heat)+fire,brass*.5+lit*.09,saturate(band+vein));
        c=lerp(lit+fire,etched,detail);
    }
    return float4(c,coverage(toWorld(v.p).y,v.mode));
}

// The sun sees the animated outline at the centre of the backing plate.
// A separate mesh pass casts the mechanism with its actual moving geometry.
struct Wing { float4 clip:SV_Position; float2 local:TEXCOORD0; }
[shader("vertex")]
Wing wing(uint id:SV_VertexID){
    let corner=float2((id==1u||id>=4u)?1.:-1.,(id==2u||id==3u||id==5u)?1.:-1.);
    let q=corner*float2(8.,6.)*state.size.x;
    return Wing(frame.light.apply(float4(toWorld(float3(q.x,-.224,q.y)),1.)),q);
}
[shader("fragment")]
void outline(Wing input){
    if(min(field(input.local),length(input.local)-1.25)>0.)discard;
}
[shader("vertex")]
float4 mechanism(V v):SV_Position{
    return frame.light.apply(float4(toWorld(v.p),1.));
}
