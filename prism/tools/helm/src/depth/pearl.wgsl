struct Lens {
    camera: mat4x4f, inverse: mat4x4f, light: mat4x4f,
    eye: vec4f, sun: vec4f, motion: vec4f
}
@group(0) @binding(0) var<uniform> lens: Lens;
@group(1) @binding(0) var<uniform> sphere: vec4f;

@vertex fn full(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32(id & 1u), f32(id >> 1u))*4.-1., 0.5, 1.);
}

struct Hit {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32
}
@fragment fn surface(@builtin(position) p: vec4f) -> Hit {
    let ndc = p.xy*lens.motion.zw*vec2f(2.,-2.) + vec2f(-1.,1.);
    let mid = lens.inverse * vec4f(ndc, 0.5, 1.);
    let ray = normalize(mid.xyz - lens.eye.xyz*mid.w);
    let q = sphere.xyz - lens.eye.xyz;
    let z = dot(q,ray);
    let off = q - ray*z;
    let h2 = sphere.w*sphere.w - dot(off,off);
    if h2 < 0. { discard; }
    let xyz = lens.eye.xyz + ray*(z - sqrt(h2));
    let projected = lens.camera * vec4f(xyz,1.);
    if projected.w <= 0. || projected.z < 0. || projected.z > projected.w { discard; }
    let n = normalize(xyz - sphere.xyz);
    let rim = pow(1. - saturate(dot(n,-ray)), 2.);
    let sheen = pow(saturate(dot(n,normalize(lens.sun.xyz-ray))), 35.);
    let color = mix(vec3f(0.22,0.02,0.42),vec3f(0.2,1.5,1.3),rim) + vec3f(sheen);
    return Hit(vec4f(color,1.), projected.z / projected.w);
}
