// Shared by every loom pass. Units are centimetres. X runs along the weft,
// +Z from the woven edge (the fell, z = 0) towards the heddles.
#include "../../../world/src/shaders/lens.slang"
#include "../../../world/src/shaders/sunlight.slang"

struct Loom {
    float pick; // whole picks thrown
    float phase; // progress through this one
    float shed; // 0 previous lift, 1 this pick's lift
    float woven; // picks beaten into the cloth
    float reed; // z of the reed
    float shuttle; // x of the shuttle
    float heading; // +1 or -1
    float seconds;
    float fine;    // weight of single-thread shadows
    float broad;   // weight of shadows from solids and cloth
    float haze;    // dust per centimetre
    float reserved;
}
[[vk::binding(0,1)]] ConstantBuffer<Loom> loom;

static const float ENDS = 1600.;
static const float PITCH = .1;
static const float HALF = 80.;
static const float HEDDLE = 20.;
static const float LIFT = 9.;
static const float SLOPE = LIFT / HEDDLE;
static const float THREAD = .031;
static const float PI = 3.14159265;

float hash1(float p) {
    var x = frac(p * .1031);
    x *= x + 33.33;
    return frac(x * (x + x));
}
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

// The woven picture, a moth. One where the weft shows, zero for bare warp.
float figure(float x, float v) {
    let p = float2(abs(x), v - 90.);
    // Border and scattered sprigs.
    if (p.x > 74.) { return step(.5, frac((v + 1.4 * abs(p.x - 77.)) / 6.)); }
    if (p.x > 72.5) { return 1.; }
    // Body and antennae.
    let body = length(p / float2(3.6 - 1.4 * smoothstep(-6., -26., p.y), 25.) + float2(0., .16));
    if (body < 1.) { return step(.35, frac(p.y / 3.2)); }
    if (abs(p.x - 2. - .021 * (p.y - 18.) * (p.y - 18.)) < .9 && p.y > 18. && p.y < 44.) { return 1.; }
    let r = length(p);
    let a = atan2(p.y, p.x);
    let fore = 68. * pow(max(cos((a - .42) * 1.55), 0.), .42);
    let hind = 47. * pow(max(cos((a + .78) * 1.42), 0.), .5) * (1. + .05 * sin(a * 22.));
    let front = r < fore;
    let edge = ((front) ? fore : hind);
    if (r < edge) {
        let t = r / edge;
        // An eye on every wing.
        let spot = ((front) ? float2(37., 17.) : float2(21., -19.));
        let d = length(p - spot) / ((front) ? 9.5 : 7.5);
        if (d < 1.) { return step(.5, frac(d * 1.7 + .35)); }
        if (t > .91) { return 1.; }
        if (t > .85) { return 0.; }
        if (t > .77) { return step(.45, frac(a * 13.)); }
        if (t > .72) { return 0.; }
        // Veins fan out from the root of the wing.
        return step(.17, abs(frac(a * 5.2 + .2) - .5) * min(r / 9., 1.));
    }
    let cell = frac(float2(x / 14. + .5 * floor(v / 12.), v / 12.)) - .5;
    let sprig = abs(cell.x) * 14. + abs(cell.y) * 12.;
    return step(sprig, 1.6);
}
// Eight-end satin. True when the warp end passes over this pick.
bool raised(float end, float pick) {
    let bound = (int(end) + 3 * int(pick)) % 8 == 0;
    let weft = figure((end + .5) * PITCH - HALF, pick * PITCH) > .5;
    return weft == bound;
}
float height(float end) {
    let before = ((raised(end, loom.pick - 1.)) ? 1. : -1.);
    let now = ((raised(end, loom.pick)) ? 1. : -1.);
    return lerp(before, now, loom.shed);
}

