@binding(0) @group(2) var lit_0 : texture_2d<f32>;

struct Transform_std140_0
{
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
};

struct Frame_std140_0
{
    @align(16) camera_0 : Transform_std140_0,
    @align(16) inverseCamera_0 : Transform_std140_0,
    @align(16) light_0 : Transform_std140_0,
    @align(16) eye_0 : vec4<f32>,
    @align(16) sun_0 : vec4<f32>,
    @align(16) motion_0 : vec4<f32>,
    @align(16) directLight_0 : vec4<f32>,
    @align(16) groundLight_0 : vec4<f32>,
    @align(16) skyLight_0 : vec4<f32>,
    @align(16) rimLight_0 : vec4<f32>,
};

@binding(0) @group(0) var<uniform> frame_0 : Frame_std140_0;
struct Lamp_std140_0
{
    @align(16) at_0 : vec4<f32>,
    @align(16) glow_0 : vec4<f32>,
};

struct _Array_std140_Lamp24_0
{
    @align(16) data_0 : array<Lamp_std140_0, i32(24)>,
};

struct Water_std140_0
{
    @align(16) clock_0 : vec4<f32>,
    @align(16) air_0 : vec4<f32>,
    @align(16) sunlight_0 : vec4<f32>,
    @align(16) ambient_0 : vec4<f32>,
    @align(16) focus_0 : vec4<f32>,
    @align(16) tiles_0 : vec4<f32>,
    @align(16) shoal_0 : vec4<f32>,
    @align(16) burst_0 : vec4<f32>,
    @align(16) vent_0 : vec4<f32>,
    @align(16) spiral_0 : vec4<f32>,
    @align(16) deep_0 : vec4<f32>,
    @align(16) lamps_0 : _Array_std140_Lamp24_0,
    @align(16) attenuation_0 : vec4<f32>,
    @align(16) extinction_0 : vec4<f32>,
    @align(16) scattering_0 : vec4<f32>,
};

@binding(0) @group(1) var<uniform> water_0 : Water_std140_0;
@binding(5) @group(1) var tiled_0 : sampler;

@binding(1) @group(1) var swell_0 : texture_2d<f32>;

@binding(2) @group(1) var ripple_0 : texture_2d<f32>;

@binding(3) @group(1) var caustics_0 : texture_2d_array<f32>;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

@binding(1) @group(2) var shafts_0 : texture_2d<f32>;

@binding(4) @group(1) var heavens_0 : texture_2d<f32>;

@binding(6) @group(1) var clamped_0 : sampler;

const AROUND_0 : array<vec2<i32>, i32(4)> = array<vec2<i32>, i32(4)>( vec2<i32>(i32(1), i32(0)), vec2<i32>(i32(-1), i32(0)), vec2<i32>(i32(0), i32(1)), vec2<i32>(i32(0), i32(-1)) );
struct ScreenPoint_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn fullscreen_0( id_0 : u32,  z_1 : f32) -> ScreenPoint_0
{
    var s_0 : ScreenPoint_0;
    var _S1 : vec2<f32> = vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_0.ndc_0 = _S1;
    s_0.clip_0 = vec4<f32>(_S1, z_1, 1.0f);
    return s_0;
}

