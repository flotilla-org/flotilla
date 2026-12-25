#include "common.slang"

struct Plant { float4 at; float4 look; }
struct Streak { float4 at; float4 velocity; float4 colour; }
[[vk::binding(1,1)]] StructuredBuffer<Plant> plants;
[[vk::binding(2,1)]] StructuredBuffer<Streak> streaks;
[[vk::binding(3,1)]] Texture2DArray pictures;
[[vk::binding(4,1)]] SamplerState soft;
[[vk::binding(5,1)]] StructuredBuffer<float2> wall_uv;

static const int ROAD = 0;
static const int EARTH = 1;
static const int STONE = 2;
static const int IRON = 3;
static const int WOOD = 4;
static const int CLOTH = 5;
static const int LEAF = 6;
static const int GLASS = 7;
static const int SKIN = 8;
static const int WATER = 9;
static const int WINDOW = 10;
static const int BRASS = 11;
static const int FACADE = 12;
static const int MASONRY = 13;

// Layers of the pictures, in the order of `surface.rs`.
static const float CRAG = 0.;
static const float TURF = 1.;
static const float LARCH = 2.;
static const float FERN = 3.;
static const float CLUMP = 4.;
static const float HOUSE = 5.;
// Gradients are always explicit: surfaces are picked inside branches.
float4 picture(float layer, float2 uv, float2 gx, float2 gy) {
    return pictures.SampleGrad(soft, float3(uv, layer), gx, gy);
}

struct Corner {
    [[vk::location(0)]] float4 position:POSITION;
    [[vk::location(1)]] float4 normal:NORMAL;
    [[vk::location(2)]] float4 colour:COLOR0;
}
struct Point {
    float4 clip:SV_Position;
    float3 world:TEXCOORD0;
    float4 normal:TEXCOORD1; // w: land horizon
    float4 colour:TEXCOORD2;
    nointerpolation float2 what:TEXCOORD3; // kind, one for the rider
    float2 uv:TEXCOORD4;
}

// Land has instance 0. The rider is drawn as instance 1, so its pixels can
// carry a mask to the motion pass.
[shader("vertex")]
Point solid(Corner v, uint id:SV_InstanceID, uint vertex:SV_VertexID) {
    Point o;
    o.world = v.position.xyz;
    o.clip = frame.camera.apply(float4(v.position.xyz, 1.));
    o.normal = v.normal;
    if (id == 1u) { o.normal.w = scene.rider.w; }
    o.colour = v.colour;
    o.uv = float2(0.);
    if (v.position.w == MASONRY) { o.uv = wall_uv[vertex]; }
    o.what = float2(v.position.w, float(id));
    return o;
}
[shader("vertex")]
float4 solid_cast(Corner v):SV_Position { return frame.light.apply(float4(v.position.xyz, 1.)); }

// ---- light ----

float distribution(float nh, float a) {
    let d = nh * nh * (a * a - 1.) + 1.;
    return a * a / max(PI * d * d, 1e-6);
}
struct Matter {
    float3 paint;
    float rough;
    float3 f0;
    float thin;  // light that comes through from behind
    float shade; // sky seen from here
    float mirror; // how much of the sky it reflects
}
float3 direct(Matter m, float3 n, float3 v, float3 l, float3 light) {
    let nl = dot(n, l);
    let through = m.thin * pow(saturate(dot(-v, l)), 3.) * 1.6 + m.thin * saturate(-nl) * .45;
    var c = m.paint * (saturate(nl) + through) / PI;
    if (nl > 0.) {
        let h = normalize(l + v);
        let a = max(m.rough * m.rough, .002);
        let nv = max(dot(n, v), .04);
        let k = (m.rough + 1.) * (m.rough + 1.) * .125;
        let g = 1. / ((nl * (1. - k) + k) * (nv * (1. - k) + k) * 4.);
        let f = m.f0 + (1. - m.f0) * pow(1. - saturate(dot(h, v)), 5.);
        c += f * min(distribution(saturate(dot(n, h)), a) * g * nl, 40.);
    }
    return c * light;
}
float3 lit_by_all(Matter m, float3 p, float3 n, float3 v, float horizon, float roof, bool person) {
    // The land's own shadow edge is as soft as the sun is wide.
    let open = smoothstep(horizon - .006, horizon + .016, scene.sky.x);
    var sun = open * scene.sunlight.w;
    if (sun > .001) { sun *= lerp(visibility(p, n), 1., sunPoint(p).edge * (1. - roof)); }
    var c = direct(m, n, v, sun_ray(), scene.sunlight.rgb * sun);

    // Skylight from above, and what the ground returns.
    let flat = sunset();
    let side = .5 + .5 * dot(n, normalize(float3(flat.x, .25, flat.y)));
    let sky = lerp(lerp(float3(.25, .32, .52), float3(.115, .165, .30), scene.sky.y),
                   lerp(float3(1.02, .60, .40), float3(.36, .22, .22), scene.sky.y), side * side * .62);
    let ground = lerp(float3(.13, .095, .07), float3(.035, .035, .045), scene.sky.y);
    let ambient = lerp(ground, sky, .5 + .5 * n.y) * m.shade * lerp(1., .34, roof);
    c += m.paint * ambient;

    for (var i = 0; i < LAMPS; i++) {
        let glow = scene.lamps[i].glow;
        if (glow.w <= 0.) { continue; }
        let to = scene.lamps[i].at.xyz - p;
        let d2 = dot(to, to);
        let far = scene.lamps[i].at.w;
        if (d2 > far * far) { continue; }
        let d = sqrt(d2);
        let l = to / d;
        let edge = 1. - pow(d / far, 4.);
        var reach = edge * edge / (d2 + .06);
        // A lamp throws the rider's shadow along the road as it goes by.
        if (!person && d > .5) { reach *= past_body(p + n * .02, l, d - .2, .055); }
        c += direct(m, n, v, l, glow.rgb * reach);
    }

    // Mirror of the sky. Rough surfaces see a blurred one.
    if (m.mirror > 0.) {
        var r = reflect(-v, n);
        r.y = abs(r.y);
        let nv = saturate(dot(n, v));
        let f = m.f0 + (max(float3(1. - m.rough), m.f0) - m.f0) * pow(1. - nv, 5.);
        var seen = air_colour(normalize(r + n * m.rough * .5), saturate(m.rough * 1.5));
        // Hills stand along the horizon in most directions.
        seen *= lerp(.35, 1., smoothstep(-.02, .22 + .2 * m.rough, r.y + .16 * dot(normalize(r.xz + 1e-5), flat)));
        if (!person) { seen *= past_body(p, r, 6., .02 + .4 * m.rough); }
        c += seen * f * m.mirror * m.shade * lerp(1., .12, roof);
    }
    return c;
}