// Expected sunlight below the upper sheet when single ends cannot be
// resolved: the open fraction where the ray crosses it.
float open_light(float3 p) {
    let l = frame.sun.xyz;
    let s = (SLOPE * p.z - p.y) / (l.y - SLOPE * l.z);
    let q = p + l * s;
    if (s < .15 || q.z < 0. || q.z > HEDDLE || abs(q.x) > HALF) { return 1.; }
    let bare = figure(q.x, loom.pick * PITCH);
    return lerp(.42, .91, lerp(.12, bare, loom.shed));
}
// Sunlight arrives through a tall barred window behind the weaver. The bars
// fall across the finished cloth and the floor. The shed itself sits inside
// one pane while the lens is in it, so its light is only broken by thread.
float panes(float3 p) {
    let low = smoothstep(-20., -40., p.y);
    let where = max(max(smoothstep(-3., -16., p.z), low), loom.broad);
    if (where <= 0.) { return 1.; }
    let l = frame.sun.xyz;
    let q = p + l * ((-300. - p.z) / l.z);
    let across = abs(frac((q.x - 96.7) / 150.) - .5) * 150.;
    let rise = abs(frac((q.y - 118.5) / 200.) - .5) * 200.;
    // Soft over the seven centimetres that the sun's disc covers from here.
    let bars = smoothstep(2., 9., across) * smoothstep(2.5, 11., rise);
    let opening = smoothstep(190., 150., abs(p.x)) * smoothstep(-200., -160., p.z) * smoothstep(150., 110., p.z);
    return lerp(1., bars * lerp(1., opening, low), where);
}
float map_light(float3 p, bool wide) {
    let s = sunPoint(p);
    let mean = open_light(p) * panes(p);
    let trust = max(loom.fine, loom.broad);
    if (s.edge >= 1. || trust <= 0.) { return mean; }
    let texel = frame.sun.w;
    var sum = 0.;
    if (wide) {
        for (var j = -1; j <= 1; j++) {
            for (var i = -1; i <= 1; i++) {
                sum += depthMap.SampleCmpLevelZero(comparison, s.uv + float2(float(i), float(j)) * texel * 1.25, s.depth - .0004);
            }
        }
        sum /= 9.;
    } else {
        sum = depthMap.SampleCmpLevelZero(comparison, s.uv, s.depth - .0004);
    }
    // Far away the map holds only solids and cloth. The open fraction stands
    // in for threads finer than its texels.
    let known = loom.fine > 0. ? sum * panes(p) : sum * mean;
    return lerp(known, mean, max(s.edge, 1. - trust));
}

// Light that has already bounced. The room is cool, wood and silk are warm.
float3 ambient(float3 p, float3 n) {
    let within = smoothstep(0., 1.5, SLOPE * p.z - abs(p.y)) * step(0., p.z) * step(p.z, HEDDLE);
    let glow = open_light(float3(p.x, -SLOPE * p.z, p.z)) * within;
    let above = float3(.15, .25, .47) * (.5 + .5 * n.y);
    let below = float3(.20, .11, .055) * (.5 - .5 * n.y);
    let ends = float3(.10, .14, .22) * abs(n.x);
    return (above + below + ends) * lerp(1., .42, within) + float3(.50, .27, .115) * glow * (.32 - .2 * n.y);
}

// The unlit workshop, seen past the ends of the loom.
float3 room(float3 ray) {
    let toward = max(dot(ray, frame.sun.xyz), 0.);
    let high = smoothstep(-.3, .9, ray.y);
    var c = lerp(float3(.012, .010, .012), float3(.030, .036, .055), high);
    c += float3(.42, .20, .08) * pow(toward, 5.);
    c += float3(9., 6., 3.2) * pow(toward, 90.);
    // Tall windows on the far wall beyond the selvedge.
    let q = ray.zy / max(abs(ray.x), .001);
    let bay = abs(frac(q.x * 1.6 + .5) - .5);
    let pane = smoothstep(.40, .24, bay) * smoothstep(-.12, .0, q.y) * smoothstep(1.3, .5, q.y);
    c += float3(.16, .21, .30) * pane * step(.001, abs(ray.x));
    return c;
}