@vertex
fn cover(@builtin(vertex_index) id_1 : u32) -> ScreenPoint_0
{
    return fullscreen_0(id_1, 0.5f);
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn viewRay_0( ndc_1 : vec2<f32>) -> vec3<f32>
{
    var _S2 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S3 : vec4<f32> = Transform_apply_0(&(_S2), vec4<f32>(ndc_1, 0.5f, 1.0f));
    return normalize(_S3.xyz - frame_0.eye_0.xyz * vec3<f32>(_S3.w));
}

fn crest_0( t_0 : texture_2d<f32>,  uv_0 : vec2<f32>,  lod_0 : f32) -> f32
{
    const parts_0 : vec4<f32> = vec4<f32>(1.0f, 0.0f, 0.0f, 1.0f);
    var plain_0 : f32 = dot((textureSampleLevel((t_0), (tiled_0), (uv_0), (lod_0))), parts_0);
    if((lod_0 >= 1.0f))
    {
        return plain_0;
    }
    var width_0 : u32;
    var height_0 : u32;
    {var dim = textureDimensions((t_0));((width_0)) = dim.x;((height_0)) = dim.y;};
    var _S4 : vec2<f32> = vec2<f32>(f32(width_0));
    var _S5 : vec2<f32> = vec2<f32>(0.5f);
    var x_1 : vec2<f32> = uv_0 * _S4 - _S5;
    var f_0 : vec2<f32> = fract(x_1);
    var x_2 : vec2<f32> = x_1 - f_0;
    var _S6 : vec2<f32> = vec2<f32>(1.0f);
    var g_0 : vec2<f32> = _S6 - f_0;
    var _S7 : vec2<f32> = vec2<f32>(6.0f);
    var a_0 : vec2<f32> = g_0 * g_0 * g_0 / _S7;
    var b_0 : vec2<f32> = (vec2<f32>(4.0f) - vec2<f32>(3.0f) * f_0 * f_0 * (vec2<f32>(2.0f) - f_0)) / _S7;
    var d_0 : vec2<f32> = f_0 * f_0 * f_0 / _S7;
    var l_0 : vec2<f32> = a_0 + b_0;
    var r_0 : vec2<f32> = _S6 - a_0 - b_0 - d_0 + d_0;
    var lo_0 : vec2<f32> = (x_2 - _S5 + b_0 / l_0) / _S4;
    var hi_0 : vec2<f32> = (x_2 + vec2<f32>(1.5f) + d_0 / r_0) / _S4;
    var _S8 : f32 = l_0.x;
    var _S9 : f32 = r_0.x;
    return mix(l_0.y * (_S8 * dot((textureSampleLevel((t_0), (tiled_0), (lo_0), (0.0f))), parts_0) + _S9 * dot((textureSampleLevel((t_0), (tiled_0), (vec2<f32>(hi_0.x, lo_0.y)), (0.0f))), parts_0)) + r_0.y * (_S8 * dot((textureSampleLevel((t_0), (tiled_0), (vec2<f32>(lo_0.x, hi_0.y)), (0.0f))), parts_0) + _S9 * dot((textureSampleLevel((t_0), (tiled_0), (hi_0), (0.0f))), parts_0)), plain_0, saturate(lod_0));
}

fn waveHeight_0( q_0 : vec2<f32>,  lod_1 : vec2<f32>) -> f32
{
    return crest_0(swell_0, q_0 / vec2<f32>(water_0.tiles_0.x), lod_1.x) + crest_0(ripple_0, q_0 / vec2<f32>(water_0.tiles_0.y), lod_1.y);
}

fn freeboard_0( ray_0 : vec3<f32>) -> f32
{
    if(((frame_0.eye_0.y) > 1.2000000476837158f))
    {
        return 1.0f;
    }
    if(((frame_0.eye_0.y) < -1.2000000476837158f))
    {
        return -1.0f;
    }
    var p_1 : vec3<f32> = frame_0.eye_0.xyz + ray_0 * vec3<f32>(0.10999999940395355f);
    return p_1.y - waveHeight_0(p_1.xz, vec2<f32>(0.0f));
}

fn cameraForward_0() -> vec3<f32>
{
    return normalize(vec3<f32>(frame_0.camera_0.x_0.w, frame_0.camera_0.y_0.w, frame_0.camera_0.z_0.w));
}

fn rangeOf_0( invw_0 : f32,  ray_1 : vec3<f32>) -> f32
{
    var _S10 : f32;
    if((invw_0 < -0.00039999998989515007f))
    {
        _S10 = -1.0f / (invw_0 * dot(ray_1, cameraForward_0()));
    }
    else
    {
        _S10 = 400.0f;
    }
    return _S10;
}

fn phase_0( c_0 : f32,  g_1 : f32) -> f32
{
    var _S11 : f32 = g_1 * g_1;
    return (1.0f - _S11) / (12.566360473632812f * pow(max(1.0f + _S11 - 2.0f * g_1 * c_0, 9.9999997473787516e-05f), 1.5f));
}

fn causticLight_0( p_2 : vec3<f32>,  lod_2 : f32) -> vec3<f32>
{
    var _S12 : f32 = max(- p_2.y, 0.0f);
    var uv_1 : vec2<f32> = (p_2.xz + frame_0.sun_0.xz / vec2<f32>(frame_0.sun_0.y) * vec2<f32>(_S12)) / vec2<f32>(water_0.tiles_0.x);
    var slice_0 : f32;
    if((_S12 < 10.0f))
    {
        slice_0 = saturate((_S12 - 3.0f) / 7.0f);
    }
    else
    {
        slice_0 = 1.0f + saturate((_S12 - 10.0f) / 20.0f);
    }
    var a_1 : f32 = floor(slice_0);
    var _S13 : f32 = lod_2 + 2.5999999046325684f * saturate((_S12 - 14.0f) / 45.0f);
    var _S14 : vec3<f32> = vec3<f32>(uv_1, a_1);
    var _S15 : vec3<f32> = vec3<f32>(uv_1, min(a_1 + 1.0f, 2.0f));
    return mix(vec3<f32>(1.0f), mix((textureSampleLevel((caustics_0), (tiled_0), ((_S14)).xy, i32(((_S14)).z), (_S13))).xyz, (textureSampleLevel((caustics_0), (tiled_0), ((_S15)).xy, i32(((_S15)).z), (_S13))).xyz, vec3<f32>((slice_0 - a_1))), vec3<f32>((water_0.air_0.w * smoothstep(0.0f, 1.2000000476837158f, _S12))));
}

fn filteredVisibility_0( p_3 : vec3<f32>) -> f32
{
    var _S16 : Transform_std140_0 = frame_0.light_0;
    var _S17 : vec4<f32> = Transform_apply_0(&(_S16), vec4<f32>(p_3, 1.0f));
    var _S18 : vec2<f32> = _S17.xy;
    var _S19 : bool;
    if((any((((abs(_S18)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S19 = true;
    }
    else
    {
        _S19 = ((_S17.z) <= 0.0f);
    }
    if(_S19)
    {
        _S19 = true;
    }
    else
    {
        _S19 = ((_S17.z) >= 1.0f);
    }
    if(_S19)
    {
        return 1.0f;
    }
    var w_1 : u32;
    var h_0 : u32;
    {var dim = textureDimensions((depthMap_0));((w_1)) = dim.x;((h_0)) = dim.y;};
    var size_0 : vec2<f32> = vec2<f32>(f32(w_1), f32(h_0));
    var _S20 : vec2<f32> = vec2<f32>(0.5f);
    var texel_0 : vec2<f32> = (_S18 * vec2<f32>(0.5f, -0.5f) + _S20) * size_0 - _S20;
    var f_1 : vec2<f32> = fract(texel_0);
    var left_0 : vec2<f32> = vec2<f32>(2.0f) - f_1;
    var _S21 : vec2<f32> = vec2<f32>(1.0f);
    var right_0 : vec2<f32> = _S21 + f_1;
    var centre_0 : vec2<f32> = floor(texel_0) + _S20;
    var lo_1 : vec2<f32> = (centre_0 - _S21 + _S21 / left_0) / size_0;
    var hi_1 : vec2<f32> = (centre_0 + _S21 + f_1 / right_0) / size_0;
    var z_2 : f32 = _S17.z - 0.00023000000510364771f;
    var _S22 : f32 = left_0.x;
    var _S23 : f32 = right_0.x;
    return ((_S22 * (textureSampleCompareLevel((depthMap_0), (comparison_0), (lo_1), (z_2))) + _S23 * (textureSampleCompareLevel((depthMap_0), (comparison_0), (vec2<f32>(hi_1.x, lo_1.y)), (z_2)))) * left_0.y + (_S22 * (textureSampleCompareLevel((depthMap_0), (comparison_0), (vec2<f32>(lo_1.x, hi_1.y)), (z_2))) + _S23 * (textureSampleCompareLevel((depthMap_0), (comparison_0), (hi_1), (z_2)))) * right_0.y) / 9.0f;
}

fn visibility_0( p_4 : vec3<f32>,  n_0 : vec3<f32>) -> f32
{
    var _S24 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S25 : f32 = dot(n_0, frame_0.sun_0.xyz);
    var _S26 : bool;
    if(_S24)
    {
        _S26 = (_S25 < 0.0f);
    }
    else
    {
        _S26 = false;
    }
    var _S27 : vec3<f32>;
    if(_S26)
    {
        _S27 = - n_0;
    }
    else
    {
        _S27 = n_0;
    }
    var _S28 : Transform_std140_0 = frame_0.light_0;
    var _S29 : vec4<f32> = Transform_apply_0(&(_S28), vec4<f32>(p_4 + vec3<f32>(0.018999999389052391f) * _S27, 1.0f));
    var _S30 : vec2<f32> = _S29.xy;
    var _S31 : vec2<f32> = _S30 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S30)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S26 = true;
    }
    else
    {
        _S26 = ((_S29.z) <= 0.0f);
    }
    if(_S26)
    {
        _S26 = true;
    }
    else
    {
        _S26 = ((_S29.z) >= 1.0f);
    }
    if(_S26)
    {
        return 1.0f;
    }
    var _S32 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S24)
    {
        var _S33 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S34 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S27, _S33), - dot(_S27, _S34)) / vec2<f32>(dot(_S33, _S33), dot(_S34, _S34)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S25))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S32;
    }
    var _S35 : f32 = _S29.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S31), (_S35 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn sunAt_0( y_1 : f32) -> vec3<f32>
{
    return water_0.sunlight_0.xyz * exp(vec3<f32>(min(y_1 - water_0.attenuation_0.w, 0.0f)) * water_0.attenuation_0.xyz / vec3<f32>(frame_0.sun_0.y) * vec3<f32>(0.80000001192092896f));
}

fn integrateShafts_0( s_1 : ScreenPoint_0,  paired_0 : bool) -> vec4<f32>
{
    var _S36 : vec2<i32> = vec2<i32>(s_1.clip_0.xy);
    var _S37 : vec3<i32> = vec3<i32>(_S36 * vec2<i32>(i32(2)) + ((_S36 & (vec2<i32>(i32(1))))), i32(0));
    var invw_1 : f32 = (textureLoad((lit_0), ((_S37)).xy, ((_S37)).z)).w;
    var ray_2 : vec3<f32> = viewRay_0(s_1.ndc_0);
    if(((freeboard_0(ray_2)) > 0.0099999997764825821f))
    {
        return vec4<f32>(0.0f, 0.0f, 0.0f, invw_1);
    }
    var range_0 : f32 = rangeOf_0(invw_1, ray_2);
    var _S38 : vec3<f32> = vec3<f32>(0.0f);
    var _S39 : f32 = ray_2.y;
    var range_1 : f32;
    if((_S39 > 0.0010000000474974513f))
    {
        range_1 = min(range_0, max(0.40000000596046448f - frame_0.eye_0.y, 0.0f) / _S39);
    }
    else
    {
        range_1 = range_0;
    }
    var day_0 : f32 = water_0.clock_0.w;
    var sum_0 : vec3<f32>;
    if((day_0 > 0.0010000000474974513f))
    {
        var m_0 : vec2<i32> = (_S36 & (vec2<i32>(i32(3))));
        var _S40 : i32 = m_0.y;
        var _S41 : i32 = ((m_0.x) ^ (_S40));
        var _S42 : f32 = (f32(((_S41 & (i32(1)))) * i32(8) + ((_S40 & (i32(1)))) * i32(4) + ((((_S41 >> (u32(1)))) & (i32(1)))) * i32(2) + ((((_S40 >> (u32(1)))) & (i32(1))))) + 0.5f) / 16.0f;
        var _S43 : f32 = min(range_1, 85.0f);
        var cosine_0 : f32 = dot(ray_2, - frame_0.sun_0.xyz) * -1.0f;
        var lobe_0 : f32 = 0.60000002384185791f * phase_0(cosine_0, water_0.sunlight_0.w) + 0.2800000011920929f * phase_0(cosine_0, 0.41999998688697815f) + 0.0095520000904798508f;
        var i_0 : i32 = i32(0);
        sum_0 = _S38;
        loop
        {
            if((i_0 < i32(40)))
            {
            }
            else
            {
                break;
            }
            var u_0 : f32 = (f32(i_0) + _S42) / 40.0f;
            var t_1 : f32 = _S43 * u_0 * (0.2800000011920929f + 0.72000002861022949f * u_0);
            var width_1 : f32 = _S43 * (0.2800000011920929f + 1.440000057220459f * u_0) / 40.0f;
            var _S44 : vec3<f32> = vec3<f32>(t_1);
            var p_5 : vec3<f32> = frame_0.eye_0.xyz + ray_2 * _S44;
            var _S45 : f32 = p_5.y;
            if((_S45 > 0.30000001192092896f))
            {
                break;
            }
            var _S46 : vec3<f32> = max(mix(vec3<f32>(1.0f), causticLight_0(p_5, clamp(log2(max(t_1 * frame_0.motion_0.w * 2.4000000953674316f, width_1 * 0.10000000149011612f) * 1024.0f / water_0.tiles_0.x), 0.0f, 6.0f)), vec3<f32>(1.6499999761581421f)), _S38);
            var shade_0 : f32;
            if(paired_0)
            {
                shade_0 = filteredVisibility_0(p_5);
            }
            else
            {
                shade_0 = visibility_0(p_5, _S38);
            }
            var sum_1 : vec3<f32> = sum_0 + sunAt_0(_S45) * _S46 * vec3<f32>(shade_0) * exp(- water_0.extinction_0.xyz * _S44) * vec3<f32>(width_1);
            i_0 = i_0 + i32(1);
            sum_0 = sum_1;
        }
        sum_0 = sum_0 * (vec3<f32>(lobe_0) * water_0.scattering_0.xyz * vec3<f32>(3.0999999046325684f) * vec3<f32>(day_0));
    }
    else
    {
        sum_0 = _S38;
    }
    var i_1 : u32 = u32(0);
    var glow_1 : vec3<f32> = _S38;
    loop
    {
        if((i_1 < u32(water_0.focus_0.z)))
        {
        }
        else
        {
            break;
        }
        var d_1 : vec3<f32> = water_0.lamps_0.data_0[i_1].at_0.xyz - frame_0.eye_0.xyz;
        var along_0 : f32 = dot(d_1, ray_2);
        var _S47 : f32 = water_0.lamps_0.data_0[i_1].at_0.w;
        var h_1 : f32 = sqrt(max(dot(d_1, d_1) - along_0 * along_0, 0.0f) + _S47 * _S47);
        var glow_2 : vec3<f32> = glow_1 + water_0.lamps_0.data_0[i_1].glow_0.xyz * vec3<f32>(((atan((range_1 - along_0) / h_1) + atan(along_0 / h_1)) / h_1)) * exp(- water_0.extinction_0.xyz * vec3<f32>(0.40000000596046448f, 0.89999997615814209f, 1.0f) * vec3<f32>(length(d_1)));
        i_1 = i_1 + u32(1);
        glow_1 = glow_2;
    }
    return vec4<f32>(sum_0 + glow_1 * water_0.scattering_0.xyz, invw_1);
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn gather( _S48 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S49 : ScreenPoint_0 = ScreenPoint_0( clip_1, _S48.ndc_2 );
    var _S50 : pixelOutput_0 = pixelOutput_0( integrateShafts_0(_S49, false) );
    return _S50;
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn gatherPaired( _S51 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S52 : ScreenPoint_0 = ScreenPoint_0( clip_2, _S51.ndc_3 );
    var _S53 : pixelOutput_1 = pixelOutput_1( integrateShafts_0(_S52, true) );
    return _S53;
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn settle( _S54 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S55 : vec2<i32> = vec2<i32>(clip_3.xy);
    var _S56 : vec3<i32> = vec3<i32>(_S55, i32(0));
    var mid_0 : vec4<f32> = (textureLoad((lit_0), ((_S56)).xy, ((_S56)).z));
    var width_2 : u32;
    var height_1 : u32;
    {var dim = textureDimensions((lit_0));((width_2)) = dim.x;((height_1)) = dim.y;};
    var _S57 : vec2<i32> = vec2<i32>(i32(width_2), i32(height_1)) - vec2<i32>(i32(1));
    var _S58 : vec3<f32> = vec3<f32>(0.0f);
    var j_0 : i32 = i32(-2);
    var sum_2 : vec3<f32> = _S58;
    var weight_0 : f32 = 0.0f;
    loop
    {
        if((j_0 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var i_2 : i32 = i32(-2);
        loop
        {
            if((i_2 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var _S59 : vec3<i32> = vec3<i32>(clamp(_S55 + vec2<i32>(i_2, j_0), vec2<i32>(i32(0)), _S57), i32(0));
            var tap_0 : vec4<f32> = (textureLoad((lit_0), ((_S59)).xy, ((_S59)).z));
            var _S60 : f32 = tap_0.w;
            var _S61 : f32 = mid_0.w;
            var w_2 : f32 = 1.0f - smoothstep(0.10000000149011612f, 0.44999998807907104f, abs(_S60 - _S61) / max(max(- _S60, - _S61), 0.012000000104308128f));
            var sum_3 : vec3<f32> = sum_2 + tap_0.xyz * vec3<f32>(w_2);
            var weight_1 : f32 = weight_0 + w_2;
            i_2 = i_2 + i32(1);
            sum_2 = sum_3;
            weight_0 = weight_1;
        }
        j_0 = j_0 + i32(1);
    }
    if((weight_0 > 0.0f))
    {
        sum_2 = sum_2 / vec3<f32>(weight_0);
    }
    else
    {
        sum_2 = mid_0.xyz;
    }
    var _S62 : pixelOutput_2 = pixelOutput_2( vec4<f32>(sum_2, mid_0.w) );
    return _S62;
}

fn soften3_0( c_1 : vec3<f32>) -> vec3<f32>
{
    return mix(vec3<f32>(dot(c_1, vec3<f32>(0.3333333432674408f))), c_1, vec3<f32>(0.2199999988079071f));
}

fn submergedField_0( ray_3 : vec3<f32>) -> vec3<f32>
{
    var up_0 : f32 = 0.5f + 0.5f * ray_3.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_0 * up_0 * up_0)));
}

fn downwelling_0( y_2 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_2 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn steep_0( scene_0 : vec4<f32>,  ray_4 : vec3<f32>) -> vec3<f32>
{
    var _S63 : f32 = scene_0.w;
    var range_2 : f32 = rangeOf_0(_S63, ray_4);
    var _S64 : bool;
    if((_S63 > -0.00039999998989515007f))
    {
        _S64 = ((ray_4.y) > 0.0010000000474974513f);
    }
    else
    {
        _S64 = false;
    }
    var range_3 : f32;
    if(_S64)
    {
        range_3 = min(range_2, max(- frame_0.eye_0.y, 0.019999999552965164f) / ray_4.y);
    }
    else
    {
        range_3 = range_2;
    }
    var color_0 : vec3<f32> = scene_0.xyz;
    var p_6 : vec3<f32> = frame_0.eye_0.xyz + ray_4 * vec3<f32>(range_3);
    if((_S63 < -0.00039999998989515007f))
    {
        _S64 = ((p_6.y) < -0.89999997615814209f);
    }
    else
    {
        _S64 = false;
    }
    if(_S64)
    {
        _S64 = ((water_0.clock_0.w) > 0.0010000000474974513f);
    }
    else
    {
        _S64 = false;
    }
    var color_1 : vec3<f32>;
    if(_S64)
    {
        color_1 = color_0 * mix(vec3<f32>(1.0f), soften3_0(causticLight_0(p_6, max(0.0f, log2(range_3 * frame_0.motion_0.w * 2.0f * 1024.0f / water_0.tiles_0.x)))), vec3<f32>((0.62000000476837158f * saturate((- p_6.y - 0.89999997615814209f) * 0.69999998807907104f) * water_0.clock_0.w)));
    }
    else
    {
        color_1 = color_0;
    }
    var rate_0 : vec3<f32> = water_0.extinction_0.xyz - vec3<f32>(0.89999997615814209f) * water_0.attenuation_0.xyz * vec3<f32>(ray_4.y);
    return color_1 * exp(- water_0.extinction_0.xyz * vec3<f32>(range_3)) + submergedField_0(ray_4) * downwelling_0(frame_0.eye_0.y, water_0.attenuation_0) * water_0.ambient_0.xyz * water_0.extinction_0.xyz * (vec3<f32>(1.0f) - exp(- rate_0 * vec3<f32>(range_3))) / rate_0;
}

fn beams_0( pixel_0 : vec2<f32>,  a_2 : f32) -> vec3<f32>
{
    var width_3 : u32;
    var height_2 : u32;
    {var dim = textureDimensions((shafts_0));((width_3)) = dim.x;((height_2)) = dim.y;};
    var _S65 : vec2<i32> = vec2<i32>(i32(width_3), i32(height_2)) - vec2<i32>(i32(1));
    var _S66 : vec2<f32> = vec2<f32>(0.5f);
    var at_1 : vec2<f32> = (pixel_0 + _S66) * _S66 - _S66;
    var _S67 : vec2<i32> = vec2<i32>(floor(at_1));
    var _S68 : vec2<f32> = fract(at_1);
    var _S69 : vec3<f32> = vec3<f32>(0.0f);
    var k_0 : i32 = i32(0);
    var sum_4 : vec3<f32> = _S69;
    var weight_2 : f32 = 0.0f;
    loop
    {
        if((k_0 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var o_0 : vec2<i32> = vec2<i32>((k_0 & (i32(1))), (k_0 >> (u32(1))));
        var _S70 : vec3<i32> = vec3<i32>(clamp(_S67 + o_0, vec2<i32>(i32(0)), _S65), i32(0));
        var tap_1 : vec4<f32> = (textureLoad((shafts_0), ((_S70)).xy, ((_S70)).z));
        var b_1 : vec2<f32> = mix(vec2<f32>(1.0f) - _S68, _S68, vec2<f32>(o_0));
        var _S71 : f32 = tap_1.w;
        var w_3 : f32 = (b_1.x * b_1.y + 0.0020000000949949026f) * (1.0199999809265137f - smoothstep(0.079999998211860657f, 0.5f, abs(_S71 - a_2) / max(max(- _S71, - a_2), 0.012000000104308128f)));
        var sum_5 : vec3<f32> = sum_4 + tap_1.xyz * vec3<f32>(w_3);
        var weight_3 : f32 = weight_2 + w_3;
        k_0 = k_0 + i32(1);
        sum_4 = sum_5;
        weight_2 = weight_3;
    }
    return sum_4 / vec3<f32>(weight_2);
}

fn parted_0( pixel_1 : vec2<i32>,  scene_1 : vec4<f32>,  ray_5 : vec3<f32>) -> vec3<f32>
{
    var front_0 : vec4<f32> = scene_1;
    var back_0 : vec4<f32> = scene_1;
    var k_1 : i32 = i32(0);
    loop
    {
        if((k_1 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S72 : vec3<i32> = vec3<i32>(pixel_1 + AROUND_0[k_1], i32(0));
        var tap_2 : vec4<f32> = (textureLoad((lit_0), ((_S72)).xy, ((_S72)).z));
        var _S73 : f32 = tap_2.w;
        if((_S73 < (front_0.w)))
        {
            front_0 = tap_2;
        }
        if((_S73 > (back_0.w)))
        {
            back_0 = tap_2;
        }
        k_1 = k_1 + i32(1);
    }
    var _S74 : f32 = back_0.w;
    var _S75 : f32 = front_0.w;
    var gap_0 : f32 = _S74 - _S75;
    var _S76 : f32 = scene_1.w;
    var cover_0 : f32 = saturate((_S74 - _S76) / max(gap_0, 9.99999997475242708e-07f));
    var _S77 : bool;
    if((gap_0 > (-0.11999999731779099f * _S75)))
    {
        _S77 = (cover_0 > 0.019999999552965164f);
    }
    else
    {
        _S77 = false;
    }
    if(_S77)
    {
        _S77 = (cover_0 < 0.98000001907348633f);
    }
    else
    {
        _S77 = false;
    }
    if(_S77)
    {
        var _S78 : vec2<f32> = vec2<f32>(pixel_1);
        return mix(steep_0(back_0, ray_5) + beams_0(_S78, _S74), steep_0(front_0, ray_5) + beams_0(_S78, _S75), vec3<f32>(cover_0));
    }
    return steep_0(scene_1, ray_5) + beams_0(vec2<f32>(pixel_1), _S76);
}

fn skyUV_0( r_1 : vec3<f32>) -> vec2<f32>
{
    var _S79 : f32 = r_1.x;
    var _S80 : f32 = r_1.z;
    var p_7 : vec2<f32> = vec2<f32>(_S79, _S80) / vec2<f32>((abs(_S79) + max(abs(r_1.y), 0.00050000002374872565f) + abs(_S80)));
    var _S81 : f32 = p_7.x;
    var _S82 : f32 = p_7.y;
    var _S83 : vec2<f32> = vec2<f32>(0.5f);
    return vec2<f32>(_S81 + _S82, _S81 - _S82) * _S83 + _S83;
}

fn airRadiance_0( r_2 : vec3<f32>,  lod_3 : f32) -> vec3<f32>
{
    return (textureSampleLevel((heavens_0), (clamped_0), (skyUV_0(r_2)), (lod_3))).xyz;
}

struct pixelOutput_3
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) ndc_5 : vec2<f32>,
};

@fragment
fn immerse( _S84 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S85 : vec2<i32> = vec2<i32>(clip_4.xy);
    var ray_6 : vec3<f32> = viewRay_0(_S84.ndc_5);
    var board_0 : f32 = freeboard_0(ray_6);
    var _S86 : vec3<i32> = vec3<i32>(_S85, i32(0));
    var scene_2 : vec4<f32> = (textureLoad((lit_0), ((_S86)).xy, ((_S86)).z));
    if(((abs(board_0)) >= 0.05000000074505806f))
    {
        var _S87 : vec4<f32>;
        if((board_0 > 0.0f))
        {
            _S87 = scene_2;
        }
        else
        {
            _S87 = vec4<f32>(parted_0(_S85, scene_2, ray_6), scene_2.w);
        }
        var _S88 : pixelOutput_3 = pixelOutput_3( _S87 );
        return _S88;
    }
    var w_4 : f32 = (fwidth((board_0))) + 0.00039999998989515007f;
    var wet_0 : f32 = smoothstep(w_4, - w_4, board_0);
    var line_0 : f32 = exp(- pow(abs(board_0 + 0.0035000001080334187f) / (0.0074999998323619366f + w_4), 2.0f));
    var width_4 : u32;
    var height_3 : u32;
    {var dim = textureDimensions((lit_0));((width_4)) = dim.x;((height_3)) = dim.y;};
    var at_2 : vec2<f32> = vec2<f32>(_S85) - vec2<f32>(0.0f, line_0 * 0.054999999701976776f * f32((i32(sign((board_0))))) * f32(height_3));
    var _S89 : vec2<i32> = vec2<i32>(floor(at_2));
    var _S90 : vec2<i32> = vec2<i32>(i32(width_4), i32(height_3)) - vec2<i32>(i32(1));
    var _S91 : vec2<f32> = fract(at_2);
    var _S92 : vec3<f32> = vec3<f32>(0.0f);
    var k_2 : i32 = i32(0);
    var dry_0 : vec3<f32> = _S92;
    var color_2 : vec3<f32> = _S92;
    loop
    {
        if((k_2 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var o_1 : vec2<i32> = vec2<i32>((k_2 & (i32(1))), (k_2 >> (u32(1))));
        var q_1 : vec2<i32> = clamp(_S89 + o_1, vec2<i32>(i32(0)), _S90);
        var b_2 : vec2<f32> = mix(vec2<f32>(1.0f) - _S91, _S91, vec2<f32>(o_1));
        var _S93 : vec3<i32> = vec3<i32>(q_1, i32(0));
        var tap_3 : vec4<f32> = (textureLoad((lit_0), ((_S93)).xy, ((_S93)).z));
        var _S94 : f32 = b_2.x * b_2.y;
        var _S95 : vec3<f32> = vec3<f32>(_S94);
        var dry_1 : vec3<f32> = dry_0 + _S95 * tap_3.xyz;
        var _S96 : bool;
        if((wet_0 > 0.0f))
        {
            _S96 = (_S94 > 0.0f);
        }
        else
        {
            _S96 = false;
        }
        if(_S96)
        {
            color_2 = color_2 + _S95 * parted_0(q_1, tap_3, ray_6);
        }
        k_2 = k_2 + i32(1);
        dry_0 = dry_1;
    }
    var _S97 : pixelOutput_3 = pixelOutput_3( vec4<f32>(mix(dry_0 * vec3<f32>((1.0f - 0.5f * line_0)) + vec3<f32>((line_0 * line_0 * 0.30000001192092896f)) * airRadiance_0(vec3<f32>(ray_6.x, 0.34999999403953552f, ray_6.z), 3.0f), color_2 * vec3<f32>((1.0f - 0.60000002384185791f * line_0)), vec3<f32>(wet_0)), scene_2.w) );
    return _S97;
}