// ---- surfaces ----

float3 bump(float3 n, float3 p, float h, float amount) {
    let dx = ddx(p);
    let dy = ddy(p);
    let r1 = cross(dy, n);
    let r2 = cross(n, dx);
    let det = dot(dx, r1);
    let g = (ddx(h) * r1 + ddy(h) * r2) * sign(det);
    return normalize(abs(det) * n - g * amount + 1e-9 * n);
}
// Share of a pixel covered by a line of this width, repeating every step.
float line(float x, float step, float width, float footprint) {
    let w = max(footprint, .004);
    let d = abs(frac(x / step + .5) - .5) * step;
    return saturate((width * .5 + w * .5 - d) / w) * min(1., width / w);
}

// Slate from whichever sides the surface faces. One tile spans `size` metres.
struct Facing { float3 share; float3 gx; float3 gy; float size; }
Facing facing(float3 n, float3 p, float size) {
    var w = pow(abs(n), 5.);
    w /= w.x + w.y + w.z;
    w = saturate(w - .06);
    return Facing(w / (w.x + w.y + w.z), ddx(p) / size, ddy(p) / size, size);
}
float4 crag(Facing o, float3 p) {
    let q = p / o.size;
    var c = float4(0.);
    if (o.share.x > 0.) { c += picture(CRAG, float2(q.z, -q.y), float2(o.gx.z, -o.gx.y), float2(o.gy.z, -o.gy.y)) * o.share.x; }
    if (o.share.y > 0.) { c += picture(CRAG, q.xz, o.gx.xz, o.gy.xz) * o.share.y; }
    if (o.share.z > 0.) { c += picture(CRAG, float2(q.x, -q.y) + .37, float2(o.gx.x, -o.gx.y), float2(o.gy.x, -o.gy.y)) * o.share.z; }
    return c;
}
float3 cragged(Facing o, float3 p, float3 n, float h, float f, float deep) {
    let t = normalize(cross(n, float3(.31, .17, .93)));
    let b = cross(n, t);
    let e = max(f, .012);
    let g = float2(crag(o, p + t * e).a, crag(o, p + b * e).a) - h;
    return normalize(n - (t * g.x + b * g.y) / e * deep * smoothstep(.16, .04, f));
}

