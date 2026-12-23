// Ridge cap visibility and reconstruction. All positions and curvatures are in
// world metres. A view starts with both visibility buffers cleared to zero.
// Independent depth and ID dispatches implement a lexicographic winner on
// devices without an atomic integer wide enough to hold both fields together.
struct Lens {
    clip: mat4x4f,
    inverse: mat4x4f,
    light: mat4x4f,
    eye: vec4f,
    sun: vec4f,
    motion: vec4f,
}
fn extent() -> vec2u { return vec2u(round(1. / lens.motion.zw)); }
override raw: bool = false;
struct Disc {
    centre: vec4f, // centre.xyz, tangent-plane radius
    facing: vec4f, // normal.xyz, positive inverse sphere radius
    tint: vec4f,
}
struct Hit {
    paint_depth: vec4f,
    normal_valid: vec4f,
}
@group(0) @binding(0) var<uniform> lens: Lens;
@group(0) @binding(1) var<storage, read> discs: array<Disc>;
@group(0) @binding(2) var<storage, read_write> distances: array<atomic<u32>>;
@group(0) @binding(3) var<storage, read_write> owners: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> occupied: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> hits: array<Hit>;

fn screen(h: vec4f) -> vec2f {
    return (vec2f(.5) + vec2f(.5, -.5) * (h.xy / h.w)) * vec2f(extent());
}
fn ray_at(pixel: vec2f) -> vec3f {
    let uv = (pixel / vec2f(extent()) - .5) * vec2f(2., -2.);
    let p = lens.inverse * vec4f(uv, .5, 1.);
    return normalize(p.xyz - lens.eye.xyz * p.w);
}
fn index_of(p: vec2u) -> u32 {
    return p.x + p.y * extent().x;
}

// Intersect k * |x|² + 2 n.x = 0, where x is relative to the cap's
// summit. Shift the origin to the closest point along the ray and use
// the rationalised near root, including the plane limit k = 0.
fn crossing(c: vec3f, n: vec3f, k: f32, radius: f32, ray: vec3f) -> f32 {
    let along = dot(ray, c);
    let delta = ray * along - c;
    let b = dot(ray, n);
    let a = k * dot(delta, delta) + 2. * dot(n, delta);
    let determinant = b * b - k * a;
    if determinant <= 0. { return 0.; }
    let root = sqrt(determinant);
    var s: f32;
    if b < 0. {
        s = a / (root - b);
    } else {
        if k < 1e-6 { return 0.; }
        s = -(root + b) / k;
    }
    let x = delta + s * ray;
    let tangent = x - dot(n, x) * n;
    if dot(tangent, tangent) > radius * radius || 1. + k * dot(n, x) < 0. {
        return 0.;
    }
    return along + s;
}

fn submit(pixel: vec2u, t: f32, id: u32, pick: bool) {
    let slot = index_of(pixel);
    let bits = bitcast<u32>(1. / t);
    if !pick {
        atomicMax(&distances[slot], bits);
    } else if atomicLoad(&distances[slot]) == bits {
        // Encode the sentinel separately from disc zero. Later child
        // samples take precedence over their parents on a depth tie.
        atomicMax(&owners[slot], id + 1u);
        let tile = pixel / 8u;
        atomicStore(&occupied[tile.y * ((extent().x + 7u) / 8u) + tile.x], 1u);
    }
}

fn scatter(id: u32, lane: u32, pick: bool) {
    // Exactly one workgroup is dispatched per uploaded disc.
    let disc = discs[id];
    let radius = disc.centre.w;
    if radius <= 0. { return; }
    let c = disc.centre.xyz - lens.eye.xyz;
    let n = disc.facing.xyz;
    let k = disc.facing.w;
    let sine = min(k * radius, 1.);
    if dot(n, c) >= sine * length(c) { return; }
    let h = lens.clip * vec4f(disc.centre.xyz, 1.);
    // Bound the spherical cap by its chord, then project a box around it.
    // Perspective magnifies the near edge even far off the optical axis.
    let reach = radius * sqrt(2. / (1. + sqrt(max(0., 1. - sine * sine))));
    if h.w + reach <= 0. { return; }
    let fx = length(vec3f(lens.clip[0].x, lens.clip[1].x, lens.clip[2].x));
    let fy = length(vec3f(lens.clip[0].y, lens.clip[1].y, lens.clip[2].y));
    // A sample beside the eye may straddle w=0 yet be wholly outside the
    // viewing cone. Reject in homogeneous space before perspective division.
    // Triangle inequality bounds the change in |clip.xy| - clip.w for any
    // point within reach, including an asymmetric sub-frustum.
    if any(abs(h.xy) - h.ww > reach * (vec2f(fx, fy) + 1.)) { return; }
    var lo = vec2i(0);
    var hi = vec2i(extent()) - 1;
    if h.w > reach {
        let at = screen(h);
        let span = .5 * vec2f(extent()) * (vec2f(fx, fy) + abs(h.xy / h.w))
                   * (reach / (h.w - reach));
        if max(span.x, span.y) < .707107 {
            if lane == 0u && all(at >= vec2f(0.)) && all(at < vec2f(extent()))
               && h.z >= 0. && h.z <= h.w {
                submit(vec2u(at), length(c), id, pick);
            }
            return;
        }
        lo = max(lo, vec2i(ceil(at - span - .5)));
        hi = min(hi, vec2i(floor(at + span - .5)));
    }
    if any(hi < lo) { return; }
    let extent = vec2u(hi - lo + 1);
    for (var i = lane; i < extent.x * extent.y; i += 64u) {
        let pixel = vec2u(lo) + vec2u(i % extent.x, i / extent.x);
        let ray = ray_at(vec2f(pixel) + .5);
        let t = crossing(c, n, k, radius, ray);
        if t <= 0. { continue; }
        let point = lens.clip * vec4f(lens.eye.xyz + t * ray, 1.);
        if point.z >= 0. && point.z <= point.w { submit(pixel, t, id, pick); }
    }
}

