[[vk::binding(0,0)]] Texture2D<float4> image;
[[vk::binding(1,0)]] Texture2D<float4> moves;
[[vk::binding(2,0)]] Texture2D<float4> tiles;
[[vk::binding(3,0)]] SamplerState smooth_clamp;

// Only the filter limits reach. Other consumers may need the full velocity.
// At 56 px each half component can round by 1/64 px. Leave the
// stored vector unchanged within one representable step of the cap.
float2 bounded(float2 v) {
    float n = length(v);
    return n > 56.03125 ? v * (56. / n) : v;
}

struct Screen { float4 clip:SV_Position; float2 ndc:TEXCOORD0; }
[shader("vertex")]
Screen cover(uint v:SV_VertexID) {
    let p = float2(float((v << 1u) & 2u), float(v & 2u)) * 2. - 1.;
    return Screen(float4(p, .5, 1.), p);
}
// The longest move in each tile of sixteen pixels.
[shader("fragment")]
float4 longest(Screen o):SV_Target {
    uint w, h;
    moves.GetDimensions(w, h);
    var best = float2(0.);
    let base = int2(o.clip.xy) * 16;
    for (var j = 0; j < 8; j++) {
        for (var i = 0; i < 8; i++) {
            let m = bounded(moves[min(base + int2(i, j) * 2 + 1, int2(int(w), int(h)) - 1)].xy);
            if (dot(m, m) > dot(best, best)) { best = m; }
        }
    }
    return float4(best, 0., 0.);
}
// The longest move that could reach into this tile from its neighbours.
[shader("fragment")]
float4 spread(Screen o):SV_Target {
    uint w, h;
    tiles.GetDimensions(w, h);
    var best = float2(0.);
    for (var j = -3; j <= 3; j++) {
        for (var i = -3; i <= 3; i++) {
            let q = int2(o.clip.xy) + int2(i, j);
            if (any(q < 0) || q.x >= int(w) || q.y >= int(h)) { continue; }
            let m = tiles[q].xy;
            let to = float2(float(i), float(j)) * 16.;
            let reach = length(m) * .5 + 16.;
            let miss = abs(to.x * m.y - to.y * m.x) / max(length(m), .001);
            if (dot(to, to) < reach * reach && miss < 20. && dot(m, m) > dot(best, best)) { best = m; }
        }
    }
    return float4(best, 0., 0.);
}


[shader("fragment")]
float4 gather(Screen o):SV_Target {
    uint w0, h0;
    image.GetDimensions(w0, h0);
    let size = float2(w0,h0);
    let here = int2(o.clip.xy);
    let c = image[here];
    let m = moves[here];
    let around = tiles[here / 16].xy;
    if (dot(around, around) < .7) { return c; }
    let shift = frac(52.9829189 * frac(dot(o.clip.xy, float2(.06711056, .00583715)))) - .5;
    let selfMove = bounded(m.xy);
    let own = length(selfMove);
    static const int TAPS = 9;
    var sum = c.rgb;
    var weight = 1.;
    // Half the taps follow this pixel, half the strongest thing nearby, so
    // a post that rushes past also smears over what it hides.
    for (var pass_ = 0; pass_ < 2; pass_++) {
        let way = pass_ == 0 ? selfMove : around;
        let long = length(way);
        if (long < .5) { continue; }
        for (var i = 0; i < TAPS; i++) {
            let u = (float(i) + .5 + shift) / float(TAPS) - .5;
            let at = o.clip.xy + way * u;
            let q = clamp(int2(at), int2(0), int2(size) - 1);
            let there = moves[q];
            let gap = long * abs(u);
            // Nearer things cover this pixel by their own move. Farther ones
            // show through only as far as this pixel itself moves.
            let front = saturate(.5 + (there.z - m.z) / max(max(there.z, m.z) * .08, 1e-4));
            let reach = lerp(own, length(bounded(there.xy)), front) * .5;
            var w = saturate(1.2 + reach - gap);
            // Reduce bleed into an isolated foreground.
            w *= 1. - saturate(m.w - there.w) * .96;
            // Prevent isolated edges from streaking onto the background.
            w *= 1. - saturate(there.w - m.w);
            sum += image.SampleLevel(smooth_clamp, at / size, 0.).rgb * w;
            weight += w;
        }
    }
    return float4(sum / weight, c.a);
}