void road(inout Matter m, inout float3 n, float3 p, float4 c, float2 foot) {
    let s = c.x;
    let d = c.y;
    let f = max(foot.x, foot.y);
    // Dark old concrete in four-metre slabs, patched, polished by runners.
    let slab = floor(s / 4.);
    let patchy = fbm(float2(s * .23, d * .5));
    let grit = noise(p.xz * 46.) * keep(.02, f);
    let gravel = noise(p.xz * 17.) * keep(.06, f);
    var paint = float3(.066, .064, .066) * (.72 + .5 * hash1(slab * 3.7 + step(0., d))) * (.75 + .5 * patchy);
    paint *= .78 + .30 * grit + .28 * gravel;
    let worn = exp(-pow((abs(d) - .95) * 1.9, 2.));
    paint *= lerp(1., .80, worn);
    // Streaks along the way of travel survive the blur that eats the grit.
    let streak = noise(float2(d * 13., s * .16)) * keep(.08, foot.y) + .5 * noise(float2(d * 37., s * .45)) * keep(.03, foot.y);
    paint *= .84 + .27 * streak;
    // Joints, with pale broken lips, and a seam along the crown.
    let joint = line(s, 4., .045, foot.x);
    let lip = line(s, 4., .19, foot.x) * (.4 + .6 * noise(float2(d * 5., slab)));
    paint = lerp(paint, paint * 1.75, lip * .6);
    paint = lerp(paint, float3(.012), max(joint, line(d, 100., .035, foot.y)) * .9);

    // Two rows of pale setts along each edge. They tick past at speed.
    let edge = smoothstep(2.50, 2.53, abs(d));
    if (edge > 0.) {
        let row = floor((abs(d) - 2.52) / .24);
        let cell = float2(floor(s / .34 + row * .5), row);
        let q = abs(frac(float2(s / .34 + row * .5, (abs(d) - 2.52) / .24)) - .5);
        let gap = smoothstep(.5, .5 - .07 - foot.x * 2., q.x) * smoothstep(.5, .43, q.y);
        let shown = keep(.34, foot.x);
        // Every third is whitewashed, for riding after dark.
        let white = step(.5, frac(floor(s / 2.04) * .5)) * step(row, .5);
        let sett = lerp(float3(.20, .185, .165) * (.6 + .8 * hash2(cell)), float3(.62, .59, .52) * (.8 + .3 * hash2(cell)), white);
        let mean = lerp(float3(.19, .175, .155), float3(.58, .55, .49), white);
        let setts = lerp(mean * .85, sett * lerp(.18, 1., gap), shown);
        paint = lerp(paint, setts, edge * (1. - smoothstep(3.02, 3.12, abs(d))));
        n = bump(n, p, gap * shown * edge, .012);
    }
    let verge = smoothstep(3.05, 3.45, abs(d) + .25 * (noise(p.xz * 2.2) - .5));
    paint = lerp(paint, float3(.115, .080, .050) * (.6 + .8 * noise(p.xz * 9.)), verge * (1. - c.z));

    // Brass studs on the crown throw the lantern back.
    let stud = float2(abs(frac(s / 4. + .5 + .5) - .5) * 4., d);
    let brass = 1. - smoothstep(.034, .034 + max(f, .01), length(stud * float2(.8, 1.)));

    // Rain an hour ago. Water stands in the worn tracks and along the edges.
    let pool = fbm(float2(s * .16 + 3., d * .62)) + .10 * worn + .10 * smoothstep(1.7, 2.6, abs(d));
    let water = smoothstep(.55, .66, pool) * (1. - verge) * (1. - .92 * c.w);
    let damp = smoothstep(.30, .62, pool) * (1. - .8 * c.w);
    paint *= lerp(1., .50, damp);
    m.rough = lerp(lerp(.72, .36, damp), .075, water);
    m.f0 = float3(lerp(.035, .028, water));
    n = bump(n, p, (grit * .004 + gravel * .007 + streak * .004) * (1. - water), 1.);
    // Fallen needles gather where wheels don't go.
    let drifts = smoothstep(.50, .70, fbm(p.xz * .55 + 11.) + .16 * smoothstep(1., 2.9, abs(d)) - .10 * worn) * (1. - c.w) * (1. - c.z * .7);
    let litter = drifts * smoothstep(.42, .60, noise(p.xz * float2(23., 31.)) * keep(.05, f) + .5 * (1. - keep(.05, f)));
    paint = lerp(paint, lerp(float3(.44, .22, .045), float3(.26, .105, .03), noise(p.xz * 7.)), litter * .85);
    m.rough = lerp(m.rough, .8, litter);
    m.paint = lerp(paint, float3(.75, .48, .18), brass);
    m.f0 = lerp(m.f0, float3(.9, .62, .28), brass);
    m.rough = lerp(m.rough, .25, brass);
    m.mirror = 1.;
    // Contact: the sled and boots close to the paving.
    m.shade *= lerp(.30, 1., past_body(p, float3(0., 1., 0.), .5, .28));
}

// Height of the ground's own relief, differenced explicitly. Screen-space
// derivatives of it would come out in blocks of two pixels.
float2 relief(float3 p, float rock, float f) {
    let bed = p.y * 2.3 + dot(p.xz, float2(.55, .32)) + 1.6 * noise(p.xz * .5);
    let strata = noise(float2(bed * 2.2, dot(p.xz, float2(.3, -.6)))) * keep(.4, f) + .5 * (1. - keep(.4, f));
    let tuft = noise(p.xz * 3.1) * keep(.3, f) + .5 * (1. - keep(.3, f));
    return float2(lerp(tuft * .11, strata * .13 + tuft * .09, rock), lerp(tuft, strata, rock));
}
void earth(inout Matter m, inout float3 n, float3 p, float f) {
    let steep = 1. - n.y;
    let broad = fbm(p.xz * .045);
    let coarse = noise(p.xz * 1.4);
    let rock = smoothstep(.24, .40, steep + .16 * (coarse - .5));
    let h = relief(p, rock, f);
    let gx = ddx(p.xz);
    let gy = ddy(p.xz);
    var paint = float3(0.);
    if (rock < 1.) {
        // Two sizes at odd angles, so the tile never lines up with itself.
        let turned = float2(p.x * .8 - p.z * .6, p.x * .6 + p.z * .8);
        let tx = float2(gx.x * .8 - gx.y * .6, gx.x * .6 + gx.y * .8);
        let ty = float2(gy.x * .8 - gy.y * .6, gy.x * .6 + gy.y * .8);
        let near = picture(TURF, p.xz / 2.3, gx / 2.3, gy / 2.3);
        let wide = picture(TURF, turned / 9.1, tx / 9.1, ty / 9.1);
        let turf = near.rgb * (.35 + wide.rgb * 6.);
        let grass = lerp(float3(1.35, 1.2, 1.0), float3(.95, 1.05, .9), broad);
        var tint = lerp(grass, float3(1.12, .74, .60), smoothstep(.45, .62, fbm(p.xz * .13 + 4.)));
        tint = lerp(tint, float3(.72, .58, 1.0), smoothstep(.52, .66, fbm(p.xz * .09 + 31.)) * .8);
        paint = turf * tint * (.62 + .7 * h.y);
    }
    var bare = float4(0.);
    let side = facing(n, p, 4.2);
    if (rock > 0.) {
        // Slate shows through where it is steep, tilted in beds.
        bare = crag(side, p);
        paint = lerp(paint, bare.rgb * float3(1.12, 1.02, .98) * (.55 + .5 * h.y) * (.7 + .6 * coarse), rock);
    }
    m.paint = paint;
    m.rough = lerp(.92, .55, rock);
    m.mirror = rock * .5;
    if (f < .3) {
        let t = normalize(cross(n, float3(.31, .17, .93)));
        let b = cross(n, t);
        let e = max(f, .02);
        let dt = relief(p + t * e, rock, f).x - h.x;
        let db = relief(p + b * e, rock, f).x - h.x;
        n = normalize(n - (t * dt + b * db) / e * smoothstep(.3, .1, f));
        if (rock > .2 && f < .16) { n = cragged(side, p, n, bare.a, f, .16 * rock); }
    }
    m.thin = .18 * (1. - rock);
}

