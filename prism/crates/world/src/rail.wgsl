// Sample the deck's source-anchored rings. One metre per 100 ms on Swell.
// The station stays fractional so scrubbing never snaps to a mesh column.
struct RailVertex { position:vec4f, normal:vec4f, color:vec4f }
@group(0) @binding(5) var<storage,read_write> rail:array<RailVertex>;
@compute @workgroup_size(8,8)
fn sweep(@builtin(global_invocation_id) id:vec3u) {
  let station=u.track.x;
  let column=floor(station)-u.track.w+f32(id.x);
  let row=id.y;
  let f=surfaceAt(u32(clamp(column,0.,6143.)),row);
  let n=f.normal;
  let scale=u.track.z;
  let p=vec3f(f.world.z*scale,-f.world.y*scale,(column-station)*u.track.y);
  let normal=normalize(vec3f(n.z,-n.y,n.x*DX*scale/u.track.y)+vec3f(0.,1e-7,0.));
  // Shell carries rib and polish weights. Detached tubes use the same
  // tag interval shifted by two, with measured thickness in the fraction.
  let tag=select(6.+f.finish.z,8.+f.fibre.w,row>=N);
  let base=pow(clamp(.04+.84*f.color,vec3f(0.),vec3f(1.)),vec3f(2.2));
  rail[id.x*STRIDE+id.y]=RailVertex(vec4f(p,tag),vec4f(normal,f.finish.x),vec4f(base,f.finish.y));
}

// Prefix of the render frame. Only the incoming lens is live in this pass.
struct Lens { view:mat4x4f, inverseView:mat4x4f }
@group(0) @binding(6) var<storage,read_write> lens:Lens;
@group(0) @binding(7) var<uniform> anchor:vec4f;
@group(0) @binding(8) var<storage,read> offsets:array<f32>;
@compute @workgroup_size(1)
fn aim() {
  let along=anchor.x/u.track.y+fract(u.track.x)+u.track.w;
  let row=u32(anchor.z);
  if (along<0. || along>=f32(arrayLength(&rail)/STRIDE-1u) || row>=N) {return;}
  let i=u32(along)*STRIDE+row;
  let p=mix(rail[i].position.xyz,rail[i+STRIDE].position.xyz,fract(along))
       +vec3f(offsets[0],offsets[1],offsets[2]);
  let clip=lens.view*vec4f(p,1.);
  if (clip.w<=0.) {return;}
  // Shift the optical centre without moving the eye. Apply the inverse shift
  // on the right so reconstructed rays still agree with the drawn geometry.
  let delta=clip.xy/clip.w*clamp(anchor.y,0.,1.);
  var view=lens.view;
  for (var k=0u;k<4u;k++){
    view[k]=view[k]-vec4f(delta,0.,0.)*view[k].w;
  }
  lens.view=view;
  lens.inverseView[3]=lens.inverseView[3]+delta.x*lens.inverseView[0]+delta.y*lens.inverseView[1];
}
