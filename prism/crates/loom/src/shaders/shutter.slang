[[vk::binding(0,0)]] Texture2D<float4> image;

[shader("vertex")]
float4 whole(uint v : SV_VertexID) : SV_Position {
    return float4(float2(float((v << 1u) & 2u), float(v & 2u)) * 2. - 1., .5, 1.);
}
[shader("fragment")]
float4 carry(float4 clip : SV_Position) : SV_Target { return image[int2(clip.xy)]; }