// Moss where it stays wet.
void weathered(inout Matter m, float3 n, float3 p, float3 paint) {
    m.paint = lerp(paint, float3(.075, .085, .025), smoothstep(.55, .75, fbm(p.xz * .8 + p.y)) * smoothstep(.1, .8, n.y) * .8);
    m.rough = .68;
    m.mirror = .5;
}
// Dressed stone in courses. The builder says where on its wall a point is, so
// that courses follow the wall and stones turn its corners.
void masonry(inout Matter m, inout float3 n, float3 p, float2 q, float4 tint, float f) {
    let row = floor(q.y / .24);
    let u = q.x / .52 + .5 * row + .3 * hash1(row);
    let e = abs(frac(float2(u, q.y / .24)) - .5);
    let joint = max(smoothstep(.465, .5, e.x), smoothstep(.43, .5, e.y)) * keep(.24, f);
    var paint = tint.rgb * tint.w * (.62 + .75 * fbm(q * 1.7));
    paint *= lerp(1., .72 + .56 * hash2(float2(floor(u), row)), keep(.5, f));
    paint = lerp(paint, paint * .35, joint);
    n = bump(n, p, -joint * .03 + noise(q * 11.) * .012 * keep(.09, f), 1.);
    weathered(m, n, p, paint);
}
void stone(inout Matter m, inout float3 n, float3 p, float3 tint, float wild, float f) {
    let a = abs(n);
    let q = a.y > .6 ? p.xz : (a.x > a.z ? p.zy : p.xy);
    var paint = tint * (.62 + .75 * fbm(q * 1.7));
    if (wild > 1.5) {
        // Limewash, stained under the eaves and at the foot.
        paint = tint * (.75 + .4 * fbm(q * .9)) * (.9 + .2 * noise(q * 14.) * keep(.07, f));
    } else {
        let side = facing(n, p, 2.1);
        let bare = crag(side, p);
        paint = bare.rgb * tint * 7.5 * (.7 + .5 * fbm(q * 1.7));
        n = cragged(side, p, n, bare.a, f, .09);
    }
    weathered(m, n, p, paint);
}

[shader("fragment")]
float4 shade(Point o, bool front:SV_IsFrontFace):SV_Target {
    let p = o.world;
    let v = normalize(frame.eye.xyz - p);
    var n = normalize(o.normal.xyz);
    let kind = int(o.what.x + .5);
    let person = o.what.y > .5;
    let f = length(fwidth(p));
    let foot = fwidth(o.colour.xy);
    var m = Matter(o.colour.rgb, .8, float3(.04), 0., 1., 0.);
    var glow = float3(0.);
    var roof = 0.;
    if (kind == ROAD) {
        roof = o.colour.w;
        road(m, n, p, o.colour, foot);
    } else if (kind == EARTH) {
        earth(m, n, p, f);
        roof = o.colour.w;
    } else if (kind == STONE) {
        stone(m, n, p, o.colour.rgb, o.colour.w, f);
    } else if (kind == MASONRY) {
        masonry(m, n, p, o.uv, o.colour, f);
    } else if (kind == IRON) {
        m.rough = .42; m.f0 = float3(.20); m.mirror = .8;
    } else if (kind == BRASS) {
        m.f0 = o.colour.rgb; m.paint *= .12; m.rough = .27; m.mirror = 1.;
    } else if (kind == WOOD) {
        let grain = noise(float2(dot(p, float3(7., 90., 9.)), dot(p, float3(60., 5., 40.)))) * keep(.02, f);
        m.paint *= .8 + .4 * grain; m.rough = .5; m.mirror = .45;
    } else if (kind == CLOTH) {
        // Waxed cloth and leather shine, wool lets light through.
        let waxed = o.colour.w;
        let weave = noise(p.xy * 210. + p.z * 170.) * keep(.006, f);
        m.paint *= .85 + .3 * weave;
        m.rough = lerp(.95, .60, waxed);
        m.mirror = waxed * .35;
        m.thin = .30 * (1. - waxed);
        if (dot(n, v) < 0.) { n = -n; }
        // Creases, as if the body under it moved.
        let q = p - scene.rider.xyz;
        n = bump(n, p, waxed * .010 * noise(float2(q.y * 13. + 2. * noise(q.xz * 9.), q.x * 5.)), 1.);
    } else if (kind == SKIN) {
        m.rough = .5; m.mirror = .3; m.thin = .1;
    } else if (kind == WATER) {
        let t = scene.sky.z;
        let w = noise(p.xz * .5 + t * .4) + .5 * noise(p.xz * 1.7 - t * .7);
        n = normalize(float3(0., 1., 0.) + float3(ddx(w), 0., ddy(w)) * 0. + float3(noise(p.xz * .7 + t * .5) - .5, 0., noise(p.zx * .8 - t * .4) - .5) * .10 * keep(6., f));
        m = Matter(float3(.010, .018, .024), .10, float3(.03), 0., 1., 1.);
    } else if (kind == GLASS) {
        let i = int(o.colour.w + (o.colour.w < 0. ? -.5 : .5));
        var on = 1.;
        if (i >= 0) { on = scene.lit[i / 4][i % 4]; }
        if (i == -2) { on = .9; }
        if (i == -3) { on = 2.; }
        let core = pow(abs(dot(n, v)), .7);
        glow = float3(1., .50, .165) * on * 13. * core;
        m.paint = float3(.05); m.rough = .12; m.mirror = 1.;
    } else if (kind == FACADE) {
        let own = floor(o.colour.w + .5);
        var uv = o.colour.xy;
        let flip = frac(own * .5) > .25 ? -1. : 1.;
        uv.x = .5 + (uv.x - .5) * flip;
        let front_ = picture(HOUSE, uv, ddx(o.colour.xy) * float2(flip, 1.), ddy(o.colour.xy) * float2(flip, 1.));
        // The first floor starts at 0.57 of the picture. Some people are out.
        let room = floor(uv.x * 3.) + 3. * step(.57, uv.y);
        let home = step(.34, hash2(float2(room, own)));
        let wash = lerp(float3(1.05, .92, .74), float3(.82, .90, .98), hash1(own + 3.));
        m.paint = front_.rgb * wash * o.colour.z * lerp(1., .25, front_.a);
        glow = (float3(1., .50, .16) * .6 + front_.rgb * float3(1., .7, .3)) * front_.a * home * 1.9;
        m.rough = lerp(.85, .15, front_.a); m.mirror = lerp(.2, 1., front_.a);
    } else if (kind == WINDOW) {
        glow = o.colour.rgb * (.7 + 1.6 * o.colour.w);
        m.paint = float3(.02);
    }
    if (kind == ROAD || kind == EARTH) { m.shade *= .55 + .45 * smoothstep(.3, 1., n.y); }
    if (person) {
        // The body shades itself from below.
        let low = saturate((p.y - scene.rider.y) * 1.3);
        m.shade *= .45 + .55 * low;
        roof = 0.;
    }
    var c = lit_by_all(m, p, n, v, o.normal.w, roof, person) + glow;
    c = through_air(c, p);
    return float4(c, person ? 1. : 0.);
}

