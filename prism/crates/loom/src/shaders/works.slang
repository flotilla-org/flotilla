#include "common.slang"

struct Strand {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    float3 side:TEXCOORD1;
    float3 along:TEXCOORD2;
    float3 st:TEXCOORD3;
    nointerpolation float4 look:TEXCOORD4;
}
static const float SILK = 0.;
static const float STEEL = 1.;

struct Knot {
    float3 p;
    float3 t;
    float r;
    float s;
}

// A ribbon turned towards the viewer, shaded as a round thread. Never
// thinner than a pixel, so distant ends merge into a sheet without sparkle.
Strand ribbon(Knot k, float2 corner, float4 look, bool cast) {
    var o: Strand;
    let to_eye = ((cast) ? frame.sun.xyz : normalize(frame.eye.xyz - k.p));
    let side = normalize(cross(k.t, to_eye) + float3(1e-6, 0., 0.));
    var r = k.r;
    var cover = 1.;
    if (!cast) {
        let w = max(frame.camera.apply(float4(k.p, 1.)).w, .05);
        let zoom = length(float3(frame.camera.x.y, frame.camera.y.y, frame.camera.z.y));
        let least = 1.1 * w * frame.motion.w / zoom;
        r = max(r, least);
        cover = k.r / r;
    }
    let p = k.p + side * corner.x * r;
    if (cast) { o.clip = frame.light.apply(float4(p, 1.)); }
    else { o.clip = frame.camera.apply(float4(p, 1.)); }
    o.p = p;
    o.side = side;
    o.along = k.t;
    o.st = float3(corner.x, k.s, cover);
    o.look = look;
    return o;
}
float2 corner(uint v) {
    static const float2 c[] = {float2(-1., 0.), float2(1., 0.), float2(-1., 1.), float2(-1., 1.), float2(1., 0.), float2(1., 1.)};
    return c[v % 6u];
}

// ---- warp
static const float WARP_SHED = 20.;
float heddle_z(float end) { return HEDDLE + .42 * float(int(end) % 8); }
float3 warp_at(float end, float h, float step) {
    let rnd = hash3(end + 7.);
    let hz = heddle_z(end);
    var x = (end + .5) * PITCH - HALF;
    let top = h * LIFT * hz / HEDDLE;
    if (step > WARP_SHED) {
        let t = (step - WARP_SHED) / 6.;
        return float3(x, lerp(top, 0., t), lerp(hz, 95., t));
    }
    let t = step / WARP_SHED;
    let z = hz * t;
    // Two ends share each gap in the reed.
    let near_reed = exp(-pow((z - loom.reed) * .55, 2.));
    x += (rnd.x - .5) * .034 * sin(PI * t);
    x += ((int(end) % 2 == 0) ? .016 : -.016) * near_reed;
    // The lift leaves each end ringing for a moment.
    let ring = .16 * exp(-loom.phase * 9.) * sin(loom.phase * (190. + 60. * rnd.y) + rnd.z * 6.3) * sin(PI * t);
    return float3(x + ring * .3, top * t + ring - .05 * rnd.z * sin(PI * t), z);
}
Strand warp_vertex(uint v, uint i, bool cast) {
    let c = corner(v);
    let end = float(i);
    let step = float(v / 6u) + c.y;
    let h = height(end);
    let p = warp_at(end, h, step);
    let q = warp_at(end, h, step + .01);
    let rnd = hash3(end * 1.7 + 3.);
    var tone = lerp(float3(.80, .67, .47), float3(.90, .80, .63), rnd.x) * (.86 + .2 * rnd.y);
    if (i % 200u > 194u) { tone = float3(.035, .07, .17); }
    var k: Knot;
    k.p = p;
    k.t = normalize(q - p);
    k.r = THREAD * (.88 + .26 * rnd.z);
    k.s = p.z + rnd.x * 9.;
    return ribbon(k, c, float4(tone, SILK), cast);
}
[shader("vertex")]
Strand warp(uint v:SV_VertexID, uint i:SV_InstanceID) { return warp_vertex(v, i, false); }
[shader("vertex")]
Strand warp_cast(uint v:SV_VertexID, uint i:SV_InstanceID) { return warp_vertex(v, i, true); }

