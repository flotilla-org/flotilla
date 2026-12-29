// Per-layer fixed working set. Tiles cache geometry in local coordinates.
// Contact, radius and visibility are supplied by the terrain producer.
struct Vertex { p:vec4f, n:vec4f, c:vec4f }
struct Anchor { centre:vec4f, cell:vec4i }
struct Demand { window:vec4i, radius:i32, allowance:u32, count:u32, spare:u32 }
@group(0) @binding(0) var<storage,read> demand:array<Demand>;
@group(0) @binding(1) var<storage,read_write> resident:array<vec4i>;
@group(0) @binding(2) var<storage,read_write> jobs:array<vec4i>;
@group(0) @binding(3) var<storage,read_write> shapes:array<Vertex>;
@group(0) @binding(4) var<storage,read> anchors:array<Anchor>;
@group(0) @binding(5) var<storage,read_write> vertices:array<Vertex>;
@group(0) @binding(6) var<storage,read> topology:array<u32>;

fn local(p:vec2i)->u32 {return u32((p.x&7)+8*(p.y&7));}
fn slot(p:vec2i,level:u32)->u32 {return level*64+local(p);}
fn ready(p:vec2i,level:u32)->bool {
    return all(resident[slot(p,level)].xyz==vec3i(p,1));
}
fn intersects(tile:vec2i, p:vec2i, radius:i32)->bool {
    let d=max(abs(tile*512+256-p)-256,vec2i(0));
    return d.x*d.x+d.y*d.y<=radius*radius;
}
// One owner per level. The 8x8 ring covers both 7x7 windows when
// prediction is clamped to one tile, including negative addresses.
@compute @workgroup_size(1)
fn schedule(@builtin(workgroup_id) g:vec3u) {
    let req=demand[g.x];
    let now=req.window.xy;
    let ahead=clamp(req.window.zw,now-vec2i(512),now+vec2i(512));
    var n=0u;
    for(var i=0u;i<98u && n<req.allowance;i++) {
        let p=select(now,ahead,i>=49u);
        let tile=(p>>vec2u(9))+vec2i(vec2u(i%7u,i%49u/7u))-3;
        if !intersects(tile,p,req.radius) || (i>=49u && intersects(tile,now,req.radius)) || ready(tile,g.x) { continue; }
        jobs[g.x*6+n]=vec4i(tile,1,0);
        resident[slot(tile,g.x)]=vec4i(tile,1,0);
        n++;
    }
    for(; n<6u;n++){jobs[g.x*6+n]=vec4i(0);}
}
fn unit(r:ptr<function,u32>)->f32 {
    *r ^= *r<<13u;
    *r ^= *r>>17u;
    *r ^= *r<<5u;
    return f32(*r>>8u)/16777216.;
}
fn grain(cell:vec2i,level:u32)->array<Vertex,20> {
    let id=(u32(cell.x)*0x9e3779b9u)^(u32(cell.y)*0x85ebca6bu)^((level+1u)*0x735ad361u);
    var rng=(id+3u)*0x735ad361u;
    let phase=unit(&rng)*6.2831853;
    let aspect=0.55+unit(&rng)*0.62;
    let rise=0.62+0.96*unit(&rng);
    let tint=mix(vec3f(.112,.098,.088),vec3f(.38,.315,.218),unit(&rng));
    var out:array<Vertex,20>;
    for(var i=0u;i<18u;i++){
        let t=f32(i/6+1)*.25;
        let theta=f32(i%6)*1.04719755;
        let a=theta+phase;
        let chip=unit(&rng)-.5;
        let width=pow(1.-pow(abs(2.*t-1.),2.6),.4);
        let rad=width*(1.+.1*sin(3.*a+t)+.068*cos(5.*a-2.*t)+.054*sin(8.*a+.42*sin(14.*t))+.032*sin(19.*a+7.*t)+.036*chip);
        let x=rad*cos(theta);
        let z=rad*sin(theta)*aspect;
        let y=rise*(t-.28)+rad*(.12*cos(theta)-.093*sin(theta)+.038*sin(4.*a)+.012*chip);
        let layer=y-.24*x+.078*z+.04*sin(5.*x+2.*z);
        let vein=clamp(1.-abs(layer-.43)*26.,0.,1.);
        let grit=.86+.16*sin(layer*51.+phase)+.11*cos(layer*103.)+.51*chip;
        let moss=clamp((t-.73)*3.+.36*sin(13.*x+8.*z)+.43*chip,0.,1.);
        let ao=clamp(.28+1.8*y,.12,1.)*(1.-.51*max(0.,1.-abs(t-.39)*10.));
        let paint=mix(mix(tint,vec3f(.57,.48,.37),vein),vec3f(.19,.195,.065),moss)*grit*ao;
        out[i]=Vertex(vec4f(x,y,z,25.),vec4f(0,0,0,.84-.22*vein),vec4f(paint,0));
    }
    out[18]=Vertex(vec4f(0,-.28*rise,0,25),vec4f(0,0,0,.88),vec4f(tint*.12,0));
    out[19]=Vertex(vec4f(0,.72*rise,0,25),vec4f(0,0,0,.86),vec4f(tint,0));
    for(var i=0u;i<108u;i+=3){
        let a=topology[i];let b=topology[i+1];let c=topology[i+2];
        let n=vec4f(cross(out[b].p.xyz-out[a].p.xyz,out[c].p.xyz-out[a].p.xyz),0.);
        out[a].n+=n;out[b].n+=n;out[c].n+=n;
    }
    for(var i=0u;i<20u;i++){out[i].n=vec4f(normalize(out[i].n.xyz),out[i].n.w);}
    return out;
}
@compute @workgroup_size(64)
fn construct(@builtin(workgroup_id) g:vec3u,@builtin(local_invocation_index) i:u32) {
    let job=jobs[g.x];
    if job.z==0 {return;}
    let level=g.x/6;
    let cell=job.xy*8+vec2i(vec2u(i%8,i/8));
    let base=(slot(job.xy,level)*64+i)*20;
    let model=grain(cell,level);
    for(var v=0u;v<20u;v++){shapes[base+v]=model[v];}
}
@compute @workgroup_size(64)
fn place(@builtin(global_invocation_id) g:vec3u) {
    if g.x>=demand[0].count {return;}
    let info=anchors[g.x];
    let tile=info.cell.xy>>vec2u(3);
    let level=u32(info.cell.z);
    let base=(slot(tile,level)*64+local(info.cell.xy))*20;
    var model:array<Vertex,20>;
    if ready(tile,level) {
        for(var v=0u;v<20u;v++){model[v]=shapes[base+v];}
    } else {
        // No holes during a seek. Transient construction doesn't evict a hot tile.
        model=grain(info.cell.xy,level);
    }
    // Shortest arc from world up to the support normal. Keep cached
    // shapes local, since the same cell can acquire a different slope.
    let tilt=unpack2x16snorm(bitcast<u32>(info.cell.w));
    let q=normalize(vec4f(tilt.y,0.,-tilt.x,1.));
    for(var v=0u;v<20u;v++){
        var vertex=model[v];
        if info.cell.w!=0 {
            let p=vertex.p.xyz;
            let n=vertex.n.xyz;
            vertex.p=vec4f(p+2.*cross(q.xyz,cross(q.xyz,p)+q.w*p),25.);
            vertex.n=vec4f(n+2.*cross(q.xyz,cross(q.xyz,n)+q.w*n),vertex.n.w);
        }
        vertex.p=vec4f(info.centre.xyz+info.centre.w*vertex.p.xyz,25.);
        vertices[g.x*20+v]=vertex;
    }
}
