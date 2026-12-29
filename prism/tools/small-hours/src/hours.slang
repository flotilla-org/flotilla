#include "../../../crates/world/src/shaders/lens.slang"
#include "../../../crates/world/src/shaders/sunlight.slang"
#include "hours_grid.slang"
#include "palette.slang"
// Small Hours. One creature, drawn at five scales. Each sits on the tongue of
// the next. Lengths below are in the creature's own height unless noted.
static const float PI=3.14159265;
static const float SECONDS=27.5;       // every idle motion completes whole turns in one loop
static const float K=10.;             // a mouth is ten creatures tall
static const float3 SEAT=float3(0.,.30,-.02); // where the smaller one sits
static const float SLIT=.14;          // half the closed mouth is twice this
static const float3 MID=float3(0.,.50,0.);
static const float3 GIRTH=float3(.52,.49,.46);
static const float SHELL=.88;

struct Level{
    float4 place; // origin and scale in camera space
    float4 mouth; // closure (1 slit, 0 round), growth, pitch, light reach
    float4 body;  // stretch, width, lean, arm raise
    float4 face;  // lid, squeeze, look x, look y
    float4 beat;  // held clock, seconds since its passenger yawned, breath, own yawn clock
    float4 cap;   // lift, sway, lip pout, creature kind
    float4 spin;  // cosine and sine of the roll on the page, then relative to the holder
}
[[vk::binding(0,1)]] StructuredBuffer<Level> levels;

struct Surface{
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;      // camera space
    float3 n:TEXCOORD1;
    float4 at:TEXCOORD2;     // material coordinates
    float3 q:TEXCOORD3;      // creature space of the level that owns this world
    nointerpolation uint3 id:TEXCOORD4; // world level, material, hull
}
float3 roll(float3 p,float2 r){return float3(p.x*r.x-p.y*r.y,p.x*r.y+p.y*r.x,p.z);}
uint kind(uint l){return uint(levels[l].cap.w+.5);}
float hash(float n){return frac(sin(n*127.1+3.7)*43758.5453);}
float hash2(float2 p){
    var q=frac(p.xyx*float3(.1031,.1030,.0973));
    q+=dot(q,q.yzx+33.33);
    return frac((q.x+q.y)*q.z);
}
// A yawn arriving: one tall stretch, then a settling wobble.
float caught(float t){
    if(t<=0.) return 0.;
    return smoothstep(0.,.35,t)*exp(-1.7*t)*(1.+.9*sin(t*9.-.8))*1.25;
}
// ---- Skin. Joukowski opens a slit into a circle without tearing the face.
// Square-root growth preserves area, so the features crowd out of the way.
float2 face(Level l,float rho,float th){
    let c=l.mouth.x;
    let r=sqrt(rho*rho+l.mouth.y*l.mouth.y);
    var p=SLIT*float2((r+c/rho)*cos(th),(r-c/rho)*sin(th));
    let near=exp(-.35*(rho-1.));
    // Leave a chin below and a brow above, however wide it goes.
    p.y*=1.-(p.y<0.?.24:.30)*(1.-c)*exp(-.10*(rho-1.));
    p.y+=near*(.9*c*(1.-1.5*l.face.z)*(p.x*p.x-.03)+.035*l.cap.z*cos(th*2.));
    return p;
}
float3 onto(Level l,float2 p,float shell){
    let r=max(length(p),1e-5);
    let a=2.*atan(.5*r);
    var d=float3(sin(a)*p/r,cos(a));
    let s=sin(l.mouth.z); let c=cos(l.mouth.z);
    d=float3(d.x,d.y*c+d.z*s,d.z*c-d.y*s);
    var q=d*GIRTH*shell;
    q.xz*=1.-.16*d.y+.05*d.y*d.y;
    // A beanbag below the waist: squarer than a sphere, so it can sit.
    if(d.y<0.){let f=-d.y; q.xz*=pow(1.-f*f*f*.999,.3333)/sqrt(max(1e-3,1.-f*f*.999));}
    q.y=MID.y+q.y;
    if(shell>.95){let low=.025; let h=max(.07-abs(q.y-low),0.)/.07; q.y=max(q.y,low)+h*h*.07*.25;}
    q.x*=l.body.y; q.z*=lerp(1.,l.body.y,.6);
    // Stretch the crown. The seat of the body stays on the ground.
    q.y=q.y*lerp(1.,l.body.x,smoothstep(0.,.5,q.y));
    q.x+=l.body.z*q.y*q.y;
    return q;
}
static const float LIP0=float(SKIN_OUTER);
static const float LIP1=float(SKIN_OUTER+SKIN_LIP);
static const float ROWS=float(SKIN_OUTER+SKIN_LIP+SKIN_INNER);
float rhoOf(float w){return 1.+2.*tan(.4998*PI*pow(w,1.25))/SLIT;}
float3 skinAt(Level l,float th,float v){
    if(v<=LIP0) return onto(l,face(l,rhoOf(1.-v/LIP0),th),1.);
    if(v>=LIP1) return onto(l,face(l,rhoOf((v-LIP1)/float(SKIN_INNER)),th),SHELL);
    let t=(v-LIP0)/float(SKIN_LIP);
    let f=face(l,1.,th);
    let open=1.-l.mouth.x;
    let thick=lerp(.045,.15,saturate(open));
    let inward=-normalize(f+float2(1e-5,0.));
    return onto(l,f+inward*thick*sin(PI*t)*saturate(open+.15),lerp(1.,SHELL,t)+.05*sin(PI*t));
}
Surface pose(uint l,float3 q,float3 n,uint world,float3 inWorld,float4 at,uint mat,bool hull,float weight){
    let L=levels[l];
    Surface o;
    o.p=roll(q*L.place.w+L.place.xyz,L.spin.xy);
    o.n=normalize(roll(n,L.spin.xy)+float3(0.,1e-9,0.));
    o.clip=frame.camera.apply(float4(o.p,1.));
    if(hull){
        // A pen, not a scale. The line is so many pixels until the creature
        // is too small to carry it. It boils only when the drawing changes.
        let e=frame.camera.apply(float4(o.p+o.n*.001*L.place.w,1.));
        var dir=e.xy/e.w-o.clip.xy/o.clip.w;
        let px=float2(1./frame.motion.z,1./frame.motion.w);
        dir*=px;
        dir/=max(length(dir),1e-9);
        let size=L.place.w/max(o.clip.w,1e-4)*px.y; // creature height in pixels, roughly
        let boil=.82+.36*hash2(float2(floor(at.x*3.)+float(mat)*7.,floor(at.y*3.)+floor(L.beat.x*6.)));
        let pen=min(px.y*.0046,size*.016)*weight*boil;
        o.clip.xy+=dir*pen*2./px*o.clip.w;
        o.clip.z+=.0004*o.clip.w*min(1.,L.place.w);
    }
    o.at=at;
    o.q=inWorld;
    o.id=uint3(world,mat,hull?1u:0u);
    return o;
}
// Inside surfaces live in this level's world. Outside ones live in the next.
Surface inside(uint l,float3 q,float3 n,float4 at,uint mat,bool hull,float w){return pose(l,q,n,l,q,at,mat,hull,w);}
Surface outside(uint l,float3 q,float3 n,float4 at,uint mat,bool hull,float w){return pose(l,q,n,l+1u,roll(q,levels[l].spin.zw)/K+SEAT,at,mat,hull,w);}
static const uint SKIN=0u,LIP=1u,LINING=2u,TONGUE=3u,LOWER=4u,UPPER=5u,BUD=6u,STEM=7u,
    DROP=8u,STALK=9u,LIMB=10u,FOOT=11u,CAP=12u,POM=13u,EAR=14u,BALL=15u;

