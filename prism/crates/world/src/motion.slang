#include "shaders/motion.slang"
struct Reproject {
    float4 x, y, z, w; // columns of the reprojection matrix
    float4 options; // width, height, use subject overrides, valid shutter
}
[[vk::binding(0,0)]] ConstantBuffer<Reproject> params;
[[vk::binding(1,0)]] Texture2D<float4> distances;
[[vk::binding(2,0)]] Texture2D<float4> subjects;

[shader("vertex")]
float4 cover(uint id:SV_VertexID):SV_Position {
    return float4(float2((id<<1u)&2u,id&2u)*2.-1., .5, 1.);
}

[shader("fragment")]
float4 velocity(float4 p:SV_Position):SV_Target {
    let at = int3(int2(p.xy), 0);
    let axial = distances.Load(at).r;
    let still = float4(0., 0., axial, 0.);
    if (params.options.w == 0.) { return still; }
    if (params.options.z != 0. && axial > 0.) {
        let body = subjects.Load(at);
        // A rasterized surface and the reconstructed nearest sample can
        // round to adjacent positive half values. Compare storage codes
        // rather than applying a scene-scale-dependent world bias.
        if (body.z > 0. && abs(int(f32tof16(body.z)) - int(f32tof16(axial))) <= 1) { return float4(body.xy, axial, saturate(body.w)); }
    }
    return prismMotion(p.xy, params.options.xy, axial, 0., params.x, params.y, params.z, params.w);
}