// ---- larches ----

struct Needle {
    float4 clip:SV_Position;
    float3 world:TEXCOORD0;
    float4 normal:TEXCOORD1;
    float4 colour:TEXCOORD2;
    nointerpolation float2 what:TEXCOORD3;
}
float3 planted(float3 q, Plant t) {
    let sn = sin(t.look.x);
    let cs = cos(t.look.x);
    var r = float3(q.x * cs - q.z * sn, q.y, q.x * sn + q.z * cs) * t.at.w;
    // The tips move most.
    let sway = sin(scene.sky.z * 1.3 + t.look.z * 40. + t.at.x) * .010 * r.y * r.y * .12;
    r.x += sway;
    return t.at.xyz + r;
}
[shader("vertex")]
Needle tree(Corner v, uint id:SV_InstanceID) {
    let t = plants[id];
    Needle o;
    o.world = planted(v.position.xyz, t);
    let sn = sin(t.look.x);
    let cs = cos(t.look.x);
    let n = v.normal.xyz;
    o.normal = float4(n.x * cs - n.z * sn, n.y, n.x * sn + n.z * cs, t.look.y);
    o.colour = v.colour;
    o.what = float2(v.position.w, t.look.z);
    o.clip = frame.camera.apply(float4(o.world, 1.));
    return o;
}
[shader("vertex")]
float4 tree_cast(Corner v, uint id:SV_InstanceID):SV_Position {
    var q = v.position.xyz;
    return frame.light.apply(float4(planted(q, plants[id]), 1.));
}
struct Branch {
    float4 clip:SV_Position;
    float2 uv:TEXCOORD0;
    nointerpolation float kind:TEXCOORD1;
}
[shader("vertex")]
Branch branch_cast(Corner v, uint id:SV_InstanceID) {
    Branch o;
    o.clip = frame.light.apply(float4(planted(v.position.xyz, plants[id]), 1.));
    o.uv = v.colour.xy;
    o.kind = v.position.w;
    return o;
}

float4 coveredTwig(float2 uv) {
    let twig = picture(LARCH, uv, ddx(uv), ddy(uv));
    if (twig.a < .5) { discard; }
    return twig;
}
[shader("fragment")]
void branch_cover(Branch o) {
    if (int(o.kind + .5) == LEAF) { coveredTwig(o.uv); }
}
[shader("fragment")]
float4 needles(Needle o):SV_Target {
    let p = o.world;
    let v = normalize(frame.eye.xyz - p);
    var n = normalize(o.normal.xyz);
    var m = Matter(o.colour.rgb, .9, float3(.03), 0., 1., 0.);
    if (int(o.what.x + .5) == LEAF) {
        let uv = o.colour.xy;
        let twig = coveredTwig(uv);
        // Pull the picture's yellow to this tree's own gold, rust or late green.
        let gold = lerp(float3(1.05, .80, .75), float3(.74, .42, .60), o.what.y);
        let green = float3(.42, .62, .70);
        m.paint = twig.rgb * lerp(gold, green, step(.80, o.what.y) * .75) * (.75 + .5 * o.colour.z) * (.6 + .5 * o.colour.w);
        m.thin = .95;
        m.shade = .35 + .65 * uv.x;
        if (dot(n, v) < 0.) { n = normalize(n - 2. * dot(n, v) * v * .8); }
    }
    let c = lit_by_all(m, p, n, v, o.normal.w, 0., false);
    return float4(through_air(c, p), 0.);
}