Surface skinV(uint v,uint i){
    let l=i/2u;
    let L=levels[l];
    let th=2.*PI*float(v%(SKIN_COLS+1u))/float(SKIN_COLS);
    // Each seam is drawn twice. A flat material ID follows the first vertex of
    // a triangle, so a shared row would give the lip a saw edge.
    let raw=v/(SKIN_COLS+1u);
    let zone=raw<=SKIN_OUTER?0u:raw<=SKIN_OUTER+SKIN_LIP+1u?1u:2u;
    let row=float(raw-zone);
    let q=skinAt(L,th,row);
    let da=skinAt(L,th+.004,row)-skinAt(L,th-.004,row);
    let db=skinAt(L,th,min(ROWS,row+.06))-skinAt(L,th,max(0.,row-.06));
    var n=cross(da,db);
    if(row<1.||row>ROWS-1.) n=float3(0.,0.,row<1.?-1.:1.);
    n=normalize(n+1e-12);
    if(zone==0u){
        let w=1.-row/LIP0;
        let rho=rhoOf(w);
        // Rest position on the face. Decals stay with the skin they are drawn on.
        let rest=SLIT*float2((rho+1./rho)*cos(th),(rho-1./rho)*sin(th));
        return outside(l,q,n,float4(rest,w,th),SKIN,(i&1u)>0u,1.);
    }
    if(zone==1u) return outside(l,q,n,float4((row-LIP0)/float(SKIN_LIP),th,0.,0.),LIP,(i&1u)>0u,.8);
    let w=(row-LIP1)/float(SKIN_INNER);
    return inside(l,q,n,float4(w,th,0.,0.),LINING,(i&1u)>0u,.4);
}
// ---- The hill
float3 hill(Level l,float2 d){
    let r=length(d);
    let t=l.beat.y-r*1.5;
    let swell=.010*sin(t*6.)*smoothstep(0.,.5,t)*exp(-1.8*max(t,0.))*smoothstep(.12,.5,r);
    return float3(d.x*.325,SEAT.y-.150*pow(r,2.3)-.9*pow(max(0.,r-.86),2.)+swell,d.y*(d.y>0.?.285:.37)+SEAT.z);
}
Surface tongueV(uint v,uint i){
    let l=i/2u;
    let L=levels[l];
    let a=2.*PI*float(v%(TONGUE_COLS+1u))/float(TONGUE_COLS);
    let r=1.06*float(v/(TONGUE_COLS+1u))/float(TONGUE_ROWS);
    let d=r*float2(cos(a),sin(a));
    let n=cross(hill(L,d+float2(0.,.01))-hill(L,d-float2(0.,.01)),hill(L,d+float2(.01,0.))-hill(L,d-float2(.01,0.)));
    return inside(l,hill(L,d),n,float4(d,r,0.),TONGUE,(i&1u)>0u,1.);
}
// ---- The mountains
float3 hinge(float3 q,float a){
    let c=float3(0.,.36,-.30);
    let s=sin(a); let k=cos(a);
    let d=q-c;
    return c+float3(d.x,d.y*k-d.z*s,d.z*k+d.y*s);
}
float3 power(float3 d,float e){return sign(d)*pow(abs(d)+1e-6,float3(e));}
Surface toothV(uint v,uint i){
    let l=i/(2u*TEETH);
    let j=(i/2u)%TEETH;
    let L=levels[l];
    let up=j>=TEETH/2u;
    let k=float(j%(TEETH/2u));
    let n=float(TEETH/2u);
    let b=((k+.5)/n*2.-1.)*(up?1.75:2.35);
    let s=hash(k*3.1+(up?40.:0.)+float(kind(l))*9.);
    let back=smoothstep(.9,2.2,abs(b));
    let long=2.*PI*float(v%(TOOTH_COLS+1u))/float(TOOTH_COLS);
    let lat=PI*(float(v/(TOOTH_COLS+1u))/float(TOOTH_ROWS)-.5);
    let d=float3(cos(lat)*cos(long),sin(lat),cos(lat)*sin(long));
    let tall=lerp(.082,.098,s)+back*(.022+.050*s);
    var size=float3(up?.0325:.057+.012*back,tall,up?.036:.044+.022*back);
    // The top row reads as a proscenium. Paired incisors for the
    // rabbit, scalloped points for the frog, a gap for the sleeper.
    let owner=kind(l);
    if(up){
        if(owner==1u) size.y*=abs(b)<.22?1.24:.84;
        if(owner==2u) size.y*=.84+.32*abs(sin(5.*b));
        if(owner==3u) size.y*=.78+.41*frac(.5*k+.23);
        if(owner==0u&&abs(b-.375)<.01) size.y*=.65;
    }
    let base=float3((up?.300:.345)*sin(b),up?.685:.190,-.050+(up?.290:.325)*cos(b));
    // Seconds since the yawn reached this tooth, by distance from its source.
    let late=L.beat.y-K*length(base-SEAT)*.38;
    let w=caught(late)*(up?.4:smoothstep(1.2,1.9,abs(b)));
    size.y*=1.+.34*w; size.xz*=1.-.10*w;
    let exponent=up&&owner==2u?.88:.62;
    var q=power(d,exponent)*size;
    q.xz*=1.-(up?-1.:1.)*.13*q.y/size.y;
    if(up&&owner==2u) q.xz*=1.+.34*d.y;
    var m=power(d,2.-exponent)/size;
    if(!up) q.y+=size.y*.34*w;
    let cs=cos(b); let sn=sin(b);
    q=float3(q.x*cs+q.z*sn,q.y,q.z*cs-q.x*sn)+base;
    m=float3(m.x*cs+m.z*sn,m.y,m.z*cs-m.x*sn);
    let gape=saturate(1.-L.mouth.x);
    let turn=up?-.12*gape:.02*gape;
    q=hinge(q,turn);
    if(up) q.y+=.10*(L.body.x-1.)/.2*gape;
    m=hinge(m+float3(0.,.36,-.30),turn)-float3(0.,.36,-.30);
    return inside(l,q,m,float4(long,lat,late,b),up?UPPER:LOWER,(i&1u)>0u,1.);
}
// ---- The trees
Surface budV(uint v,uint i){
    let l=i/(2u*BUDS);
    let j=float((i/2u)%BUDS);
    let L=levels[l];
    let seed=j+100.*float(kind(l));
    let r=sqrt((j+3.)/float(BUDS+3u))*.97;
    let a=j*2.39996+.6*hash(seed);
    var d=r*float2(cos(a),sin(a));
    // Keep the broad harbour crowns either side of the passenger's feet.
    if(kind(l)==3u&&d.y>0.){
        let clear=smoothstep(.22,.44,d.y)*(1.-smoothstep(.72,.91,d.y));
        d.x+=sign(d.x)*clear*max(.25-abs(d.x),0.);
    }
    let foot=hill(L,d);
    let path=abs(d.x-.16*sin(d.y*4.2)*saturate(d.y*2.));
    var grow=smoothstep(.27,.34,r)*smoothstep(.17,.25,path+(d.y<0.||r>.75?1.:0.));
    let tall=grow*lerp(.020,.047,hash(seed+5.))*(1.-.25*r);
    let late=L.beat.y-K*.4*r*.38;
    let w=caught(late);
    let row=float(v/(BUD_COLS+1u))/float(BUD_ROWS);
    let long=2.*PI*float(v%(BUD_COLS+1u))/float(BUD_COLS);
    let stem=saturate(row/.4);
    let head=saturate((row-.4)/.6)*PI;
    let plump=tall*lerp(.30,.46,hash(seed+9.))*(1.+.35*w);
    var h=row<.4?stem*.62:.62+.38*(1.-cos(head))*.9;
    var rad=row<.4?tall*lerp(.12,.07,stem):plump*sin(head)+tall*.05*(1.-row);
    // Each hill grows a different silhouette. Use the same latitudes
    // for the stems so even the drooping caps still swing with the gust.
    if(row>=.4){
        let k=kind(l);
        let t=(row-.4)/.6;
        if(k==0u){
            h=.62+.48*t*t;
            rad=1.38*plump*sin(head)*(.78+.65*t);
        }else if(k==2u){
            h=.62+1.08*t;
            rad=plump*min(1.,9.*t)*(1.-t)*(1.32+.21*sin(4.*PI*t));
        }else if(k==3u){
            h=.62+.99*(1.-cos(head))*.5;
            rad=plump*sin(head)*(.80-.29*cos(2.*head))*(1.+.18*cos(5.*long));
        }
    }
    let grown=tall*(1.+.75*w);
    // Breath drags the crowns toward the sleeper, then blows them flat.
    let gust=L.beat.z*exp(-1.6*r)*(.8+.4*hash(seed+2.));
    let sway=.10*sin(L.beat.x*PI*16./SECONDS+seed)+.0;
    let lean=float3(d.x/r*gust+sway*.4,0.,d.y/r*gust)*h*h*grown*1.2;
    let n=float3(cos(long),row<.4?0.:-cos(head)*1.1,sin(long));
    let q=foot+float3(rad*cos(long),h*grown,rad*sin(long))+lean;
    return inside(l,q,n,float4(row,long,late,r),row<.42?STEM:BUD,(i&1u)>0u,.8);
}
// ---- Limbs. One tube on a quadratic spine, posed by name.
struct Spine{float3 a,b,c; float ra,rb,bulge; uint mat; float weight;}
float3 headAt(Level l,float2 rest,float shell){
    // Far from the lips the slit map is almost a circle.
    return onto(l,face(l,max(1.,length(rest)/SLIT),atan2(rest.y,rest.x)),shell);
}
Spine none(){
    Spine s;
    s.a=float3(0.,.3,0.); s.b=s.a; s.c=s.a; s.ra=0.; s.rb=0.; s.bulge=0.; s.mat=LIMB; s.weight=0.;
    return s;
}
// The lamp lives in its owner's mouth. The same suspension point drives
// the hanging body, its pool on the roof and the reflected yawn.
float3 lamp(Level L){
    let w=caught(L.beat.y-1.75);
    let sway=.018*sin(L.beat.x*PI*12./SECONDS)+.05*L.beat.z;
    return float3(sway,(L.cap.w==2.?.604:.548)+.02*(L.body.x-1.)-.012*w,-.265+.4*sway);
}
Spine spine(uint l,uint j){
    let L=levels[l];
    let k=kind(l);
    var s=none();
    s.weight=1.;
    let side=(j&1u)==0u?-1.:1.;
    let up=L.body.w;
    if(j<2u){
        // The paw at the mouth is last up and first down. Keep both
        // endpoints fixed as the wrists pass through the stretch.
        let wrist=up+side*.51*up*(1.-up);
        let shiver=.012*sin(L.beat.w*46.+side)*smoothstep(.9,1.,wrist);
        let wide=L.body.y;
        // The shoulder rides on the skin, clear of whatever is behind the cheek.
        s.a=onto(L,float2(side*2.1,lerp(-.35,.10,up)),1.)+float3(side*.035,0.,0.);
        s.c=lerp(float3(side*.40*wide,.21,.36),float3(side*(.64+shiver),1.12+.12*L.body.x+shiver,.02),wrist);
        s.b=lerp(float3(side*.62*wide,.24,.20),float3(side*.74,.78,.06),lerp(up,wrist,.55));
        // One paw tries to hold the yawn in. It escapes just before
        // both arms fling wide. Keep the elbow outside the cheek.
        if(j==0u){
            let cover=smoothstep(.04,.60,L.beat.w)*(1.-smoothstep(.86,1.48,L.beat.w));
            s.c=lerp(s.c,float3(-.070,.364,.55),cover);
            s.b=lerp(s.b,float3(-.49,.13,.50),cover);
        }
        s.ra=.060; s.rb=.092; s.bulge=-.012; s.mat=LIMB;
    }else if(j<4u){
        let curl=.05*up;
        s.a=float3(side*.20,.075,.22); s.b=float3(side*.24,.07,.42); s.c=float3(side*.27,.13+curl,.50);
        s.ra=.075; s.rb=.085; s.bulge=.02; s.mat=FOOT;
    }else if(j<6u){
        let root=headAt(L,float2(side*(k==1u?.62:k==2u?.78:1.05),k==2u?1.45:1.55),.93);
        let lag=L.cap.y;
        s.mat=EAR;
        if(k==0u){
            s.a=headAt(L,float2(side*1.45,1.1),.9);
            s.c=s.a+float3(side*.09,.05,0.); s.b=(s.a+s.c)*.5; s.ra=.09; s.rb=.085; s.bulge=.02;
        }else if(k==1u){
            let lift=L.cap.x;
            s.a=root;
            s.b=root+lerp(float3(side*.22,.30,0.),float3(side*.02,.36,-.02),lift);
            s.c=root+lerp(float3(side*.42,-.02,.06),float3(side*.10+.06*lag,.72,-.05),lift);
            s.ra=.055; s.rb=.05; s.bulge=.055;
        }else if(k==2u){
            s.a=root-float3(0.,.05,0.); s.c=root+float3(side*.05,.17,.05); s.b=(s.a+s.c)*.5;
            s.ra=.075; s.rb=.02; s.bulge=.02;
        }else{
            s.a=root; s.b=root+float3(side*.20,.05,0.); s.c=root+float3(side*(.20+.02*lag),.30,-.02);
            s.ra=.085; s.rb=.012; s.bulge=.0; s.mat=CAP;
        }
    }else if(j==6u||j==7u){
        if(k==0u){
            let root=headAt(L,float2(0.,2.15),.90);
            let lift=L.cap.x; let lag=L.cap.y;
            let tip=root+lerp(float3(.50+.06*lag,-.20,.10),float3(.10+.10*lag,.62,-.06),lift);
            let bend=root+lerp(float3(.13,.46,-.02),float3(-.02,.34,-.04),lift);
            if(j==6u){s.a=root-float3(0.,.03,0.); s.b=bend; s.c=tip; s.ra=.300; s.rb=.030; s.bulge=0.; s.mat=CAP;}
            else{s.a=tip-float3(0.,.055,0.); s.c=tip+float3(0.,.055,0.); s.b=tip; s.ra=.0; s.rb=.0; s.bulge=.068; s.mat=POM;}
        }else if(k==2u){
            // Eyes on stalks.
            let e=j==6u?-1.:1.;
            let c=headAt(L,float2(e*.78,1.45),.93)+float3(e*.06,.21,.05);
            s.a=c-float3(0.,.125,0.); s.c=c+float3(0.,.125,0.); s.b=c; s.bulge=.125; s.mat=BALL;
        }else{return none();}
    }else if(j==8u||j==9u){
        // The moon hangs by a thread from the roof.
        let w=caught(L.beat.y-1.75);
        let c=lamp(L);
        let roof=float3(0.,.86*lerp(1.,L.body.x,.9),-.26);
        if(j==8u){s.a=roof; s.b=(roof+c)*.5+float3(-.4*c.x,0.,0.); s.c=c; s.ra=.008; s.rb=.005; s.mat=STALK;}
        else{s.a=c-float3(0.,.046+.012*w,0.); s.c=c+float3(0.,.046+.02*w,0.); s.b=c; s.bulge=.046*(1.-.12*w); s.mat=DROP;}
    }else return none();
    return s;
}
float side1(uint j){return (j&1u)==0u?-1.:1.;}
float3 limbAt(Spine s,float t,float long,bool flat,out float3 axis){
    // Rounded ends come from slowing the spine, not from separate caps.
    let ends=(s.mat==CAP)?.02:.16;
    let u=saturate((t-ends)/(1.-2.*ends));
    let near=saturate(1.-t/ends); let far=saturate(1.-(1.-t)/ends);
    var c=lerp(lerp(s.a,s.b,u),lerp(s.b,s.c,u),u);
    let dir=normalize(lerp(s.b-s.a,s.c-s.b,u)+float3(0.,1e-6,1e-7));
    var rad=lerp(s.ra,s.rb,u)+s.bulge*sin(PI*u);
    var tip=far-near;
    if(s.ra==0.&&s.rb==0.){
        tip=-cos(PI*t); c=lerp(s.a,s.c,.5+.5*tip); rad=s.bulge*sin(PI*t);
    }else{
        rad*=sqrt(max(0.,1.-tip*tip));
        c+=dir*tip*(near>0.?s.ra:s.rb)*.9;
    }
    // One reference for the whole limb. Changing it along a bend pinches the tube.
    let chord=normalize(s.c-s.a+float3(0.,1e-6,1e-7));
    let right=normalize(cross(dir,abs(chord.z)>.7?float3(0.,1.,0.):float3(0.,0.,1.)));
    axis=dir*tip;
    return c+(right*cos(long)+cross(right,dir)*sin(long))*rad*(flat?1.+.3*abs(cos(long)):1.);
}
Surface limbV(uint v,uint i){
    let l=i/(2u*LIMBS);
    let j=(i/2u)%LIMBS;
    let s=spine(l,j);
    if(s.weight==0.) return inside(l,s.a,float3(0.,1.,0.),float4(0.),s.mat,false,0.);
    let t=float(v/(LIMB_COLS+1u))/float(LIMB_ROWS);
    let long=2.*PI*float(v%(LIMB_COLS+1u))/float(LIMB_COLS);
    let flat=s.mat==EAR&&kind(l)==1u;
    // The pen needs the normal of the bent, bulging tube, not of a cylinder.
    // Measure it, keeping clear of the poles.
    float3 axis; float3 other;
    let q=limbAt(s,t,long,flat,axis);
    let k=clamp(t,.004,.996);
    let da=limbAt(s,k,long+.02,flat,other)-limbAt(s,k,long-.02,flat,other);
    let db=limbAt(s,k+.003,long,flat,other)-limbAt(s,k-.003,long,flat,other);
    let n=t<.001||t>.999?axis:cross(db,da);
    let at=float4(t,long,levels[l].beat.y-1.75,0.);
    if(j>=8u) return inside(l,q,normalize(n+1e-12),at,s.mat,(i&1u)>0u,s.weight);
    return outside(l,q,normalize(n+1e-12),at,s.mat,(i&1u)>0u,s.weight);
}

