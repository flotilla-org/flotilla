// Box-filtered mips for waves, caustics and the sky.
[[vk::binding(0,0)]] Texture2D<float4> above;
[[vk::binding(1,0)]] [format("rgba16f")] WTexture2D<float4> below;
[shader("compute")] [numthreads(8,8,1)]
void halve(uint3 id:SV_DispatchThreadID) {
    int3 p=int3(int2(id.xy)*2,0);
    below.Store(id.xy,.25*(above.Load(p)+above.Load(p+int3(1,0,0))+above.Load(p+int3(0,1,0))+above.Load(p+int3(1,1,0))));
}