// ---- verge ----

struct Blade {
    float4 clip:SV_Position;
    float3 world:TEXCOORD0;
    float4 normal:TEXCOORD1;
    float4 colour:TEXCOORD2;
}
static const uint BLADES = 7u;
[shader("vertex")]
Blade tuft(uint v:SV_VertexID, uint id:SV_InstanceID) {
    let t = plants[id];
    let b = v / 9u;
    static const int2 AT[9] = { int2(0,0), int2(1,0), int2(0,1), int2(1,0), int2(1,1), int2(0,1), int2(0,1), int2(1,1), int2(0,2) };
    let k = AT[v % 9u];
    let r = hash3(float(id) * 7.13 + float(b) * 1.71);
    let a = t.look.x + float(b) * 2.4 + r.x;
    let away = float3(cos(a), 0., sin(a));
    let tall = (.20 + .26 * r.y) * t.at.w;
    let u = float(k.y) * .5;
    // Wind, and the rush as the sled goes by.
    let from = t.at.xyz - scene.rider.xyz;
    let near = exp(-dot(from, from) * .10) * min(length(scene.travel.xyz) * .05, 1.2);
    let wind = float3(.10, 0., .06) * sin(scene.sky.z * 2.3 + t.at.x * .8 + t.at.z * .6)
             + normalize(scene.travel.xyz + 1e-4) * near * (.7 + .5 * sin(scene.sky.z * 31. + r.z * 9.));
    var p = t.at.xyz + away * (.05 + .22 * r.z * t.at.w * u + .20 * u * u * tall)
          + float3(0., tall * u * (1.25 - .25 * u), 0.) + wind * u * u * tall * 1.5;
    let side = float3(-away.z, 0., away.x);
    p += side * (float(k.x) - .5) * .026 * (1. - .75 * u) * t.at.w * (k.y == 2 ? 0. : 1.) * 1.5;
    Blade o;
    o.world = p;
    o.normal = float4(normalize(away * .5 + float3(0., .9, 0.)), t.look.y);
    let rust = step(.52, t.look.z);
    o.colour = float4(lerp(float3(.40, .27, .085), float3(.38, .125, .032), rust) * (.6 + .6 * r.x), u);
    o.clip = frame.camera.apply(float4(p, 1.));
    return o;
}
[shader("fragment")]
float4 blade(Blade o):SV_Target {
    let v = normalize(frame.eye.xyz - o.world);
    let m = Matter(o.colour.rgb * (.35 + .75 * o.colour.a), .75, float3(.03), .85, .35 + .65 * o.colour.a, 0.);
    let c = lit_by_all(m, o.world, normalize(o.normal.xyz), v, o.normal.w, 0., false);
    return float4(through_air(c, o.world), 0.);
}

// Bracken and tall grass: two crossed cards with one picture each.
struct Frond {
    float4 clip:SV_Position;
    float3 world:TEXCOORD0;
    float4 normal:TEXCOORD1;
    float4 uv:TEXCOORD2; // place, layer, shade of its own
}
[shader("vertex")]
Frond frond(uint v:SV_VertexID, uint id:SV_InstanceID) {
    static const float2 AT[6] = { float2(0,0), float2(1,0), float2(1,1), float2(0,0), float2(1,1), float2(0,1) };
    let t = plants[id];
    let k = AT[v % 6u];
    let a = t.look.x + float(v / 6u) * 1.5708;
    let along = float3(cos(a), 0., sin(a));
    let fern = t.look.z < .5;
    let size = (fern ? float2(1.35, .80) : float2(1.0, .95)) * t.at.w;
    let from = t.at.xyz - scene.rider.xyz;
    let near = exp(-dot(from, from) * .10) * min(length(scene.travel.xyz) * .05, 1.2);
    let wind = float3(.09, 0., .05) * sin(scene.sky.z * 1.9 + t.at.x * .8 + t.at.z * .6)
             + normalize(scene.travel.xyz + 1e-4) * near * (.45 + .3 * sin(scene.sky.z * 27. + t.at.x * 9.));
    Frond o;
    o.world = t.at.xyz + along * (k.x - .5) * size.x + float3(0., k.y * size.y, 0.) + wind * k.y * k.y * size.y;
    o.normal = float4(normalize(float3(-along.z, 0., along.x) * .35 + float3(0., 1., 0.)), t.look.y);
    o.uv = float4(k.x, 1. - k.y, fern ? FERN : CLUMP, frac(t.look.x * 7.3));
    o.clip = frame.camera.apply(float4(o.world, 1.));
    return o;
}
[shader("fragment")]
float4 frond_shade(Frond o):SV_Target {
    let c = picture(floor(o.uv.z + .5), o.uv.xy, ddx(o.uv.xy), ddy(o.uv.xy));
    if (c.a < .5) { discard; }
    let v = normalize(frame.eye.xyz - o.world);
    let up = 1. - o.uv.y;
    let m = Matter(c.rgb * (.55 + .45 * o.uv.w) * (.45 + .6 * up), .8, float3(.03), .85, .30 + .70 * up, 0.);
    return float4(through_air(lit_by_all(m, o.world, normalize(o.normal.xyz), v, o.normal.w, 0., false), o.world), 0.);
}