[shader("vertex")] Surface skin(uint v:SV_VertexID,uint i:SV_InstanceID){return skinV(v,i);}
[shader("vertex")] Surface tongue(uint v:SV_VertexID,uint i:SV_InstanceID){return tongueV(v,i);}
[shader("vertex")] Surface tooth(uint v:SV_VertexID,uint i:SV_InstanceID){return toothV(v,i);}
[shader("vertex")] Surface bud(uint v:SV_VertexID,uint i:SV_InstanceID){return budV(v,i);}
// Tube and tooth grid cells wind inward. The pen pipeline retains
// counter-clockwise faces, the expanded surface behind the drawing.
[shader("vertex")] Surface toothFill(uint v:SV_VertexID,uint i:SV_InstanceID){return toothV(v,2u*i);}
[shader("vertex")] Surface toothPen(uint v:SV_VertexID,uint i:SV_InstanceID){return toothV(v,2u*i+1u);}
[shader("vertex")] Surface tubeFill(uint v:SV_VertexID,uint i:SV_InstanceID){return limbV(v,2u*i);}
[shader("vertex")] Surface tubePen(uint v:SV_VertexID,uint i:SV_InstanceID){return limbV(v,2u*i+1u);}
[shader("vertex")] Surface limb(uint v:SV_VertexID,uint i:SV_InstanceID){return limbV(v,i);}
float4 lit(Surface s){return frame.light.apply(float4(s.p,1.));}
// Casters skip hulls. Only the outside of a creature casts: its shell would
// put its own passenger in the dark, and that darkness is drawn, not cast.
[shader("vertex")] float4 skinSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{return lit(skinV(v,i*2u));}
[shader("vertex")] float4 tongueSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{return lit(tongueV(v,i*2u));}
// Front and upper teeth stand between the sleeper and the light. Leave them out.
[shader("vertex")] float4 toothSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{
    // Only submit the two ends of the lower arch. Restore each molar's
    // full-row index so its shape and animation agree with the colour pass.
    let row=i/(2u*MOLARS_PER_SIDE);
    let j=i%(2u*MOLARS_PER_SIDE);
    let tooth=j<MOLARS_PER_SIDE?j:j+TEETH/2u-2u*MOLARS_PER_SIDE;
    return lit(toothV(v,(row*TEETH+tooth)*2u));
}
[shader("vertex")] float4 budSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{return lit(budV(v,i*2u));}
[shader("vertex")] float4 limbSun(uint v:SV_VertexID,uint i:SV_InstanceID):SV_Position{return lit(limbV(v,i*2u));}

