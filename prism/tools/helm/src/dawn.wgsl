struct Lens {
    camera: mat4x4f, inverse: mat4x4f, light: mat4x4f,
    eye: vec4f, sun: vec4f, motion: vec4f
}
@group(0) @binding(0) var<uniform> lens: Lens;
@group(0) @binding(0) var negative: texture_2d<f32>;

@vertex fn full(@builtin(vertex_index) id:u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32(id & 1u),f32(id >> 1u))*4.-1.,1.,1.);
}

@vertex fn reverse_sky(@builtin(vertex_index) id:u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32(id & 1u),f32(id >> 1u))*4.-1.,0.,1.);
}

@fragment fn sky(@builtin(position) p:vec4f)->@location(0) vec4f{
    return horizon(p,1.);
}

@fragment fn reverse_horizon(@builtin(position) p:vec4f)->@location(0) vec4f{
    return horizon(p,0.);
}

fn horizon(p:vec4f,z:f32)->vec4f{
    let uv=p.xy*lens.motion.zw;
    let far=lens.inverse*vec4f(uv*vec2f(2.,-2.)+vec2f(-1.,1.),z,1.);
    let ray=normalize(far.xyz-far.w*lens.eye.xyz);
    let amber=vec3f(1.7,0.5,0.21);
    let blue=vec3f(0.058,0.17,0.46);
    let disk=distance(ray,normalize(vec3f(-0.18,0.071,1.)));
    let color=mix(amber,blue,smoothstep(-0.045,0.28,ray.y));
    let glow=exp(-disk*9.)+4.*(1.-smoothstep(0.072,0.074,disk));
    return vec4f(color+glow*vec3f(1.4,0.81,0.32),1.);
}

@fragment fn film(@builtin(position) p:vec4f)->@location(0) vec4f{
    let uv=p.xy/vec2f(textureDimensions(negative))-0.5;
    let c=max(textureLoad(negative,vec2i(p.xy),0).rgb,vec3f(0.))*1.25;
    let mapped=c*(2.51*c+0.03)/(c*(2.43*c+0.59)+0.14);
    return vec4f(mapped*(1.-0.48*dot(uv,uv)),1.);
}