// ---- sky ----

struct Screen {
    float4 clip:SV_Position;
    float2 ndc:TEXCOORD0;
}
[shader("vertex")]
Screen cover(uint v:SV_VertexID) {
    let p = float2(float((v << 1u) & 2u), float(v & 2u)) * 2. - 1.;
    return Screen(float4(p, scene.depth.x, 1.), p);
}
[shader("fragment")]
float4 heavens(Screen o):SV_Target {
    let q = frame.inverseCamera.apply(float4(o.ndc, .5, 1.));
    let ray = normalize(q.xyz / q.w - frame.eye.xyz);
    let dusk = scene.sky.y;
    let level = normalize(float3(ray.x, max(ray.y, 0.), ray.z));
    var c = air_colour(level, 0.);
    let sun = sun_ray();
    let s = dot(ray, sun);
    let warm = pow(.5 + .5 * dot(normalize(ray.xz + 1e-5), sunset()), 4.);
    // High thin cloud, lit from underneath once the sun is low.
    if (ray.y > .004) {
        let at = ray.xz / (ray.y + .09);
        let along = float2(at.x * .8 + at.y * .25, at.y * .33 - at.x * .1) + scene.sky.z * .002;
        let sheet = fbm(along * 1.15 + 3.) * .75 + fbm(along * float2(3.4, 5.2)) * .35;
        let cloud = smoothstep(.46, .82, sheet) * smoothstep(.0, .10, ray.y);
        let shine = lerp(float3(.21, .20, .30), float3(2.0, .80, .33), warm) * lerp(1., .42, dusk);
        c = lerp(c, shine * (.55 + .8 * sheet), cloud * .78);
    }
    // The sun itself, a little larger than life.
    let disc = smoothstep(cos(.0195), cos(.0165), s) * scene.sunlight.w;
    c += float3(120., 58., 18.) * disc * smoothstep(-.004, .010, ray.y);
    // Ranges beyond the valley, each paler than the one in front.
    let a = atan2(ray.x, ray.z);
    let rise = ray.y / max(length(ray.xz), .001);
    for (var i = 0; i < 4; i++) {
        let k = float(i);
        let x = a * (5.2 + 2.6 * k) + 17.3 * k;
        let peak = abs(noise(float2(x, k)) - .5) * -1.1 + .55;
        let height = (.060 - .013 * k) * (.35 + 1.1 * peak + .30 * noise(float2(x * 4.1, k + 9.)) + .10 * noise(float2(x * 17., k)))
            * (1. - .55 * exp(-pow((a - scene.place.z) * 3.2, 2.)));
        let near = smoothstep(height + max(fwidth(rise), .0004), height - .0004, rise);
        let tone = lerp(air_colour(normalize(float3(ray.x, .015, ray.z)), .7), float3(.030, .045, .095) * lerp(1.7, .6, dusk), .30 + .17 * k);
        let lift = exp(-max(rise, 0.) * 32.);
        c = lerp(c, lerp(tone, air_colour(normalize(float3(ray.x, .01, ray.z)), .8) * .8, lift * .42), near);
    }
    // The sea of fog, as far as it goes.
    let above = frame.eye.y - scene.sky.w;
    if (ray.y < 0. && above > 0.) {
        let t = above / -ray.y;
        let p = frame.eye.xz + ray.xz * t;
        let fp = t * t / max(above, 1.) * .0015;
        let drift = scene.sky.z * .25;
        let hill = fbm(p * .011 + drift * .01) * keep(90., fp) + .45 * fbm(p * .037 - drift * .02) * keep(25., fp);
        let lee = fbm((p + sunset() * 9.) * .011 + drift * .01) * keep(90., fp) + .45 * fbm((p + sunset() * 5.) * .037 - drift * .02) * keep(25., fp);
        var sea = fog_colour(ray, scene.sky.w) * (.72 + .55 * hill);
        sea += float3(1.5, .68, .28) * scene.sunlight.w * saturate((hill - lee) * 2.6 + .10) * (.35 + warm);
        let away = 1. - exp(-t * .00042);
        c = lerp(sea, air_colour(normalize(float3(ray.x, .008, ray.z)), .6) * .92, away);
    }
    let dist = 4000.;
    let fog = above > 0. ? 0. : 1. - exp(-fog_depth(frame.eye.y, frame.eye.y + ray.y * dist, dist));
    c = lerp(c, fog_colour(ray, frame.eye.y), fog);
    return float4(c + lamp_air(ray, min(dist, 400.)), 0.);
}

// ---- things in the air ----

