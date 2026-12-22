struct State {
  viewport: vec4f, // pixel dimensions, vertical, profile
  controls: vec4f, // deck, brightness, twist, fuzz
  track: vec4f, // time, duration, beat index at grid[0], period
  mixState: vec4f, // speed, outside, preview style, transition time
  pins: array<vec4f,4>,
  device: vec4f, // pixels per point, sRGB attachment, tile start, flags (edit=1, bass=2, structure=4)
  region: vec4f, // loop bounds, shared head fraction, source seconds across map
  grid: array<vec4f,7>,
  grain: array<vec4f,8>, // source start, exclusive end, played root, mode sign
  phrases: vec4f, // temporary origin and up to three future times
}
struct Section {
  bands: vec4f,
  textureMix: vec4f,
  vocal: vec4f,
  wave: vec4f,
}
@group(0) @binding(0) var<uniform> u: State;
@group(0) @binding(1) var<storage,read> bins: array<vec2u>;
fn line(d:f32, px:f32)->f32 {return 1.-smoothstep(.25*px,px,abs(d));}
fn hue(s: Section) -> vec3f {
  let f=s.bands.xyz*vec3f(2.05,1.,1.45);
  let e=f/max(.015,max(f.x,max(f.y,f.z)));
  let c=e*e*e;
  return vec3f(.06,.085,.19)+c.x*vec3f(.95,.10,.065)+c.y*vec3f(.06,.79,.20)+c.z*vec3f(.09,.13,.84);
}
