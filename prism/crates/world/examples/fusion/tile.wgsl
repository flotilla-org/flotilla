@group(1) @binding(2) var outImage: texture_storage_2d<rgba8unorm,write>;
var<workgroup> bright: array<vec3f,576>;
var<workgroup> horizontal: array<vec3f,384>;
var<private> glowIndex: u32;

fn loadBright(i:u32,origin:vec2i,dims:vec2u){
    let pos=origin+vec2i(vec2u(i%24u,i/24u));
    let tap=textureLoad(image_0,clamp(pos,vec2i(0),vec2i(dims)-1),0);
    bright[i]=max(tap.rgb-0.72,vec3f(0));
}
fn blur(i:u32){
    let j=i%16u+i/16u*24u;
    horizontal[i]=bright[j]+2.*bright[j+2]+3.*bright[j+4]+2.*bright[j+6]+bright[j+8];
}
@compute @workgroup_size(16,16)
fn tiled(@builtin(global_invocation_id) g:vec3u,
         @builtin(local_invocation_id) l:vec3u,
         @builtin(local_invocation_index) lane:u32){
    let dims=textureDimensions(image_0);
    let origin=vec2i(g.xy-l.xy)-vec2i(4);
    loadBright(lane,origin,dims);
    loadBright(lane+256u,origin,dims);
    if(lane<64u){loadBright(lane+512u,origin,dims);}
    workgroupBarrier();
    blur(lane);
    if(lane<128u){blur(lane+256u);}
    workgroupBarrier();
    if(any(g.xy>=dims)){return;}
    glowIndex=lane;
    let ndc=(vec2f(g.xy)+0.5)/vec2f(dims)*vec2f(2,-2)+vec2f(-1,1);
    textureStore(outImage,g.xy,develop_0(ndc));
}