// These carry their own movement, so they go over the blurred image. Depth
// comes from the scene's single-sample copy: reciprocal distance.
[[vk::binding(0,2)]] Texture2D<float4> depths;
float hidden(float4 at, float soft) {
    let near = depths.Load(int3(int2(at.xy), 0)).r;
    return saturate(1. + (at.w - near) / max(near * soft, 1e-5));
}
struct Glint {
    float4 clip:SV_Position;
    float2 at:TEXCOORD0;
    float4 colour:TEXCOORD1;
}
// A quad between where a point was when the shutter opened and is now.
Glint smear(float3 now, float3 then, float size, float4 colour, uint v) {
    static const float2 Q[6] = { float2(-1,-1), float2(1,-1), float2(1,1), float2(-1,-1), float2(1,1), float2(-1,1) };
    let q = Q[v];
    let a = frame.camera.apply(float4(now, 1.));
    let b = scene.before.apply(float4(then, 1.));
    Glint o;
    o.at = q;
    o.colour = colour;
    if (a.w < .12 || b.w < .12) { o.clip = float4(0., 0., 2., 1.); return o; }
    let aspect = frame.motion.w / frame.motion.z;
    let pa = a.xy / a.w * float2(aspect, 1.);
    let pb = b.xy / b.w * float2(aspect, 1.);
    var along = pa - pb;
    let long = length(along);
    along = long > 1e-5 ? along / long : float2(1., 0.);
    // Never thinner than about a pixel. Thin ones fade instead.
    var wide = size / a.w * 1.35;
    // A spark that passes the lens stays a spark, not a glowing brick.
    if (o.colour.a == 0.) { wide = min(wide, .006); }
    let least = frame.motion.w * 1.1;
    let r = max(wide, least);
    o.colour *= (wide * wide) / (r * (r + long * .5));
    let p = (q.y > 0. ? pa : pb) + along * q.y * r + float2(-along.y, along.x) * q.x * r;
    o.clip = float4(p / float2(aspect, 1.) * a.w, a.z, a.w);
    return o;
}
[shader("vertex")]
Glint streak(uint v:SV_VertexID, uint id:SV_InstanceID) {
    let s = streaks[id];
    return smear(s.at.xyz, s.at.xyz - s.velocity.xyz * scene.travel.w, s.at.w, s.colour, v);
}
[shader("fragment")]
float4 streak_shade(Glint o):SV_Target {
    let r = dot(o.at, o.at);
    let x = saturate(1. - o.at.x * o.at.x) * saturate(1.15 - o.at.y * o.at.y);
    return o.colour * x * x * hidden(o.clip, o.colour.a > 0. ? .12 : .01);
}
// Needles still falling. They live in a box that travels with the lens.
[shader("vertex")]
Glint mote(uint v:SV_VertexID, uint id:SV_InstanceID) {
    let h = hash3(float(id) + 3.);
    let g = hash3(float(id) * 1.7 + 91.);
    static const float3 BOX = float3(19., 9., 24.);
    let t = scene.sky.z;
    let fall = float3(.5 * sin(t * 1.1 + h.x * 40.), -.75 - .5 * h.y, .5 * cos(t * .9 + h.z * 40.));
    let home = h * BOX + float3(0., -.9 * t * (.6 + h.y), 0.) + float3(sin(t * 1.1 + h.x * 40.), 0., sin(t * .9 + h.z * 40.)) * .45;
    let ahead = normalize(scene.travel.xyz + float3(0., 0., 1e-3));
    let middle = frame.eye.xyz + ahead * 9.;
    let p = middle + (frac((home - middle) / BOX) - .5) * BOX;
    let edge = min(min(1. - abs(p.x - middle.x) / BOX.x * 2., 1. - abs(p.y - middle.y) / BOX.y * 2.), 1. - abs(p.z - middle.z) / BOX.z * 2.);
    let s = max(dot(normalize(p - frame.eye.xyz), sun_ray()), 0.);
    let sun = scene.sunlight.w * visibility(p, float3(0., 1., 0.));
    var c = float3(.62, .33, .06) * (float3(.30, .34, .46) * lerp(1., .4, scene.sky.y) + scene.sunlight.rgb * sun * (.10 + .75 * pow(s, 6.)));
    for (var i = 0; i < LAMPS; i++) {
        let to = scene.lamps[i].at.xyz - p;
        if (scene.lamps[i].glow.w > 0.) { c += float3(.6, .4, .2) * scene.lamps[i].glow.rgb / (dot(to, to) + .3) * .12; }
    }
    let a = saturate(edge * 6.);
    let flutter = .5 + .5 * abs(sin(t * (5. + 6. * g.x) + g.y * 30.));
    return smear(p, p - fall * scene.travel.w, .0035 + .0055 * g.z * flutter, float4(c, .85) * a * .9, v);
}
[shader("fragment")]
float4 mote_shade(Glint o):SV_Target {
    let x = 1. - o.at.x * o.at.x;
    return o.colour * x * smoothstep(1., .3, abs(o.at.y)) * hidden(o.clip, .02);
}

// ---- marks the runners leave ----

[shader("vertex")]
Point track(Corner v) {
    Point o;
    o.world = v.position.xyz;
    o.clip = frame.camera.apply(float4(v.position.xyz, 1.));
    o.clip.z += scene.depth.y * o.clip.w;
    o.normal = v.normal;
    o.colour = v.colour;
    o.uv = float2(0.);
    o.what = float2(0.);
    return o;
}
[shader("fragment")]
float4 track_shade(Point o):SV_Target {
    // Across, slip, age in seconds, contact.
    let x = o.colour.x;
    let slip = o.colour.y;
    let age = o.colour.z;
    let fade = saturate(1.6 - age * .55) * o.colour.w;
    let grain = noise(float2(x * 9., dot(o.world.xz, float2(.9, 1.3)) * 3.));
    let body = smoothstep(1., .55, abs(x));
    // Rolling presses the water aside. Sliding scores the concrete.
    let score = saturate(slip * 1.5 - .25) * smoothstep(.25, .7, grain + .25 * slip);
    let press = body * .30 * (1. - score);
    var c = float3(.34, .33, .33) * score * body * (.12 + .5 * scene.sunlight.w + .25 * (1. - scene.sky.y));
    c += float3(7., 1.9, .28) * score * body * exp(-age * 9.);
    let a = saturate(press + score * body * .55) * fade;
    return float4(c * fade, a);
}