// ---- weft, paid out from the shuttle back to the selvedge
float3 weft_at(float s) {
    let start = -loom.heading * HALF;
    let stop = loom.shuttle - loom.heading * 5.6;
    let x = lerp(start, stop, s);
    let z = 10.2 * pow(s, 1.35) + .22 * sin(s * 17.) * s * (1. - s);
    let rise = 1.24 * smoothstep(.90, 1., s) + .09;
    return float3(x, -SLOPE * z + rise, z);
}
Strand weft_vertex(uint v, bool cast) {
    let c = corner(v);
    let s = (float(v / 6u) + c.y) / 240.;
    var k: Knot;
    k.p = weft_at(s);
    k.t = normalize(weft_at(s + .001) - k.p);
    k.r = .062;
    k.s = k.p.x;
    var o = ribbon(k, c, float4(.66, .016, .014, SILK), cast);
    if (loom.phase < .17 || (loom.shuttle * loom.heading) < 6. - HALF) { o.clip = float4(2., 2., 2., 1.); }
    return o;
}
[shader("vertex")]
Strand weft(uint v:SV_VertexID) { return weft_vertex(v, false); }
[shader("vertex")]
Strand weft_cast(uint v:SV_VertexID) { return weft_vertex(v, true); }

// ---- reed wires, then heddles
Strand wire_vertex(uint v, uint i, bool cast) {
    let c = corner(v);
    var k: Knot;
    k.t = float3(0., 1., 0.);
    var tone = float3(.30, .33, .38);
    let step = float(v / 6u) + c.y;
    if (i <= 800u) {
        k.p = float3(float(i) * .2 - HALF, lerp(-7.6, 7.6, step / 10.), loom.reed);
        k.r = .026;
    } else {
        let end = float(i - 801u);
        let z = heddle_z(end);
        let y = height(end) * LIFT * z / HEDDLE;
        // Close stations around the eye that carries the end.
        static const float at[] = {-24., -.55, -.34, -.18, -.06, .06, .18, .34, .55, 12., 24.};
        static const float bulge[] = {0., 0., .35, .85, 1., 1., .85, .35, 0., 0., 0.};
        let j = uint(step);
        k.p = float3((end + .5) * PITCH - HALF, y + at[j], z);
        k.r = .009 + .034 * bulge[j];
        tone = float3(.50, .42, .30);
    }
    k.s = k.p.y;
    return ribbon(k, c, float4(tone, STEEL), cast);
}
[shader("vertex")]
Strand wire(uint v:SV_VertexID, uint i:SV_InstanceID) { return wire_vertex(v, i, false); }
[shader("vertex")]
Strand wire_cast(uint v:SV_VertexID, uint i:SV_InstanceID) { return wire_vertex(v, i, true); }

