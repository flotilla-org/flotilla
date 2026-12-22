struct Vertex {
    position: vec4f,
    normal: vec4f,
    color: vec4f,
}
struct Pose {
    transform: mat4x4f,
    lamp: f32,
    pulse: f32,
    scale: f32,
    observed: f32,
}
struct Attribute {
    source: u32, owner: u32, kind: f32, roughness: f32, color: vec4f,
}
// prism_core::resident::Vertex, twelve tightly packed words.
struct PartVertex {
    pos: array<f32,3>, normal: array<f32,3>, base: array<f32,4>, part: u32, ink: u32,
}
@group(0) @binding(0) var<storage, read> rest: array<Attribute>;
@group(0) @binding(1) var<storage, read> parts: array<PartVertex>;
@group(0) @binding(4) var<storage, read> bindPose: array<mat4x4f>;
@group(0) @binding(2) var<storage, read> palette: array<Pose>;
@group(0) @binding(3) var<storage, read_write> posed: array<Vertex>;

// Metal can contract products and reassociate sums, shifting silhouette samples.
// Keep glam's f32 rounding points. The finite cap is outside scene coordinates.
fn rounded(v: vec3f) -> vec3f {
    return min(v, vec3f(3.e38));
}
fn rotate(t: mat4x4f, p: vec3f) -> vec3f {
    let x = rounded(t[0].xyz * p.x);
    let y = rounded(t[1].xyz * p.y);
    let z = rounded(t[2].xyz * p.z);
    return rounded(z + rounded(y + x));
}

@compute @workgroup_size(128)
fn articulate(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if i >= arrayLength(&rest) { return; }
    let attr = rest[i];
    let pose = palette[attr.owner];
    let raw = parts[attr.source];
    let bind = bindPose[1u + raw.part];
    let basis = bindPose[0];
    let src = vec3f(raw.pos[0],raw.pos[1],raw.pos[2]);
    let normal = vec3f(raw.normal[0],raw.normal[1],raw.normal[2]);
    let local = rounded(rotate(bind,src) + bind[3].xyz);
    let p = rounded(rounded(local * basis[0].xyz) + basis[1].xyz);
    let n = rotate(bind,normal) * sign(basis[0].xyz);
    let tag = attr.kind;
    var v = Vertex(vec4f(p,tag),vec4f(n,attr.roughness),attr.color);
    let moved = pose.transform[3].xyz + rotate(pose.transform, p);
    v.position = vec4f(moved, tag);
    v.normal = vec4f(rotate(pose.transform, v.normal.xyz), v.normal.w);
    // The metal dial carries local grain coordinates in millimetres.
    if tag == 11.25 {
        v.color = vec4f(v.color.xyz + (moved - p) / pose.scale, v.color.w);
    }
    let power = pose.lamp;
    if power >= 0. && tag != 15. {
        if tag == 12. || tag == 14. {
            v.color.w = power;
        } else if tag == 13. {
            v.color.w = 0.1 * power;
        } else if v.color.w > 0. || any(v.color.xyz > vec3f(0.08)) {
            v.color = vec4f(v.color.xyz * (0.26 + 0.74 * power), power * 5.);
            v.position.w = 10.;
        }
    }
    v.color.w += pose.pulse;
    posed[i] = v;
}
