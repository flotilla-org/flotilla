// Rest XZ never changes. Write the animated components once for all lenses.
struct Vertex { p: vec4f, n: vec4f, c: vec4f }
struct Wake { seconds: f32, boat: f32, strength: f32, level: f32 }
@group(0) @binding(0) var<uniform> wake: Wake;
@group(0) @binding(1) var<storage, read_write> grid: array<Vertex>;

@compute @workgroup_size(128)
fn animate(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    if i >= arrayLength(&grid) { return; }
    let p = grid[i].p;
    let aft = wake.boat - p.x;
    var crest = 0.;
    var slope = 0.;
    if wake.strength != 0. && aft > 0. && aft < 4. {
        let ridge = abs(p.z) - 0.3 - 0.33 * aft;
        let weight = wake.strength * min(1., aft * 3.) * (1. - aft * 0.25);
        crest = weight * exp(-ridge * ridge * 42.);
        slope = crest * ridge * 2.;
    }
    grid[i].p.y = wake.level + crest * 0.024;
    grid[i].n = vec4f(normalize(vec3f(slope * 0.33, 1., slope * select(-1., 1., p.z >= 0.))), crest * 0.64);
    grid[i].c.x = wake.seconds;
}