@compute @workgroup_size(64)
fn depth(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) lane: u32) {
    scatter(group.x, lane, false);
}

@compute @workgroup_size(64)
fn owner(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) lane: u32) {
    scatter(group.x, lane, true);
}

// Fit RGB as an affine function of projected sample position around the
// pixel. Normal and range rejection keeps separate layers from bleeding.
// A small diagonal prior makes coincident centres converge to their mean.
fn estimate(p: vec2u, distance: f32, n: vec3f, centre: Disc) -> vec3f {
    let pixel = vec2f(p) + .5;
    let scale = centre.centre.w * f32(extent().y) / max(distance, .001);
    let radius = select(1, 2, scale > 1.5);
    let sigma = clamp(.65 + scale * .13, .65, 1.25);
    var mass = 0.;
    var first = vec2f(0.);
    var second = vec3f(0.);
    var total = vec3f(0.);
    var horizontal = vec3f(0.);
    var vertical = vec3f(0.);
    var low = centre.tint.rgb;
    var high = low;
    for (var y = -radius; y <= radius; y++) {
        for (var x = -radius; x <= radius; x++) {
            let q = vec2i(p) + vec2i(x, y);
            if any(q < vec2i(0)) || any(q >= vec2i(extent())) { continue; }
            let slot = index_of(vec2u(q));
            let who = atomicLoad(&owners[slot]);
            if who == 0u { continue; }
            let d = 1. / bitcast<f32>(atomicLoad(&distances[slot]));
            if abs(d - distance) > .035 * distance { continue; }
            let grain = discs[who - 1u];
            let similarity = smoothstep(.45, .87, dot(n, grain.facing.xyz));
            if similarity <= 0. { continue; }
            let clip = lens.clip * vec4f(grain.centre.xyz, 1.);
            if clip.w <= .001 { continue; }
            let offset = screen(clip) - pixel;
            let w = similarity * exp(-.5 * dot(offset, offset) / (sigma * sigma));
            if w < 1e-6 { continue; }
            let rgb = grain.tint.rgb;
            mass += w;
            first += w * offset;
            second += w * offset.xxy * offset.xyy;
            total += w * rgb;
            horizontal += w * offset.x * rgb;
            vertical += w * offset.y * rgb;
            low = min(low, rgb);
            high = max(high, rgb);
        }
    }
    if mass < 1e-5 { return centre.tint.rgb; }
    let mu = first / mass;
    let avg = total / mass;
    let cov = second / mass - mu.xxy * mu.xyy + vec3f(.04, 0., .04);
    let det = max(1e-6, cov.x * cov.z - cov.y * cov.y);
    let correction = vec2f(mu.x * cov.z - mu.y * cov.y, mu.y * cov.x - mu.x * cov.y) / det;
    let result = avg - (horizontal / mass - avg * mu.x) * correction.x
                     - (vertical / mass - avg * mu.y) * correction.y;
    return clamp(result, low, high);
}

@compute @workgroup_size(8, 8)
fn reconstruct(@builtin(global_invocation_id) pos: vec3u) {
    let p = pos.xy;
    if any(p >= extent()) { return; }
    // The draw uses this same mask. Untouched hits from older lenses stay hidden.
    let tile = p / 8u;
    if atomicLoad(&occupied[tile.y * ((extent().x + 7u) / 8u) + tile.x]) == 0u { return; }
    let slot = index_of(p);
    let id = atomicLoad(&owners[slot]);
    if id == 0u {
        hits[slot] = Hit(vec4f(0.), vec4f(0.));
        return;
    }
    let d = 1. / bitcast<f32>(atomicLoad(&distances[slot]));
    let disc = discs[id - 1u];
    let point = lens.eye.xyz + ray_at(vec2f(p) + .5) * d;
    let n = normalize(disc.facing.xyz + disc.facing.w * (point - disc.centre.xyz));
    let clip = lens.clip * vec4f(point, 1.);
    var tint = disc.tint.rgb;
    if !raw { tint = estimate(p, d, n, disc); }
    hits[slot] = Hit(vec4f(tint, clamp(clip.z / clip.w, 0., 1.)), vec4f(n, select(1., 24., disc.tint.w == 24.)));
}
