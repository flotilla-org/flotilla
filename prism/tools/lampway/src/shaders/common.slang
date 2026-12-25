// Metres, +Y up. The sunset lies near +Z.
#include "../../../../crates/world/src/shaders/lens.slang"
#include "../../../../crates/world/src/shaders/sunlight.slang"

static const int LAMPS = 12;
static const int CAPSULES = 6;
static const float PI = 3.14159265;

struct Light { float4 at; float4 glow; }
struct Capsule { float4 a; float4 b; }
struct Scene {
    float4 sky;      // slope of the sun, dusk 0..1, seconds, top of the fog
    float4 sunlight; // rgb, visible share of the disc
    float4 rider;    // position, land horizon there
    float4 travel;   // velocity, seconds the shutter is open
    float4 place;    // lake level, station, sunset yaw, fog per metre
    Light lamps[LAMPS];
    Capsule body[CAPSULES];
    float4 lit[16];  // glow of each course lamp
    Transform before; // camera when the shutter opened
    float4 depth; // sky clip depth, signed runner offset
}
[[vk::binding(0,1)]] ConstantBuffer<Scene> scene;

float hash1(float p) { var x = frac(p * .1031); x *= x + 33.33; return frac(x * (x + x)); }
float3 hash3(float p) {
    var q = frac(float3(p) * float3(.1031, .1030, .0973));
    q += dot(q, q.yzx + 33.33);
    return frac((q.xxy + q.yzz) * q.zyx);
}
float hash2(float2 p) {
    var q = frac(p.xyx * float3(.1031, .1030, .0973));
    q += dot(q, q.yzx + 33.33);
    return frac((q.x + q.y) * q.z);
}
float noise(float2 p) {
    let i = floor(p);
    var f = frac(p);
    f = f * f * (3. - 2. * f);
    return lerp(lerp(hash2(i), hash2(i + float2(1., 0.)), f.x),
               lerp(hash2(i + float2(0., 1.)), hash2(i + 1.), f.x), f.y);
}
float fbm(float2 p) {
    return noise(p) * .53 + noise(p * 2.03 + 7.1) * .27 + noise(p * 4.1 + 3.7) * .13 + noise(p * 8.3) * .07;
}
// Fades a pattern of this size out before it can shimmer.
float keep(float size, float footprint) { return 1. - smoothstep(size * .28, size * .9, footprint); }

float2 sunset() { return float2(sin(scene.place.z), cos(scene.place.z)); }
float3 sun_ray() { let a = sunset(); return normalize(float3(a.x, scene.sky.x, a.y)); }

// Air without clouds or land. Cheap enough for reflections and fog.
float3 air_colour(float3 ray, float soft) {
    let dusk = scene.sky.y;
    let flat = normalize(ray.xz + 1e-5);
    let toward = .5 + .5 * dot(flat, sunset());
    let warm = pow(toward, 3.2);
    let up = max(ray.y, 0.);
    let low = lerp(float3(.20, .19, .30), float3(1.55, .60, .20), warm) * lerp(1., .34, dusk);
    let mid = lerp(float3(.13, .19, .33), float3(.62, .36, .30), warm) * lerp(1., .36, dusk);
    let top = lerp(float3(.050, .105, .235), float3(.018, .040, .115), dusk);
    var c = lerp(low, mid, 1. - exp(-up * 8.5));
    c = lerp(c, top, 1. - exp(-up * 3.1));
    let s = max(dot(ray, sun_ray()), 0.);
    let glow = scene.sunlight.w;
    c += float3(1.9, .80, .24) * pow(s, lerp(38., 12., soft)) * glow * .8;
    c += float3(3.6, 1.75, .62) * pow(s, lerp(420., 46., soft)) * glow * lerp(1., .25, soft);
    return c;
}

// Fog lies in the valley as a flat layer. Under it the air is clearer.
// Integrated along the ray.
static const float SOFT = 4.5;
static const float LAYER = 19.;
static const float UNDER = .16;
float fog_at(float y) {
    let h = y - scene.sky.w;
    return h < -LAYER ? UNDER : (h < 0. ? 1. : exp(-h / SOFT));
}
float fog_below(float y) {
    let h = y - scene.sky.w;
    return h < -LAYER ? -LAYER + (h + LAYER) * UNDER : (h < 0. ? h : SOFT * (1. - exp(-h / SOFT)));
}
float fog_depth(float y0, float y1, float dist) {
    let dy = y1 - y0;
    let mean = abs(dy) < .05 ? fog_at(y0) : abs(fog_below(y1) - fog_below(y0)) / abs(dy);
    return scene.place.w * mean * dist;
}
// Light scattered into the ray by the lamps near it, for thin even fog.
float3 lamp_air(float3 ray, float dist) {
    var sum = float3(0.);
    for (var i = 0; i < LAMPS; i++) {
        let glow = scene.lamps[i].glow;
        if (glow.w <= 0.) { continue; }
        let to = scene.lamps[i].at.xyz - frame.eye.xyz;
        let along = dot(to, ray);
        let off = sqrt(max(dot(to, to) - along * along, .012));
        let arc = (atan((dist - along) / off) + atan(along / off)) / off;
        let thick = scene.place.w * max(fog_at(scene.lamps[i].at.y), .34 * scene.sky.y) + .0011;
        sum += glow.rgb * max(arc - .10, 0.) * thick * exp(-abs(along) * (thick * 1.6 + .008));
    }
    return sum * .085;
}
float3 fog_colour(float3 ray, float y) {
    let deep = max(scene.sky.w - y, 0.);
    let sun = scene.sunlight.w * exp(-deep * .055);
    let s = max(dot(ray, sun_ray()), 0.);
    let cool = lerp(float3(.21, .25, .36), float3(.040, .070, .135), scene.sky.y) * lerp(1., .55, saturate(deep * .035));
    return cool + float3(1.15, .52, .22) * sun * (.16 + .55 * pow(s, 5.) + 1.4 * pow(s, 60.));
}
// Everything between the lens and a surface.
float3 through_air(float3 c, float3 p) {
    let to = p - frame.eye.xyz;
    let dist = length(to);
    let ray = to / max(dist, .001);
    let fog = 1. - exp(-fog_depth(frame.eye.y, p.y, dist));
    let haze = 1. - exp(-dist * float3(.00075, .00095, .00125));
    var x = lerp(c, air_colour(normalize(float3(ray.x, max(ray.y, .01), ray.z)), .8) * .85, haze);
    x = lerp(x, fog_colour(ray, lerp(frame.eye.y, p.y, .35)), fog);
    return x + lamp_air(ray, dist);
}

// Share of light left after the rider, from a point along a ray.
float past_body(float3 p, float3 ray, float reach, float soft) {
    var open = 1.;
    for (var i = 0; i < CAPSULES; i++) {
        let a = scene.body[i].a.xyz;
        let r = scene.body[i].a.w;
        let v = scene.body[i].b.xyz - a;
        let w = p - a;
        let c = dot(v, v);
        let b = dot(ray, v);
        let e = dot(v, w);
        let t = saturate((e - b * dot(ray, w)) / max(c - b * b, 1e-4));
        let s = clamp(dot(a + v * t - p, ray), 0., reach);
        let gap = length(w + ray * s - v * saturate(dot(p + ray * s - a, v) / max(c, 1e-5)));
        open = min(open, smoothstep(r * .55 - soft * s * .5, r * 1.05 + soft * s, gap));
    }
    return open;
}
