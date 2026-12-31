#include <metal_stdlib>
#include <metal_math>
#include <metal_texture>
using namespace metal;

#line 19 "common.slang"
float3 srgb_from_linear_0(float3 v_0)
{
    float _S1 = v_0.x;

#line 21
    float _S2;

#line 21
    if(_S1 < 0.0031308000907301903f)
    {

#line 21
        _S2 = _S1 * 12.920000076293945f;

#line 21
    }
    else
    {

#line 21
        _S2 = 1.0549999475479126f * pow(_S1, 0.4166666567325592f) - 0.054999999701976776f;

#line 21
    }
    float _S3 = v_0.y;

#line 22
    float _S4;

#line 22
    if(_S3 < 0.0031308000907301903f)
    {

#line 22
        _S4 = _S3 * 12.920000076293945f;

#line 22
    }
    else
    {

#line 22
        _S4 = 1.0549999475479126f * pow(_S3, 0.4166666567325592f) - 0.054999999701976776f;

#line 22
    }
    float _S5 = v_0.z;

#line 23
    float _S6;

#line 23
    if(_S5 < 0.0031308000907301903f)
    {

#line 23
        _S6 = _S5 * 12.920000076293945f;

#line 23
    }
    else
    {

#line 23
        _S6 = 1.0549999475479126f * pow(_S5, 0.4166666567325592f) - 0.054999999701976776f;

#line 23
    }

#line 21
    return float3(_S2, _S4, _S6);
}


#line 9
float linear_from_srgb_0(float x_0)
{

#line 9
    float _S7;

    if(x_0 < 0.040448237210512161f)
    {

#line 11
        _S7 = x_0 / 12.920000076293945f;

#line 11
    }
    else
    {

#line 11
        _S7 = pow((x_0 + 0.054999999701976776f) / 1.0549999475479126f, 2.4000000953674316f);

#line 11
    }

#line 11
    return _S7;
}

float4 linear_from_srgb_1(float4 v_1)
{
    return float4(linear_from_srgb_0(v_1.x), linear_from_srgb_0(v_1.y), linear_from_srgb_0(v_1.z), v_1.w);
}


#line 90 "core"
struct pixelOutput_0
{
    float4 output_0 [[color(0)]];
};


#line 90
struct pixelInput_0
{
    float2 texcoord_0 [[user(TEXCOORD)]];
};


#line 10 "finalize_alpha.slang"
struct KernelContext_0
{
    texture2d<float, access::sample> t_stage_0;
    sampler s_stage_0;
};


#line 29
[[fragment]] pixelOutput_0 fs_main(pixelInput_0 _S8 [[stage_in]], float4 position_0 [[position]], texture2d<float, access::sample> t_stage_1 [[texture(0)]], sampler s_stage_1 [[sampler(0)]])
{

#line 29
    thread KernelContext_0 kernelContext_0;

#line 29
    (&kernelContext_0)->t_stage_0 = t_stage_1;

#line 29
    (&kernelContext_0)->s_stage_0 = s_stage_1;

    float4 pixel_0 = ((t_stage_1).sample((s_stage_1), (_S8.texcoord_0)));
    float _S9 = pixel_0.w;

#line 32
    pixelOutput_0 _S10 = { linear_from_srgb_1(float4(srgb_from_linear_0(saturate(pixel_0.xyz / float3(max(_S9, 9.99999997475242708e-07f)) )) * float3(_S9) , _S9)) };

    return _S10;
}