float3 silk(float3 p, float3 n, float3 t, float3 e, float3 tone, float sheen) {
    let l = frame.sun.xyz;
    let lit = map_light(p + n * .03, true);
    let wrap = clamp((dot(n, l) + .3) / 1.3, 0., 1.);
    let h = normalize(l + e);
    let th = dot(t, h);
    let gloss = pow(max(1. - th * th, 0.), 70.) * clamp(dot(n, l) + .4, 0., 1.);
    // Low sun comes through the edges of a silk thread.
    let through = pow(max(dot(-e, l), 0.), 3.) * pow(1. - abs(dot(n, e)), 1.5);
    let sun = frame.directLight.rgb * lit * (tone * wrap * .9 + sheen * gloss * lerp(tone, float3(1.), .5) + tone * through * 1.6);
    return sun + ambient(p, n) * tone;
}
[shader("fragment")]
float4 strand(Strand o) : SV_Target {
    let e = normalize(frame.eye.xyz - o.p);
    let t = normalize(o.along);
    let s = clamp(o.st.x, -1., 1.);
    let face = normalize(cross(o.side, t)) * sign(dot(cross(o.side, t), e));
    // Two plies wind around each other. Fade them before they alias.
    let turns = o.st.y * 7. + s * .55;
    let fade = clamp(1.3 - fwidth(o.st.y * 7.) * 2.6, 0., 1.) * clamp(o.st.z * 1.6 - .6, 0., 1.);
    let ply = cos(turns * 2. * PI);
    var n = normalize(o.side * s + face * sqrt(max(1. - s * s, 0.)) + t * ply * .22 * fade);
    if (o.look.w > .5) {
        let l = frame.sun.xyz;
        let lit = map_light(o.p + n * .03, true);
        let h = normalize(l + e);
        let gloss = pow(max(1. - pow(dot(t, h), 2.), 0.), 90.) * clamp(dot(n, l) + .5, 0., 1.);
        let c = frame.directLight.rgb * lit * o.look.rgb * (.22 * max(dot(n, l), 0.) + .5 * gloss)
            + ambient(o.p, reflect(-e, n)) * o.look.rgb * .8;
        return float4(c, 1.);
    }
    let groove = lerp(1., .74 + .26 * smoothstep(-1., -.2, ply), fade);
    return float4(silk(o.p, n, t, e, o.look.rgb * groove, .22), 1.);
}

// ---- lint, standing off the warp near the lens
[shader("vertex")]
Strand lint(uint v:SV_VertexID, uint i:SV_InstanceID) {
    let c = corner(v);
    // Slots repeat along X. The one nearest the lens is drawn.
    let rnd = hash3(float(i) + 91.);
    let span = 26.;
    let home = rnd.x * span;
    let x = home + span * round((frame.eye.x + 8. - home) / span);
    let end = clamp(floor((x + HALF) / PITCH), 0., ENDS - 1.);
    let more = hash3(float(i) * 3.1 + end);
    let at = warp_at(end, height(end), 2. + 15. * rnd.y);
    let s = (float(v / 6u) + c.y) / 5.;
    let a = more.x * 2. * PI;
    let away = float3(cos(a), sin(a), more.y - .5);
    let curl = float3(sin(a * 3.), cos(a * 2.), cos(a * 5.));
    let size = .12 + .34 * more.z * more.z;
    var k: Knot;
    k.p = at + size * (away * s + curl * s * s * .6);
    k.t = normalize(away + curl * s * 1.2);
    k.r = .0028;
    k.s = 0.;
    var o = ribbon(k, c, float4(.9, .8, .64, SILK), false);
    o.st.z *= 1. - .6 * s;
    return o;
}
[shader("fragment")]
float4 lint_shade(Strand o) : SV_Target {
    let e = normalize(frame.eye.xyz - o.p);
    let lit = map_light(o.p, false);
    let glow = .25 + 2.2 * pow(max(dot(-e, frame.sun.xyz), 0.), 4.);
    let c = o.look.rgb * (frame.directLight.rgb * lit * glow * .45 + .12);
    let a = clamp(o.st.z, 0., 1.) * .75;
    return float4(c * a, a);
}

// ---- dust
struct Mote {
    float4 clip:SV_Position;
    float2 uv:TEXCOORD0;
    nointerpolation float3 light:TEXCOORD1;
}
[shader("vertex")]
Mote mote(uint v:SV_VertexID, uint i:SV_InstanceID) {
    var o: Mote;
    let c = corner(v);
    o.uv = float2(c.x, c.y * 2. - 1.);
    let rnd = hash3(float(i) + 311.);
    let more = hash3(float(i) * 1.9 + 17.);
    let span = float3(52., 18., 22.);
    let t = loom.seconds;
    let drift = (more - .5) * float3(1.1, .5, .8) * t + float3(0., .14, 0.) * sin(t * .4 + rnd * 20.);
    let home = rnd * span + drift;
    let middle = float3(frame.eye.x + 22., 0., 9.);
    let p = home + span * round((middle - home) / span);
    let q = frame.camera.apply(float4(p, 1.));
    let zoom = length(float3(frame.camera.x.y, frame.camera.y.y, frame.camera.z.y));
    let pixel = 2. * max(q.w, .05) * frame.motion.w / zoom;
    let r = .010 + .016 * more.x * more.x;
    let drawn = max(r, .9 * pixel);
    let e = normalize(frame.eye.xyz - p);
    let phase = .06 + 1.5 * pow(max(dot(-e, frame.sun.xyz), 0.), 5.);
    o.light = frame.directLight.rgb * map_light(p, false) * phase * pow(r / drawn, 2.)
        * smoothstep(.8, 2.5, q.w) * smoothstep(1., .7, abs(p.x - middle.x) * 2. / span.x);
    o.clip = q + float4(o.uv * drawn * float2(zoom * frame.motion.z / frame.motion.w, zoom), 0., 0.);
    return o;
}
[shader("fragment")]
float4 mote_shade(Mote o) : SV_Target {
    let d = 1. - smoothstep(.2, 1., length(o.uv));
    return float4(o.light * d * .8, 0.);
}

