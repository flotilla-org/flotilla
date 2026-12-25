#include "common.slang"

// Sunlit dust in the shed. A half-size march, then a depth-aware blend.
[[vk::binding(0,2)]] Texture2D<float4> source;
[[vk::binding(1,2)]] DepthTexture2DMS depths;
[[vk::binding(2,2)]] Texture2D<float4> hazy;

static const float REACH = 95.;

int2 extent(Texture2D<float4> t) { uint w, h; t.GetDimensions(w, h); return int2(w, h); }
int2 extent(DepthTexture2DMS t) { uint w, h, n; t.GetDimensions(w, h, n); return int2(w, h); }
struct Screen {
    float4 clip:SV_Position;
    float2 ndc:TEXCOORD0;
}
[shader("vertex")]
Screen cover(uint v:SV_VertexID) {
    let p = float2(float((v << 1u) & 2u), float(v & 2u)) * 2. - 1.;
    return Screen(float4(p, .5, 1.), p);
}
float distance_at(float2 ndc, int2 at) {
    let z = depths.Load(min(at, extent(depths) - 1), 0);
    let q = frame.inverseCamera.apply(float4(ndc, z, 1.));
    return min(distance(q.xyz / q.w, frame.eye.xyz), 400.);
}
[shader("fragment")]
float4 gather(Screen o) : SV_Target {
    let far = distance_at(o.ndc, int2(o.clip.xy) * 2);
    let q = frame.inverseCamera.apply(float4(o.ndc, .5, 1.));
    let ray = normalize(q.xyz / q.w - frame.eye.xyz);
    let stop = min(far, REACH);
    let shift = frac(52.9829189 * frac(dot(o.clip.xy, float2(.06711056, .00583715))));
    var sum = 0.;
    var last = 0.;
    static const float STEPS = 56.;
    for (var i = 0.; i < STEPS; i += 1.) {
        // Short steps near the lens, where single shafts can be seen.
        let u = (i + shift) / STEPS;
        let s = stop * u * (.35 + .65 * u);
        let next = stop * ((i + 1.) / STEPS) * (.35 + .65 * (i + 1.) / STEPS);
        let p = frame.eye.xyz + ray * s;
        let thick = loom.haze * (.55 + .9 * noise(p.xy * .22 + float2(p.z * .17, loom.seconds * .05)));
        // One window lights the loom. The room around it stays dim.
        let within = smoothstep(-2., .5, SLOPE * p.z - abs(p.y)) * step(0., p.z) * step(p.z, HEDDLE + 4.);
        sum += map_light(p, false) * lerp(.05 + .5 * loom.broad, 1.35, within) * thick * (next - last) * exp(-s * loom.haze);
        last = next;
    }
    let c = dot(ray, frame.sun.xyz);
    let g = .62;
    let phase = (1. - g * g) / pow(1. + g * g - 2. * g * c, 1.5) * .22 + .10;
    return float4(frame.directLight.rgb * float3(1., .92, .80) * sum * phase, far);
}
[shader("fragment")]
float4 mingle(Screen o) : SV_Target {
    let at = int2(o.clip.xy);
    let c = source[at];
    let far = distance_at(o.ndc, at);
    let size = extent(hazy);
    let middle = int2(floor((o.clip.xy - 1.) * .5));
    var sum = float4(0.);
    for (var j = -2; j <= 3; j++) {
        for (var i = -2; i <= 3; i++) {
            let h = hazy[clamp(middle + int2(i, j), int2(0), size - 1)];
            let gap = abs(min(h.a, REACH) - min(far, REACH)) / max(min(far, REACH), 1.);
            sum += float4(h.rgb, 1.) * (1. / (.02 + gap));
        }
    }
    let veil = exp(-min(far, 160.) * loom.haze);
    return float4(c.rgb * veil + sum.rgb / sum.w, c.a);
}
