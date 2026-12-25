#include "../../../../crates/world/src/shaders/motion.slang"
#include "common.slang"

// Motion blur for a lens that turns and a rider that doesn't stay put. The
// scene pass leaves a mask of the rider in alpha.
struct Shutter {
    Transform before;     // world to clip when the shutter opened
    Transform carried;    // rider now to rider then, in the world
    float4 size;          // pixels, original / subject / fused, shutter enabled
}
[[vk::binding(0,2)]] ConstantBuffer<Shutter> shutter;
[[vk::binding(1,2)]] Texture2D<float4> image;
[[vk::binding(2,2)]] Texture2D<float4> depths;  // reciprocal distance
static const float LONGEST = 56.;

struct Screen { float4 clip:SV_Position; float2 ndc:TEXCOORD0; }
[shader("vertex")]
Screen cover(uint v:SV_VertexID) {
    let p = float2(float((v << 1u) & 2u), float(v & 2u)) * 2. - 1.;
    return Screen(float4(p, .5, 1.), p);
}
// Pixels moved while the shutter was open, reciprocal distance, rider.
[shader("fragment")]
float4 motion(Screen o):SV_Target {
    let at = int3(int2(o.clip.xy), 0);
    let near = depths.Load(at).r;
    let mask = saturate(image.Load(at).a);
    if (shutter.size.z != 0.) {
        if (shutter.size.w == 0.) { return float4(0., 0., near, 0.); }
        if (mask > .5 && near > 0.) {
            let t = shutter.carried;
            return prismMotion(o.clip.xy, shutter.size.xy, near, mask, t.x, t.y, t.z, t.w);
        }
        if (shutter.size.z == 1.) { return float4(0.); }
        let bkg = shutter.before;
        return prismMotion(o.clip.xy, shutter.size.xy, near, 0., bkg.x, bkg.y, bkg.z, bkg.w);
    }
    let a = frame.inverseCamera.apply(float4(o.ndc, .5, 1.));
    let ray = a.xyz / a.w - frame.eye.xyz;
    // The reciprocal is along the axis, so recover the axis from the matrix.
    let axis = float3(frame.camera.x.w, frame.camera.y.w, frame.camera.z.w);
    let ahead = ray / max(dot(ray, axis), 1e-5);
    var p = frame.eye.xyz + ahead / max(near, .0002);
    if (mask > .5) { p = shutter.carried.apply(float4(p, 1.)).xyz; }
    let b = shutter.before.apply(float4(p, 1.));
    if (b.w < .02) { return float4(0., 0., near, mask); }
    var move = (o.ndc - b.xy / b.w) * float2(.5, -.5) * shutter.size.xy * shutter.size.w;
    let long = length(move);
    move *= min(1., LONGEST / max(long, 1e-4));
    return float4(move, near, mask);
}