// ---- cloth
struct Cloth {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
}
[shader("vertex")]
Cloth cloth(uint v:SV_VertexID) {
    let c = corner(v);
    var o: Cloth;
    o.p = float3(c.x * HALF, 0., -110. * c.y);
    o.clip = frame.camera.apply(float4(o.p, 1.));
    return o;
}
// A step below the surface, or the cloth would shade itself.
[shader("vertex")]
float4 cloth_cast(uint v : SV_VertexID) : SV_Position {
    let c = corner(v);
    return frame.light.apply(float4(c.x * HALF, -.6, -110. * c.y, 1.));
}
// Eight-end satin ties satisfy (end + 3 * pick) mod 8 == 0. Beyond
// individual yarn resolution the three shortest reciprocal lattice pairs
// still describe the indentations where the long floats pass underneath.
// Filter each pair in screen space, including at oblique viewing angles.
float satin_ties(float2 at) {
    let center = (at - .5) / 8.;
    let phase = float3(center.x + 3. * center.y, 3. * center.x + center.y, 2. * (center.x - center.y));
    let x = ddx(phase);
    let y = ddy(phase);
    let response = exp(-6. * (x*x + y*y));
    return dot(cos(phase * (2. * PI)), response) * .25;
}

[shader("fragment")]
float4 cloth_shade(Cloth o) : SV_Target {
    let e = normalize(frame.eye.xyz - o.p);
    let at = float2((o.p.x + HALF) / PITCH, loom.woven + o.p.z / PITCH);
    let cell = floor(at);
    let f = frac(at) * 2. - 1.;
    let over = raised(cell.x, cell.y);
    let wide = fwidth(at);
    let near = clamp(1.4 - max(wide.x, wide.y) * 1.6, 0., 1.);
    let bare = figure(o.p.x, cell.y * PITCH);
    let up = sign(e.y);
    let l = frame.sun.xyz;
    let ivory = float3(.86, .77, .60);
    let madder = float3(.40, .007, .012);
    // Which system of threads lies on top here, one or the other up close
    // and nearly all of one beyond that, since floats spread over their ties.
    let warpFace = over == (up > 0.) ? 1. : 0.;
    let ties = satin_ties(at) * (1. - near);
    let ground = up > 0. ? bare : 1. - bare;
    let average = lerp(.95, .035, ground);
    // A binding point exposes a small flash of the opposite yarn.
    let share = saturate(lerp(average, warpFace, near) + ties * (.235 * ground - .145));
    // Silk is never quite even. Every end and pick keeps its own weight.
    let end = noise(float2(at.x * .9, at.y * .004)) - .5;
    let pick = noise(float2(at.x * .006, at.y * .8)) - .5;
    // Bundle thickness follows the same ends and picks as the draw.
    // It travels with the advancing cloth instead of sliding through it.
    let slub = float2(noise(at * float2(.195,.009)), noise(at * float2(.008,.17))) - .5;
    let fibre = lerp(slub.y, slub.x, share);
    let uneven = 1. + .20 * end * share + .26 * pick * (1. - share) + .28 * fibre;
    let tone = lerp(madder, ivory, share) * uneven;
    // Tension draws shallow ridges along the warp.
    let calm = smoothstep(-1., -26., o.p.z);
    let bend = noise(o.p.xz * .05) * 1.4;
    let ridge = float2(noise(float2(o.p.x * .11 + bend, o.p.z * .022)), noise(float2((o.p.x + .35) * .11 + bend, o.p.z * .022)));
    let roll = float2(noise(o.p.xz * .035 + 9.), noise((o.p.xz + float2(0., .5)) * .035 + 9.));
    // Loose lanes and weft compression turn the two systems of floats
    // in different directions. The first pick stays taut at the reed.
    let tension = float2(noise(at * float2(.029,.004)),noise(at * float2(.003,.022))) - .5;
    let slope = (float2((ridge.y - ridge.x) * 2.4, (roll.y - roll.x) * 5.)
               + float2(.145,.082) * tension + .042 * slub) * calm;
    let bed = float3(-slope.x, up, -slope.y);
    let round = lerp(float3(f.x * .25, 0., f.y * .8), float3(f.x * .8, 0., f.y * .25), warpFace) * near;
    let n = normalize(bed + round);
    let lit = map_light(o.p + float3(0., .05 * up, 0.), true);
    let hollow = (1. - .5 * near * max(f.x * f.x * f.x * f.x, f.y * f.y * f.y * f.y)) * (1. - .28 * ties);
    // Satin shines across its floats, so figure and ground trade places as
    // the surface rolls. Warp floats run along Z, weft floats along X.
    let h = normalize(l + e);
    let alongWarp = dot(normalize(float3(0., slope.y * 1.6, 1.)), h);
    let alongWeft = dot(normalize(float3(1., slope.x * 1.6, 0.)), h);
    // The broad dyed reflection carries a narrower silk glint. Suppress
    // the glint directly over the ties where the yarn rolls under.
    let sheenWarp = pow(max(1. - alongWarp * alongWarp, 0.), 16.);
    let sheenWeft = pow(max(1. - alongWeft * alongWeft, 0.), 16.);
    let gloss = ivory * sheenWarp * share + lerp(madder, float3(1., .30, .22), .22) * sheenWeft * (1. - share);
    let sharp = lerp(pow(sheenWeft, 4.), pow(sheenWarp, 4.), share);
    let glint = lerp(float3(1.,.38,.24),ivory,share) * sharp * (.10 + .095 * fibre) * saturate(1. - 1.7 * ties);
    let c = frame.directLight.rgb * lit * (tone * max(dot(n, l), 0.) * .37 + (gloss * .14 + glint) * uneven) * hollow
        + (ambient(o.p, n) + float3(.05, .04, .035)) * tone * hollow;
    return float4(c, 1.);
}

