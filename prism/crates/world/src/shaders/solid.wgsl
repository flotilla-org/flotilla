// Closed rings along source time. One world unit is 0.2 seconds.
// Position is object-space, so turning the view never regenerates a pore.
@group(0) @binding(2) var<storage,read_write> generated:array<vec4f>;
@group(0) @binding(3) var<storage,read> points:array<vec4f>;
@group(0) @binding(4) var sunDepth:texture_depth_2d;
const TAU=6.28318530718;
const N=96u;
const STRIDE=N+24u*4u;
const DX=.020;
const LENGTH=6144.*DX;

// Each byte is measured band power (upper nibble) and attack
// prominence (lower nibble). No seed, noise function or clock.
fn measured(frame:i32,band:i32)->vec2f {
  if(frame<0 || frame>=1230 || band<0 || band>=12){return vec2f(0.);}
  let words=bins[9422+frame*2+band/6];
  let index=u32(band%6);
  let value=(words[index/4u]>>((index%4u)*8u))&255u;
  return vec2f(f32(value>>4u),f32(value&15u))/15.;
}
fn reliefAt(frame:f32,band:f32)->vec2f {
  let centre=i32(round(band));
  var depth=0.;
  var rim=0.;
  var ribs=0.;
  for(var k=centre-1;k<=centre+1;k++){
    let angle=band-f32(k);
    var level=0.;
    for(var j=i32(floor(frame))-2;j<=i32(floor(frame))+2;j++){
      let v=measured(j,k);
      let age=frame-f32(j);
      level+=v.x*max(0.,1.-abs(age)*.5)*.5;
      if(v.y>0.){
        let d=vec2f(age/(.68+1.1*v.y),angle/(.36+.35*v.y));
        let r=length(d);
        depth=max(depth,(1.-smoothstep(.17,1.,r))*.48*v.y);
        rim=max(rim,.078*v.y*(1.-smoothstep(.0,.30,abs(r-1.))));
      }
    }
    ribs=max(ribs,level*(1.-smoothstep(.0,.42+.24*level,abs(angle))));
  }
  return vec2f(rim-depth,ribs);
}
fn bands(i:i32)->vec4f {return unpack4x8unorm(bins[clamp(i,0,6143)].x);}
// Matter profiles 8–11 retain the original shell. 12–15 add bass
// relief to the same four finishes. Both use the existing tile cache.
fn finishIndex()->u32 {return u32(u.viewport.w)%4u;}

// Compare a smoothed low peak with the strongest peak 16–40 ms
// earlier. A repeating carrier must clear its own recent maxima.
fn bassRise(i:i32,low:f32)->f32 {
  var before=0.;
  for(var lag=4;lag<=10;lag++){
    before=max(before,bands(i-lag).x);
  }
  return smoothstep(.075,.39,low-before);
}

