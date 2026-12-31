#pragma pack_matrix(column_major)
#ifdef SLANG_HLSL_ENABLE_NVAPI
#include "nvHLSLExtns.h"
#endif

#ifndef __DXC_VERSION_MAJOR
// warning X3557: loop doesn't seem to do anything, forcing loop to unroll
#pragma warning(disable : 3557)
#endif


#line 9 "finalize_alpha.slang"
Texture2D<float4 > t_stage_0 : register(t0);


#line 10
SamplerState s_stage_0 : register(s0);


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


#line 12 "finalize_alpha.slang"
struct V2P_0
{
    float4 position_0 : SV_Position;
    float2 texcoord_0 : TEXCOORD0;
};


#line 29
float4 fs_main(V2P_0 in_0) : SV_TARGET
{
    float4 pixel_0 = t_stage_0.Sample(s_stage_0, in_0.texcoord_0);
    float _S8 = pixel_0.w;

    return linear_from_srgb_1(float4(srgb_from_linear_0(saturate(pixel_0.xyz / max(_S8, 9.99999997475242708e-07f))) * _S8, _S8));
}