// ---- Dawn. Follow the light back to the shell of the world. Inside the lips
// it is day. The value is a distance outside them in mouth plane units.
float dusk(Level l,float3 q){
    if(l.mouth.x>.99) return 9.;
    let o=(q-MID)/(GIRTH*SHELL);
    let v=normalize(float3(.10,.05,1.))/(GIRTH*SHELL);
    let b=dot(o,v); let a=dot(v,v); let c=dot(o,o)-1.;
    let hit=o+v*((-b+sqrt(max(0.,b*b-a*c)))/a);
    var d=normalize(hit);
    let s=sin(l.mouth.z); let k=cos(l.mouth.z);
    d=float3(d.x,d.y*k-d.z*s,d.z*k+d.y*s);
    let p=2.*d.xy/max(1e-3,1.+d.z);
    let r=sqrt(1.+l.mouth.y*l.mouth.y);
    let ax=SLIT*(r+l.mouth.x)*(1.+2.6*l.mouth.w); let ay=SLIT*(r-l.mouth.x)*(1.+2.2*l.mouth.w);
    let e=float2(p.x/max(ax,1e-3),p.y/max(ay,1e-4));
    let f=length(e);
    let g=length(float2(e.x/max(ax,1e-3),e.y/max(ay,1e-4)));
    return f<1e-4?-1.:(f-1.)*f/max(g,1e-4);
}
float edge(float d){return saturate(.5-d/max(fwidth(d),1e-6));}
// A pen stroke of constant weight on paper, wherever the skin takes it.
float stroke(float d,float w){return edge(abs(d)-w);}
float ellipse(float2 p,float2 r){let k=length(p/r); return (k-1.)*k/max(length(p/(r*r)),1e-4);}
float3 rings(float x,float3 a,float3 b,float3 c){
    // Three inks, printed with thin overlaps so distant rings average evenly.
    let w=max(fwidth(x),1e-4);
    let f=frac(x)*3.;
    let blur=saturate(w*3.);
    let u=saturate((f-floor(f))/max(3.*w,1e-3));
    let k=uint(floor(f));
    let now=k==0u?a:k==1u?b:c;
    let was=k==0u?c:k==1u?a:b;
    return lerp(lerp(was,now,u),(a+b+c)/3.,smoothstep(.35,1.2,blur));
}
float3 rainbow(Coat c,Day d,float x){
    let k=uint(clamp(floor(x*4.),0.,3.));
    return k==0u?hex(d.c):k==1u?hex(c.accent):k==2u?hex(d.b):hex(c.lip);
}
// The little one follows the same pool with its eyes.
float sweep(Level stage){return 1.-smoothstep(.51,1.,stage.body.w);}
float3 features(uint l,float4 on,float3 base,float3 line){
    let p=on.xy;
    let L=levels[l];
    let k=kind(l);
    let coat=coats[k];
    var c=base;
    let m=float2(abs(p.x),p.y);
    let side=p.x<0.?-1.:1.;
    c=lerp(c,hex(coat.cheek),edge(ellipse(m-float2(.80,.10),float2(.17,.11))));
    // Nose.
    let shut=length(float2(max(m.x-.25,0.),p.y))-.017;
    c=lerp(c,line,edge(shut)*step(.93,L.mouth.x));
    let nose=ellipse(m-float2(0.,k==2u?.42:.36),k==3u?float2(.10,.05):float2(.065,.045));
    if(L.mouth.x>.5) c=lerp(c,line,edge(k==2u?abs(length(m-float2(.06,.40))-.012)-.012:nose));
    let squeeze=L.face.y;
    let lid=L.face.x;
    let at=float2(.40,.70);
    if(k==2u) return c;
    let e=m-at;
    if(squeeze>.5){
        // Shut tight: a chevron, with the crow's feet that sell the effort.
        // The skin here is stretched sideways and crushed, so draw it along the page.
        let wide=saturate(1.-L.mouth.x);
        if(wide>.55){
            // Crushed against the crown. Follow the rings instead of the face.
            let u=abs(on.w-.5*PI)-.60;
            let v=on.z-.262-.9*u*u;
            return lerp(c,line,edge(max(abs(v)-lerp(.010,.021,saturate(L.mouth.y/7.7)),(abs(u)-.20)*.1)));
        }
        let g=m-at;
        let s=max(abs(.07-g.x-abs(g.y)*1.5)*.55-.027,abs(g.y)-.125);
        return lerp(c,line,edge(s));
    }
    let size=k==1u?float2(.17,.22):k==3u?float2(.22,.17):float2(.185,.20);
    let ball=ellipse(e,size);
    var eye=hex(0xfffaeau);
    let stage=levels[l+1u];
    let glance=L.face.z*sweep(stage)*smoothstep(0.,.05,1.-stage.mouth.x);
    let look=float2(side*.86*glance,L.face.w-.54*glance);
    let pupil=ellipse(e-look*float2(.07,.09),size*lerp(.40,.60,saturate(1.-L.face.x*1.2)));
    eye=lerp(eye,line,edge(pupil));
    eye=lerp(eye,hex(0xfffaeau),edge(length(e-look*float2(.07,.09)-float2(.03*side,.05))-.030));
    // The lid is the same skin sliding down, darker by one ink.
    let brim=e.y-(size.y*(1.-2.02*lid)-.10*e.x*e.x/.03*.3);
    eye=lerp(eye,hex(coat.mark),edge(-brim));
    eye=lerp(eye,line,stroke(brim,.017)*step(.03,lid));
    c=lerp(c,eye,edge(ball));
    c=lerp(c,line,stroke(ball,.018)*(lid>.97?step(e.y,-.02):1.));
    return c;
}
// Whatever the yawn touches borrows a face for a second, then forgets it.
float3 borrowed(float3 c,float3 line,float3 deep,float2 p,float t){
    if(t<.05||t>1.75) return c;
    let y=smoothstep(.05,.45,t)*(1.-smoothstep(.95,1.4,t));
    let eye=float2(abs(p.x)-.36,p.y-.30);
    c=lerp(c,line,edge(max(abs(eye.y+.10-1.6*eye.x*eye.x)-.035,abs(eye.x)-.17)));
    let m=ellipse(p-float2(0.,-.18),float2(.17+.10*y,.035+.33*y));
    c=lerp(c,line,edge(m));
    return lerp(c,deep,edge(m+.075)*step(.25,y));
}
float3 night(uint l,uint mat,float4 at,float3 q){
    let n=nights[kind(l)];
    let L=levels[l];
    if(mat==LINING){
        let d=normalize((q-MID)/GIRTH);
        // Two flat bands of sky, and stars that change on held drawings.
        var c=lerp(hex(n.haze),hex(n.sky),edge(-(d.y-.06-.05*sin(d.x*7.+1.))));
        let g=float2(atan2(d.x,-d.z)*7.,d.y*8.);
        let cell=floor(g);
        let r=hash2(cell+float(kind(l))*17.);
        let f=frac(g)-.5-(float2(hash2(cell+3.),hash2(cell+8.))-.5)*.5;
        let twinkle=.7+.3*step(.5,frac(r*9.+floor(L.beat.x*3.)*.31));
        let star=sqrt(abs(f.x))+sqrt(abs(f.y));
        let aa=max(length(fwidth(d))*8.,1e-4);
        if(d.y>.02) c=lerp(c,hex(n.moon),step(.60,r)*saturate(.5-(star-.40*twinkle*(.6+.8*frac(r*31.)))*.30/aa));
        return c;
    }
    if(mat==TONGUE){
        let path=at.x-.16*sin(at.y*4.2)*saturate(at.y*2.);
        let way=abs(path)-(.035+.045*saturate(at.y))-.006*sin(at.y*41.);
        let c=hex(n.hill);
        return at.y>.04?lerp(c,hex(n.path),edge(way)):c;
    }
    let deep=lerp(hex(n.ink),hex(days[kind(l)].a),.55);
    if(mat==LOWER){
        let d=float3(cos(at.y)*cos(at.x),sin(at.y),cos(at.y)*sin(at.x));
        return d.z<-.1&&abs(at.w)>1.5?borrowed(hex(n.peak),hex(n.ink),deep,float2(d.x,d.y-.45)*1.7,at.z):hex(n.peak);
    }
    if(mat==UPPER) return hex(n.cloud);
    if(mat==DROP){
        let e=float3(sin(PI*at.x)*cos(at.y),-cos(PI*at.x),sin(PI*at.x)*sin(at.y));
        // A cut-paper crescent and three dimples leave room for the face.
        let gold=hex(n.moon);
        let ochre=lerp(gold,hex(n.hill),.43);
        let rim=edge(.92-length(e.xy-float2(.18,.16)));
        let dimple=min(length(e.xy-float2(-.56,-.36))-.102,
                   min(length(e.xy-float2(-.37,-.50))-.055,length(e.xy-float2(.46,.59))-.073));
        let paper=lerp(gold,ochre,max(.78*rim,edge(dimple)));
        return e.z>.1?borrowed(paper,hex(n.ink),deep,e.xy*1.05,at.z):paper;
    }
    if(mat==STALK) return hex(n.sky);
    if(mat==STEM) return hex(n.ink);
    let h=(at.x-.4)/.6*PI;
    let e=float3(sin(h)*cos(at.y),-cos(h),sin(h)*sin(at.y));
    return e.z>.1?borrowed(hex(n.tree),hex(n.path),deep,e.xy*1.1,at.z):hex(n.tree);
}
// The back wall is a toy theatre. Its cutouts live on the lining, so
// they turn with the roof when one world pitches out of another.
float3 scenery(uint k,float2 p,float3 sky){
    let d=days[k];
    let dark=hex(nights[k].ink);
    let gold=hex(nights[k].moon);
    let far=lerp(dark,hex(d.drop),.55);
    let trim=lerp(hex(d.drop),hex(d.b),.48);
    let aa=max(length(fwidth(p))/.065,.0001);
    let hill=.343+.018*sin(p.x*43.+.7)+.31*abs(p.x);
    let y=p.y-hill;
    var c=lerp(sky,far,edge(y-.023));
    let stepX=(abs(p.x)-.020)/.065;
    let wing=step(abs(p.x),.215)*step(.085,abs(p.x));
    let id=floor(stepX)*sign(p.x);
    let r=hash2(float2(id,7.));
    let u=frac(stepX)-.5;
    let h=.076+.035*r;
    let x=abs(u);

    if(k==1u){
        // The last windows in the village to go out.
        let v=(p.y-.357-h)/.065;
        let roof=max(x-.39,v-.36+1.22*x);
        let chimney=max(abs(u-.20)-.052,v-.28);
        let home=min(roof,chimney);
        c=lerp(c,trim,saturate(.5-home/aa)*wing);
        c=lerp(c,dark,saturate(.5-max(x-.33,v+.12)/aa)*wing);
        let panes=max(abs(x-.16)-.063,abs(v+.30)-.105);
        c=lerp(c,gold,saturate(.5-panes/aa)*wing);
    }else if(k==2u){
        // Three tiers of firs with their snowy tips.
        let v=(p.y-.411-h)/.065;
        let pine=min(max(-.47-v,v+1.56*x),
                 min(max(-.84-v,v+.25+1.56*x),max(-1.22-v,v+.52+1.56*x)));
        let trunk=max(x-.085,v+.94);
        c=lerp(c,trim,saturate(.5-trunk/aa)*wing);
        c=lerp(c,trim,saturate(.5-pine/aa)*wing);
        c=lerp(c,hex(d.bud),saturate(.5-(v+1.56*x+.02)/aa)*saturate(.5+(v+.26)/aa)*wing);
    }else if(k==3u){
        // Two paper boats on the crests.
        let v=(p.y-.461-.010*sign(p.x))/.07;
        let a=(abs(p.x)-.166)/.065;
        let hull=max(max(v,-.29-v),abs(a)-.62-.85*v);
        let sail=max(max(.06-v,abs(a)+.52*v-.59),.04-abs(a));
        let sea=v+.21+.049*cos(a*11.);
        c=lerp(c,trim,edge(hull));
        c=lerp(c,lerp(hex(d.a),gold,step(a,0.)),edge(sail));
        c=lerp(c,hex(d.drop),edge(sea));
        c=lerp(c,hex(d.b),stroke(sea,.018));
    }else{
        let v=(p.y-.367-h)/.065;
        let cap=max(length(float2(u,v*1.16))-.48,-v);
        c=lerp(c,lerp(hex(d.bud),dark,.5),saturate(.5-max(x-.14,v)/aa)*wing);
        c=lerp(c,hex(d.bud),saturate(.5-cap/aa)*wing);
        c=lerp(c,gold,saturate(.5-(length(float2(x-.18,v-.17))-.066)/aa)*wing);
    }
    return lerp(c,dark,edge(y+.004));
}
float3 day(uint l,uint mat,float4 at,float3 q){
    let k=kind(l);
    let d=days[k];
    let L=levels[l];
    if(mat==LINING){
        // The throat broadcasts. Scallops make each ring a petal.
        let x=pow(1.-at.x,.75)*7.+.13*sin(at.y*8.)*smoothstep(0.,.4,at.x)-L.beat.w*1.1;
        let c=rings(x*.5,hex(d.a),hex(d.b),hex(d.c));
        // Cut an arch through the rings to reveal the night behind.
        let dark=hex(nights[k].ink);
        let radius=length((q.xy-float2(0.,.513))*float2(1.,.90));
        let arch=radius-.236-.008*cos(12.*at.y);
        let glow=length(q.xy-lamp(L).xy);
        var sky=lerp(dark,hex(d.drop),.12+.20*edge(glow-.135)+.28*edge(glow-.094));
        // A few lights left over from the night sky.
        let star=float2(abs(q.x),q.y-.025*sign(q.x));
        let a=abs(star-float2(.132,.604));
        let b=abs(star-float2(.191,.56));
        let sparkle=min(sqrt(a.x)+sqrt(a.y)-.118,sqrt(b.x)+sqrt(b.y)-.084);
        sky=lerp(sky,hex(nights[k].moon),edge(sparkle));
        let set=scenery(k,q.xy,sky);
        return lerp(c,set,edge(arch)*step(q.z,0.));
    }
    if(mat==TONGUE){
        let path=at.x-.16*sin(at.y*4.2)*saturate(at.y*2.);
        let way=abs(path)-(.020+.018*saturate(at.y));
        return lerp(hex(d.tongue),hex(d.path),edge(way)*edge(.10-at.y));
    }
    if(mat==LOWER||mat==UPPER) return hex(d.tooth);
    if(mat==DROP){
        // A little brass lamp with the same sleeping face as the moon.
        let e=float3(sin(PI*at.x)*cos(at.y),-cos(PI*at.x),sin(PI*at.x)*sin(at.y));
        let line=hex(nights[k].ink);
        let moon=hex(nights[k].moon);
        var c=lerp(hex(d.drop),moon,edge(length(e.xy)-.80));
        if(e.z<0.) return c;
        let eye=float2(abs(e.x)-.32,e.y-.05);
        let lid=max(abs(eye.y-1.7*eye.x*eye.x)-.033,abs(eye.x)-.16);
        c=lerp(c,hex(d.path),edge(length(float2(abs(e.x)-.48,e.y+.15))-.105));
        return lerp(c,line,edge(min(lid,length(e.xy+float2(0.,.23))-.082)));
    }
    if(mat==STALK) return hex(d.drop);
    if(mat==BUD){
        let t=(at.x-.4)/.6;
        if(k==0u){
            let spot=cos(at.y*6.)+(t-.65)*(t-.65)*87.;
            return lerp(hex(d.bud),hex(d.tooth),edge(spot+.41));
        }
        if(k==2u) return lerp(hex(d.bud),hex(d.tooth),edge(.73-t));
        if(k==3u) return lerp(hex(d.bud),hex(d.b),edge(.15-cos(at.y*5.))*.65);
    }
    return hex(mat==STEM?d.stem:d.bud);
}
float3 coat(uint l,uint mat,float4 at,float3 line){
    let k=kind(l);
    let c=coats[k];
    let L=levels[l];
    if(mat==SKIN){
        var base=hex(c.skin);
        let belly=ellipse(at.xy-float2(0.,-.95),float2(.92,.62));
        base=lerp(base,hex(c.belly),edge(belly));
        if(k==1u){let s=sin(at.w*9.)*.05; base=lerp(base,hex(c.mark),step(.62,at.z)*edge(abs(frac(at.z*9.+s)-.5)*.2-.045));}
        if(k==2u){let g=at.xy*2.6; let o=float2(hash2(floor(g)),hash2(floor(g)+9.)); base=lerp(base,hex(c.mark),step(1.2,length(at.xy))*edge(length(frac(g)-.3-.4*o)-.17));}
        if(k==3u) base=lerp(base,hex(c.mark),step(1.25,length(at.xy))*edge(abs(frac(at.w/PI*9.)-.5)*.1-.024));
        // The yawn leaves the mouth as rings and takes the face with it.
        let open=saturate(1.-L.mouth.x);
        let reach=open*1.15-.05;
        let x=at.z*7.-L.beat.w*1.5;
        let ripple=rings(x*.5,hex(c.lip),hex(c.skin),hex(c.accent));
        base=lerp(base,ripple,edge((at.z-reach*.42)*1.)*step(.05,open));
        return features(l,at,base,line);
    }
    if(mat==LIP){
        let x=at.x;
        return lerp(hex(c.lip),hex(c.belly),edge(abs(x-.42)-.07)*smoothstep(.3,.6,1.-L.mouth.x));
    }
    if(mat==CAP){
        if(k==3u) return lerp(hex(c.belly),hex(c.accent),edge(abs(frac(at.x*5.)-.5)*.2-.05));
        if(at.x<.12) return hex(0xfff4dcu);
        return lerp(hex(c.accent),hex(c.lip),edge(abs(frac(at.x*5.5)-.5)*.2-.05));
    }
    if(mat==POM) return hex(0xfff4dcu);
    if(mat==BALL){
        // The eye is a cap on a ball. Its lid is the ball itself.
        let e=float3(sin(PI*at.x)*cos(at.y),-cos(PI*at.x),sin(PI*at.x)*sin(at.y));
        if(e.z<.05) return hex(c.skin);
        if(L.face.y>.5) return lerp(hex(c.skin),line,edge(max(abs(e.y+.25-.5*e.x*e.x)-.05,abs(e.x)-.62)));
        var eye=lerp(hex(0xfffaeau),line,edge(length(e.xy-float2(0.,-.08+.3*L.face.w))-lerp(.42,.60,saturate(1.-1.2*L.face.x))*.8));
        eye=lerp(eye,hex(0xfffaeau),edge(length(e.xy-float2(.16,.16+.3*L.face.w))-.10));
        let brim=e.y-(.80-1.62*L.face.x);
        eye=lerp(eye,hex(c.mark),edge(-brim));
        eye=lerp(eye,line,stroke(brim,.05)*step(.03,L.face.x));
        let rim=length(e.xy)-.80;
        return lerp(lerp(hex(c.skin),eye,edge(rim)),line,stroke(rim,.05));
    }
    if(mat==LIMB){
        // Mittens match the slippers. A folded cuff separates the paw
        // from the cheek while the arm moves across it.
        let seam=at.x-.696;
        var mitt=lerp(hex(c.skin),hex(c.mark),edge(-seam));
        mitt=lerp(mitt,hex(c.belly),stroke(seam,.044));
        return lerp(mitt,line,stroke(abs(seam)-.044,.006));
    }
    if(mat==FOOT) return hex(c.mark);
    if(mat==EAR&&k==1u) return hex(c.mark);
    return hex(c.skin);
}
[shader("fragment")]
float4 outline(Surface o):SV_Target{
    let l=o.id.x;
    return float4(lerp(hex(nights[kind(l)].ink),hex(0x1a0b26u),edge(dusk(levels[l],o.q))),0.);
}
[shader("fragment")]
float4 ink(Surface o):SV_Target{
    let l=o.id.x; var mat=o.id.y;
    let view=normalize(frame.eye.xyz-o.p);
    let n=normalize(o.n);
    let n0=nights[kind(l)];
    let sd=dusk(levels[l],o.q);
    if(mat==STEM||mat==BUD) mat=o.at.x<.42?STEM:BUD;
    let own=mat==SKIN||mat==LIP||mat>=LIMB;
    let line=hex(0x1a0b26u);
    let bright=edge(sd);
    if(o.id.z>0u){
        if(dot(n,view)>.0) discard;
        return float4(lerp(hex(n0.ink),line,bright),0.);
    }
    // One hard tone, broken by a halftone that belongs to the page.
    let s=sunPoint(o.p+n*.022);
    var cast=0.;
    // Skip all nine comparisons once the floor's shadow has faded out.
    let fadeStart=2.5;
    if(s.edge<.5&&(own||levels[l].place.w>fadeStart)){
        [ForceUnroll] for(int j=-1;j<=1;j++) [ForceUnroll] for(int i=-1;i<=1;i++)
            cast+=depthMap.SampleCmpLevelZero(comparison,s.uv,s.depth-.0012,int2(i,j))/9.;
    }else cast=1.;
    // A mouth we are leaving stops being a place. Its floor sheds the shadows.
    if(!own) cast=lerp(1.,cast,smoothstep(fadeStart,6.,levels[l].place.w));
    cast=smoothstep(.35,.65,cast);
    let tone=min(dot(n,frame.sun.xyz)*.9+.32,cast*1.3-.3);
    let cell=o.clip.xy*frame.motion.w*150.;
    let g=float2(cell.x+cell.y,cell.x-cell.y)*.7071;
    let dot2=length(frac(g)-.5);
    let wd=frame.motion.w*150.;
    let shade=saturate(.5+(sqrt(saturate(.32-tone*1.5))*.82-dot2)/wd);
    var dayC:float3;
    var nightC:float3;
    if(own){
        let base=coat(l-1u,mat,o.at,line);
        dayC=lerp(base,base*float3(.70,.46,.66),shade);
        let grey=dot(base,float3(.3,.5,.2));
        nightC=lerp(base,grey*(.3+hex(n0.peak)*1.3),.16)*float3(.80,.72,.86);
        nightC=lerp(nightC,nightC*float3(.42,.34,.55)+hex(n0.haze)*.35,shade);
    }else{
        let base=day(l,mat,o.at,o.q);
        dayC=lerp(base,base*float3(.78,.50,.66),(mat==LINING?0.:shade));
        nightC=night(l,mat,o.at,o.q);
        if(mat==LOWER||mat==BUD||mat==TONGUE) nightC=lerp(nightC,nightC*.60+hex(n0.ink)*.35,shade);
    }
    // Moonlight on the back wall, in layers of flat ink. On the way
    // back from the moon the yawn lights each crown at its own distance.
    if(bright<1.&&mat!=STALK&&mat!=DROP){
        let L=levels[l];
        let delta=lamp(L)-o.q;
        let span=length(delta);
        let gold=hex(n0.moon);
        let delay=L.beat.y-1.75;
        if(mat==LINING){
            let pool=span-.025*caught(delay);
            let band=1.-smoothstep(.153,.158,pool);
            let border=1.-smoothstep(.177,.182,pool);
            let stipple=saturate(.5+(.29-dot2)/wd);
            let paper=.068*band+.042*border*stipple;
            nightC=lerp(nightC,gold,paper);
        }else{
            let fromLamp=roll(delta/max(span,.0001),L.spin.xy);
            let incidence=dot(fromLamp,n);
            let wave=saturate(caught(delay-2.4*span));
            let facing=saturate(dot(n,view));
            let gleam=smoothstep(.41,.49,incidence+.19*wave);
            let rim=1.-smoothstep(.19+.28*wave,.27+.28*wave,facing);
            let volume=saturate(.5+(.34-dot2)/wd);
            let bounce=1./(1.+6.*span*span);
            let amount=gleam*rim*(.48+.21*volume+.29*wave);
            // Keep the path legible as the wake crosses the ground.
            let wash=mat==TONGUE?.10*max(0.,incidence)*wave:0.;
            nightC=lerp(nightC,gold,bounce*(amount+wash));
        }
    }
    // A follow spot sweeps down the teeth and finds the passenger.
    // Coordinates stay in the mouth, even on the rolled part of the ride.
    if(mat==TONGUE||mat==LOWER||mat==BUD||mat==STEM){
        let L=levels[l];
        let centre=lamp(L);
        let travel=sweep(L);
        let target=float2(centre.x*.53+.34*travel,.025+.17*travel);
        let dist=length((o.q.xz-target)*float2(1.,.82));
        let inner=edge(dist-.088);
        let pool=inner+.34*(1.-inner)*edge(dist-.108)*saturate(.5+(.30-dot2)/wd);
        let light=hex(n0.moon);
        if(mat==LOWER){
            let enamel=lerp(hex(n0.peak),dayC,.58);
            dayC=lerp(enamel,dayC,edge(dist-.17));
        }else{
            dayC=lerp(dayC,light,(mat==TONGUE?.32:.12)*pool);
        }
    }
    var c=lerp(nightC,dayC,bright);
    // Dawn arrives in four flat bands ahead of the light itself.
    let reach=.34*smoothstep(.0,.25,1.-levels[l].mouth.x);
    if(sd>0.&&sd<reach){
        let x=sd/reach;
        let b=rainbow(coats[kind(l)],days[kind(l)],x);
        c=own?lerp(dayC,nightC,(floor(x*4.)+1.)/5.):lerp(b,b*.72,shade);
    }
    return float4(c,0.);
}
struct Screen{float4 clip:SV_Position;float2 ndc:TEXCOORD0;}
[shader("vertex")]
Screen cover(uint v:SV_VertexID){
    let p=float2(float((v<<1u)&2u),float(v&2u))*2.-1.;
    return Screen(float4(p,.5,1.),p);
}
// ---- The press. The ink and paper are already in display-linear light.
[[vk::binding(1,1)]] Texture2D<float4> plate;
[shader("fragment")]
float4 press(Screen o):SV_Target{
    let at=int2(o.clip.xy);
    var c=plate[at].rgb;
    let u=o.clip.xy*frame.motion.w*1080.;
    let fibre=hash2(floor(u*.5))*.5+hash2(floor(u*float2(.11,.5)))*.3+hash2(floor(u*float2(.5,.13))+7.)*.2;
    c=c*(1.+.055*(fibre-.5))+.004*fibre;
    c=min(c,.985);
    return float4(c,0.);
}