// One closed four-sided tube per measured band per side. Power sweeps the
// centreline, attack lifts it off the shell. Collapse absent bands to lines.
// All four corners share the same source time, even at an onset.
fn strand(i:u32,k:u32,axis:vec2f,radius:f32,finish:f32,mat:vec3f,roll:f32) {
  let band=i32(min(k,23u-k));
  let frame=i32(i/5u);
  let t=f32(i%5u)*.2;
  let blend=t*t*(3.-2.*t);
  let left=measured(frame,band);
  let right=measured(frame+1,band);
  let value=mix(left,right,blend);
  // Only a partial present over three successive observations can form
  // a long filament. Fade the support at its ends without moving the hit.
  let held=min(min(left.x,right.x),mix(measured(frame-1,band).x,measured(frame+2,band).x,blend));
  let energy=sqrt(value.x);
  let attack=value.y;
  let weight=select(.38+.62*mat.z,1.,finishIndex()==0u);
  let width=weight*(.016*energy+.014*attack+.013*held);
  let a=roll+(f32(k)+.5)*TAU/24.+select(-1.,1.,k<12u)*(.15*value.x-.08*attack);
  let radial=vec2f(cos(a),sin(a));
  let lift=weight*(.055*energy+.14*attack+.062*held);
  let centre=axis+radial*min(.98-length(axis)-width,radius+lift);
  let j=i*STRIDE+N+4u*k;
  // Bank the cross-section towards the stronger adjacent band, mirrored
  // across the shell. This rotates the highlight without swinging the axis.
  let slope=mix(measured(frame,band+1).x-measured(frame,band-1).x,
                measured(frame+1,band+1).x-measured(frame+1,band-1).x,blend);
  let bank=slope*select(-.60,.60,k<12u);
  let face=normalize(radial+bank*vec2f(-radial.y,radial.x));
  let tangent=vec2f(-face.y,face.x);
  for(var c=0u;c<4u;c++){
    let dir=select(face,tangent,c%2u==1u)*select(1.,-1.,c>=2u);
    generated[j+c]=vec4f(f32(i)*DX,centre+dir*width,finish);
  }
}
@compute @workgroup_size(8,8)
fn form(@builtin(global_invocation_id) id:vec3u) {
  let i=i32(id.x);
  let phase=select(f32(id.y)/f32(N),(f32(id.y)-f32(N)+.5)/24.,id.y>=N);
  let a=phase*TAU;

  let j=8192u+id.x/5u;
  let m=mix(unpack4x8unorm(bins[j].x),unpack4x8unorm(bins[j+1u].x),f32(id.x%5u)*.2);
  let fast=(bands(i-1)+2.*bands(i)+bands(i+1))*.25;
  // The outline keeps individual attacks. Broader curvature is fitted
  // over 52 ms so adjacent 4 ms peaks don't become parallel mirror facets.
  var slow=vec4f(0.);
  for(var k=-6;k<=6;k++){
    slow+=f32(min(6,7-abs(k)))*bands(i+k);
  }
  slow/=48.; // 6 x 8 box convolution cancels alternating bins.
  let pan=unpack4x8unorm(bins[i].y).x-.5;
  let e=.22*fast.xyz+.78*slow.xyz;
  // Isolate peaks above the local envelope. A high crest on a sustained
  // carrier alone must not turn every cycle into a separate ridge.
  let peak=bands(i).xyz;
  let crest=unpack4x8unorm(bins[i].y).y;
  let adjacent=.5*(bands(i-2).xyz+bands(i+2).xyz);
  let excess=length(peak)-max(length(slow.xyz),length(adjacent));
  let ridge=smoothstep(.09,.60,excess)*(.05+.155*crest);
  let gain=sqrt(length(e));
  let features=vec3f(1.85*m.y+.28*slow.y,1.65*m.x+.55*slow.x,.78*m.z+.51*m.w)+.035;
  let power=features*features;
  var mat=power/dot(power,vec3f(1.));
  if(finishIndex()==1u){mat=vec3f(1.,0.,0.);}
  if(finishIndex()==2u){mat=vec3f(0.,1.,0.);}
  if(finishIndex()==3u){mat=vec3f(0.,0.,1.);}
  // Slow changes in pan bend the spine. Three lobes encode band balance.
  // Optional stereo side energy drives a local roll of both the shell
  // and fibres. Smooth in source time, so a seek shows the same surface.
  let roll=select(0.,u.controls.z*2.8*slow.w,u.controls.w>0.);
  let axis=vec2f(.32*pan,.09*slow.w);
  let theta=a+pan*1.7;
  let lobe=dot(e,cos(vec3f(theta)-vec3f(0.,2.094395,4.18879)))/max(.01,dot(e,vec3f(1.)));
  // Recess and polish the leading edge, then raise a shoulder 16 ms
  // later. The cut stays visible even when the shell fills the lane.
  var emboss=0.;
  var attack=0.;
  if(u.viewport.w>=12.){
    attack=bassRise(i,fast.x);
    let crown=bassRise(i-4,.25*(bands(i-5).x+2.*bands(i-4).x+bands(i-3).x));
    emboss=.14*crown*smoothstep(0.,.12,fast.x)-.13*attack;
  }
  let rough=clamp(dot(mat,vec3f(.24,.69,.43))+.12*(slow.w-.25)-.19*attack,.18,.85);
  // Store three unorm8 values as one exact integer in the existing f32.
  // Decode before raster interpolation. Foam is the remaining weight.
  let finish=f32(pack4x8unorm(vec4f(rough,mat.x,mat.z,0.)));
  var radius=.79*gain*(1.+.21*lobe)+ridge;
  if(emboss!=0.){
    radius=max(0.,min(radius,.96-length(axis))+emboss);
  }
  if(id.y>=N){
    strand(id.x,id.y-N,axis,radius,finish,mat,roll);
    return;
  }
  // Low to high along each semicircle.
  let band=min(phase,1.-phase)*24.-.5;
  let relief=reliefAt(f32(i)*.2,band);
  let foam=select(mat.y,.32+.68*mat.y,finishIndex()==0u);
  let r=clamp(radius+.79*gain*(foam*relief.x+mat.z*.24*relief.y),0.,.96-length(axis));
  generated[id.x*STRIDE+id.y]=vec4f(f32(i)*DX,axis+r*vec2f(cos(a+roll),sin(a+roll)),finish);
}

