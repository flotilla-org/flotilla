#include "shaders/lens.slang"
#if PRISM_SAMPLES == 1
[[vk::binding(0,1)]] DepthTexture2D samples;
#else
[[vk::binding(0,1)]] DepthTexture2DMS samples;
#endif

[shader("vertex")]
float4 cover(uint id:SV_VertexID):SV_Position {
    float2 p=float2((id<<1u)&2u,id&2u)*2.-1.;
    return float4(p,.5,1.);
}

// For perspective projection, homogeneous inverse W is reciprocal
// axial distance. Use the actual GPU lens, including rail corrections.
float2 distances(float4 pixel,float clearDepth) {
    float2 ndc=pixel.xy*frame.motion.zw*float2(2.,-2.)+float2(-1.,1.);
    float nearest=0.,sum=0.;
    [unroll] for(int i=0;i<PRISM_SAMPLES;i++) {
#if PRISM_SAMPLES == 1
        float z=samples.Load(int3(int2(pixel.xy),0));
#else
        float z=samples.Load(int2(pixel.xy),i);
#endif
        float inverse=z==clearDepth ? 0. : max(0.,frame.inverseCamera.apply(float4(ndc,z,1.)).w);
        nearest=max(nearest,inverse);
        sum+=inverse;
    }
    return float2(nearest,sum/float(PRISM_SAMPLES));
}
[shader("fragment")] float2 forwardZ(float4 p:SV_Position):SV_Target { return distances(p,1.); }
[shader("fragment")] float2 reverseZ(float4 p:SV_Position):SV_Target { return distances(p,0.); }
