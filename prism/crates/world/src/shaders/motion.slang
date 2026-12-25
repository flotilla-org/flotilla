// Use the four columns returned by motion::reprojection. Pass pixel centres
// in the internal lens extent. At infinity (axial == 0) translation cancels.
float4 prismMotion(float2 pixel, float2 size, float axial, float isolation,
                   float4 x, float4 y, float4 z, float4 w) {
    let ndc = pixel / size * float2(2., -2.) + float2(-1., 1.);
    let previous = x * ndc.x + y * ndc.y + z * axial + w;
    if (previous.w <= 1e-6) { return float4(0., 0., axial, isolation); }
    let delta = (ndc - previous.xy / previous.w) * size * float2(.5, -.5);
    return float4(clamp(delta, -65504., 65504.), axial, isolation);
}