// Wrap inside each individual loop, including its final strip.
fn around(row:u32,stepBy:u32)->u32 {
  if(row<N){return (row+stepBy)%N;}
  return (row/4u)*4u+(row+stepBy)%4u;
}
fn point(i:u32,j:u32)->vec4f {
  let p=points[i*STRIDE+j];
  let angle=select(TAU*(u.controls.z-.35),0.,u.controls.w>0.);
  let c=cos(angle);
  let s=sin(angle);
  return vec4f(p.x,c*p.y-s*p.z,s*p.y+c*p.z,p.w);
}
fn sun()->vec3f {
  let angle=(u.controls.y-.5)*4.8;
  return normalize(vec3f(.48*sin(angle),-.95*cos(angle),.63));
}
// Orthographic light projection. Shear preserves the full time resolution
// in the shadow map. Points along a light ray share the same texel.
fn shadowCoord(p:vec3f)->vec3f {
  let l=sun();
  let x=p.x-p.z*l.x/l.z;
  let y=dot(p.yz,normalize(vec2f(l.z,-l.y)));
  return vec3f((x+DX*.5)/LENGTH,.5+.5*y,.5-.48*p.z);
}
fn clip(q:vec3f)->vec4f {return vec4f(q.x*2.-1.,1.-q.y*2.,q.z,1.);}
@vertex fn castShadow(@builtin(vertex_index) v:u32,@builtin(instance_index) j:u32)->@builtin(position) vec4f {
  return clip(shadowCoord(point(v/2u,around(j,v%2u)).xyz));
}
struct SurfacePoint {
  @builtin(position) clipPosition:vec4f,
  @location(0) world:vec3f,
  @location(1) normal:vec3f,
  @location(2) color:vec3f,
  @location(3) finish:vec3f,
  @location(4) fibre:vec4f,
}
@vertex fn project(@builtin(vertex_index) v:u32,@builtin(instance_index) row:u32)->SurfacePoint {
  return surfaceAt(v/2u,around(row,v%2u));
}
fn surfaceAt(i:u32,j:u32)->SurfacePoint {
  let p=point(i,j);
  let tangent=point(i,around(j,1u)).xyz-point(i,around(j,N-1u)).xyz;
  let along=point(min(i+1u,6143u),j).xyz-point(max(i,1u)-1u,j).xyz;
  let n=normalize(cross(tangent,along)+vec3f(0.,0.,1e-8));
  let b=(bands(i32(i)-1)+bands(i32(i))*2.+bands(i32(i)+1))*.25;
  let dye=hue(Section(b,vec4f(0.),vec4f(0.),vec4f(0.)));
  let q=vec3f((p.x+DX*.5)/LENGTH,.5+.5*p.y,.5-.48*p.z);
  let strength=select(0.,smoothstep(0.,.044,length(tangent)),j>=N);
  return SurfacePoint(clip(q),p.xyz,n,dye,unpack4x8unorm(u32(p.w)).xyz,vec4f(normalize(along),strength));
}

