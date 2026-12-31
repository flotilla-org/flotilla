#pragma pack_matrix(column_major)
#ifdef SLANG_HLSL_ENABLE_NVAPI
#include "nvHLSLExtns.h"
#endif

#ifndef __DXC_VERSION_MAJOR
// warning X3557: loop doesn't seem to do anything, forcing loop to unroll
#pragma warning(disable : 3557)
#endif


#line 34 "common.slang"
float2 corner_pct_0(uint vid_0)
{

#line 34
    float _S1;

    if((vid_0 >> int(1)) != 0U)
    {

#line 36
        _S1 = 1.0f;

#line 36
    }
    else
    {

#line 36
        _S1 = 0.0f;

#line 36
    }

#line 36
    float _S2;

#line 36
    if((vid_0 & 1U) != 0U)
    {

#line 36
        _S2 = 0.0f;

#line 36
    }
    else
    {

#line 36
        _S2 = 1.0f;

#line 36
    }

#line 36
    return float2(_S1, _S2);
}


#line 12 "finalize_alpha.slang"
struct V2P_0
{
    float4 position_0 : SV_Position;
    float2 texcoord_0 : TEXCOORD0;
};


V2P_0 vs_main(uint vid_1 : SV_VertexID)
{
    float2 pct_0 = corner_pct_0(vid_1);
    V2P_0 out_0;
    out_0.position_0 = float4(2.0f * pct_0.x - 1.0f, 1.0f - 2.0f * pct_0.y, 0.0f, 1.0f);
    out_0.texcoord_0 = pct_0;
    return out_0;
}