// ---- turned and planed wood, metal and the wound pirn
struct Solid {
    float4 clip:SV_Position;
    float3 p:TEXCOORD0;
    float3 n:TEXCOORD1;
    float3 local:TEXCOORD2;
    nointerpolation float kind:TEXCOORD3;
}
Solid place(float4 at, float3 n) {
    var o: Solid;
    o.local = at.xyz;
    o.kind = at.w % 8.;
    o.p = at.xyz;
    o.n = n;
    if (at.w >= 16.) { // rides with the shuttle, tilted to lie on the lower sheet
        let k = 1. / sqrt(1. + SLOPE * SLOPE);
        let up = float3(0., k, SLOPE * k);
        let back = float3(0., -SLOPE * k, k);
        let x = float3(loom.heading, 0., 0.);
        let base = float3(loom.shuttle, -SLOPE * 10.7, 10.7) + up * 1.12;
        o.p = base + x * at.x + up * at.y + back * at.z;
        o.n = x * n.x + up * n.y + back * n.z;
    } else if (at.w >= 8.) { // swings with the reed
        o.p.z += loom.reed;
    }
    return o;
}
[shader("vertex")]
Solid solid(float4 at:TEXCOORD0, float4 n:TEXCOORD1) {
    var o = place(at, n.xyz);
    o.clip = frame.camera.apply(float4(o.p, 1.));
    return o;
}
[shader("vertex")]
float4 solid_cast(float4 at:TEXCOORD0, float4 n:TEXCOORD1) : SV_Position {
    return frame.light.apply(float4(place(at, n.xyz).p, 1.));
}
[shader("fragment")]
float4 solid_shade(Solid o) : SV_Target {
    let e = normalize(frame.eye.xyz - o.p);
    let l = frame.sun.xyz;
    var n = normalize(o.n);
    if (dot(n, e) < 0.) { n = -n; }
    let q = o.local;
    var tone: float3;
    var gloss = .10;
    var tight = 60.;
    if (o.kind < .5) { // boxwood, polished by hands
        let ring = noise(float2(q.x * .22, (q.y * 1.3 + q.z) * 3.2)) * .6 + noise(float2(q.x * 1.4, (q.y - q.z) * 21.)) * .4;
        tone = lerp(float3(.30, .125, .038), float3(.62, .34, .13), ring);
        gloss = .28;
        tight = 140.;
    } else if (o.kind < 1.5) { // steel
        tone = float3(.50, .50, .52);
        gloss = 1.3;
        tight = 180.;
    } else if (o.kind < 2.5) { // wound weft
        let wind = q.x * 8.5 + .16 * sin(q.x * 3.) ;
        let fade = clamp(1.3 - fwidth(wind) * 2., 0., 1.);
        n = normalize(n + float3(loom.heading, 0., 0.) * sin(wind * 2. * PI) * .55 * fade);
        tone = float3(.62, .022, .018) * lerp(1., .55 + .45 * smoothstep(-1., .2, cos(wind * 2. * PI)), fade);
    } else if (o.kind > 3.5) { // floorboards
        let board = floor(q.z / 19.);
        let seam = smoothstep(.0, .5, 9.5 - abs(q.z - (board + .5) * 19.));
        let ring = noise(float2(q.x * .018 + board * 7.3, q.z * .55)) * .6 + noise(float2(q.x * .12, q.z * 3.)) * .4;
        tone = lerp(float3(.055, .030, .018), float3(.17, .098, .054), ring) * (.7 + .5 * hash1(board + 40.)) * (.25 + .75 * seam);
        gloss = .10;
        tight = 25.;
    } else { // old oak
        // Side rails and posts run away from the weft, and so does their grain.
        let run = abs(q.x) > 98.5 ? q.z + q.y : q.x;
        let girth = abs(q.x) > 98.5 ? q.x : q.z + q.y;
        let ring = noise(float2(run * .06, girth * 2.1)) * .55 + noise(float2(run * .7, girth * 17.)) * .45;
        tone = lerp(float3(.095, .046, .020), float3(.29, .155, .068), ring);
        gloss = .12;
    }
    let lit = map_light(o.p + n * .05, true);
    let h = normalize(l + e);
    let fresnel = .25 + .75 * pow(1. - max(dot(n, e), 0.), 4.);
    let spec = gloss * pow(max(dot(n, h), 0.), tight) * 3. + gloss * .5 * pow(max(dot(n, h), 0.), 12.);
    let hollow = ((o.kind < 2.5) ? .35 + .65 * smoothstep(-.7, .65, q.y) : 1.);
    let c = frame.directLight.rgb * lit * (tone * max(dot(n, l), 0.) + spec)
        + ambient(o.p, n) * tone * hollow
        + ambient(o.p, reflect(-e, n)) * fresnel * gloss * hollow;
    return float4(c, 1.);
}

// ---- behind everything, a step in front of the stock sky
struct Far {
    float4 clip:SV_Position;
    float2 ndc:TEXCOORD0;
}
[shader("vertex")]
Far far(uint v:SV_VertexID) {
    let p = float2(float((v << 1u) & 2u), float(v & 2u)) * 2. - 1.;
    return Far(float4(p, .9999999, 1.), p);
}
[shader("fragment")]
float4 far_shade(Far o) : SV_Target {
    let q = frame.inverseCamera.apply(float4(o.ndc, .5, 1.));
    return float4(room(normalize(q.xyz / q.w - frame.eye.xyz)), 1.);
}