// Visibility and approximate single scattering. Convert the distance from
// the nearest blocker into world units along the light ray. Air gaps count
// as dense medium too, so detached strands cast conservative dark shadows.
// Fixed nine taps, no temporal noise, secondary rays or multi-bounce GI.
fn shadow(p:vec3f,n:vec3f,l:vec3f)->vec2f {
  let q=shadowCoord(p+n*.012);
  let size=vec2i(textureDimensions(sunDepth));
  let xy=vec2i(q.xy*vec2f(size));
  var light=vec2f(0.);
  for(var y=-1;y<=1;y++){
    for(var x=-1;x<=1;x++){
      let depth=textureLoad(sunDepth,clamp(xy+vec2i(x,y),vec2i(0),size-1),0);
      let path=max(0.,q.z-.006-depth)/(.48*l.z);
      light+=vec2f(select(0.,1.,path==0.),exp(-14.*path));
    }
  }
  return light/9.;
}

// Cook-Torrance dielectric BRDF with GGX distribution, Smith masking,
// Schlick Fresnel, directional shadow and diffuse sky illumination.
@fragment fn illuminate(f:SurfacePoint)->@location(0) vec4f {
  let n=normalize(f.normal);
  let v=vec3f(0.,0.,1.);
  let l=sun();
  let h=normalize(v+l);
  let nl=max(0.,dot(n,l));
  let nv=max(.001,n.z);
  let nh=max(0.,dot(n,h));
  // Anisotropic GGX follows the measured ribs and the individual fibres.
  let polish=f.finish.y;
  let ribs=f.finish.z;
  let foam=max(0.,1.-polish-ribs);
  let strandMix=f.fibre.w;
  let b=normalize(cross(n,f.fibre.xyz)+vec3f(1e-7));
  let t=cross(b,n);
  let shell=f.finish.x*f.finish.x*mix(vec2f(1.),vec2f(.52,1.85),ribs);
  let slope=mix(shell,vec2f(.055,.23)+f.finish.x*vec2f(.10,.31),strandMix);
  // Bound glints on subpixel facets by folding normal variation over
  // the pixel into the GGX slope variance.
  let dx=dpdx(n);
  let dy=dpdy(n);
  let alpha=sqrt(slope*slope+min(.025,.08*(dot(dx,dx)+dot(dy,dy))));
  let ht=vec2f(dot(h,t),dot(h,b))/alpha;
  let den=select(1.,dot(ht,ht)+nh*nh,nh>0.);
  let d=select(0.,1./(3.14159265*alpha.x*alpha.y*den*den),nh>0.);
  let gv=nl*length(vec3f(alpha*vec2f(t.z,b.z),nv));
  let gl=nv*length(vec3f(alpha*vec2f(dot(l,t),dot(l,b)),nl));
  let fresnel=.045+.955*pow(1.-h.z,5.);
  let spec=d*fresnel*.5/max(.0001,gl+gv);
  let base=pow(clamp(.04+.84*f.color,vec3f(0.),vec3f(1.)),vec3f(2.2));
  let light=shadow(f.world,n,l);
  let diffuse=(1.-fresnel)*base/3.14159265;
  // Porous material redistributes some key light into a broader lobe.
  let wrap=max(0.,dot(n,l)+.55)/(1.55*1.55);
  let direct=4.6*light.x*(mix(nl,wrap,.74*foam)*diffuse+nl*spec);
  let sky=base*(.10+.16*max(0.,-n.y));
  let grazing=1.-clamp(nv,0.,1.);

  // A fixed broad strip in the studio environment. The polished shell
  // reflects it even opposite the key. Use the view Fresnel here.
  let reflected=reflect(-v,n);
  let window=dot(reflected,normalize(vec3f(-.18,.96,.24)));
  let coat=.04+.96*pow(grazing,5.);
  let strip=polish*coat*2.7*smoothstep(.946,.998,window);
  let fibre=max(strandMix,ribs);
  let sheen=fibre*grazing*grazing*(1.-abs(dot(h,t)));
  let scatter=sqrt(base)*(light.y*(.055+.42*strandMix+.65*sheen)
                +foam*(.11+.17*light.y)*(1.-nl));
  let rgb=sky+direct+scatter+vec3f(strip);
  return vec4f(rgb/(1.+rgb),1.);
}
