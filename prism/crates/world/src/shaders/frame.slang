// The lens contract. Every stock pass and every host layer (see
// render/layer.rs) sees this uniform and the sun map at group 0.
// Column vectors packed by glam. Spell out the multiply to avoid backend matrix conventions.
struct Transform {
    float4 x,y,z,w;
    float4 apply(float4 p) { return x*p.x+y*p.y+z*p.z+w*p.w; }
}
struct StripLight { float4 center, across, radiance; }
struct SceneLighting { uint strips, fill, vehicles, sky; }
static const uint CANYON_SKY = 1u;
static const uint SEA_SKY = 2u;
static const uint ALPINE_SKY = 3u;
static const uint SUBMERGED_SKY = 4u;
struct Frame {
    Transform camera, inverseCamera, light;
    float4 eye; // w = hardware sRGB
    float4 sun; // w = shadow texel
    float4 motion; // time, speed, inverse dimensions
    float4 directLight; // RGB radiance, w enables receiver plane shadows
    float4 groundLight;
    float4 skyLight;
    float4 rimLight;
#ifndef PRISM_LENS_ONLY
    float4 patchControls; // beat, swell, glow, tension
    float4 optics; // study (1 porcelain, 2 jewels), develop (0 film, 1 original, 2 display-linear, 3 ungraded displays), aspect, coverage alpha
    float4 shaft; // centre and radius of a sunlit scattering volume
    float4 crop; // scale and offset within this lens
    float4 aperture; // signed radius (+ incoming), star, centre in NDC
    float4 course; // curvature, start, end (-1 for sampled route), half width
    float4 route[64]; // centre XZ, unit tangent XZ, stations -16..47 m
    SceneLighting lighting;
    float4 rings[4];
    float4 centers[2];
    float4 lateral;
    float4 livery[2];
    float4 surface[2];
    float4 detail[2]; // xy = pigment, detail[0].zw = filtered pool reflections, contour, detail[1].zw = output dither, no stock glow
    float4 grade;
    float4 equipmentFinish;
    float4 waterPlane; // level, crest allowance, shallow shading, reflection reach
    float4 downwelling;
#endif
}
[[vk::binding(0,0)]] ConstantBuffer<Frame> frame;
[[vk::binding(1,0)]] DepthTexture2D depthMap;
[[vk::binding(2,0)]] SamplerComparisonState comparison;
