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

@binding(0) @group(2) var lit_0 : texture_2d<f32>;

@binding(3) @group(2) var depths_0 : texture_depth_multisampled_2d;

@binding(3) @group(1) var caustics_0 : texture_2d_array<f32>;

@binding(1) @group(2) var shafts_0 : texture_2d<f32>;

@binding(2) @group(2) var radiance_0 : texture_multisampled_2d<f32>;

@binding(4) @group(1) var heavens_0 : texture_2d<f32>;

@binding(6) @group(1) var clamped_0 : sampler;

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

fn clearDepth_0() -> f32
{
    return step(0.0f, - frame_0.inverseCamera_0.z_0.w);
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

fn causticLight_0( p_2 : vec3<f32>,  lod_2 : f32) -> vec3<f32>
{
    var _S11 : f32 = max(- p_2.y, 0.0f);
    var uv_1 : vec2<f32> = (p_2.xz + frame_0.sun_0.xz / vec2<f32>(frame_0.sun_0.y) * vec2<f32>(_S11)) / vec2<f32>(water_0.tiles_0.x);
    var slice_0 : f32;
    if((_S11 < 10.0f))
    {
        slice_0 = saturate((_S11 - 3.0f) / 7.0f);
    }
    else
    {
        slice_0 = 1.0f + saturate((_S11 - 10.0f) / 20.0f);
    }
    var a_1 : f32 = floor(slice_0);
    var _S12 : f32 = lod_2 + 2.5999999046325684f * saturate((_S11 - 14.0f) / 45.0f);
    var _S13 : vec3<f32> = vec3<f32>(uv_1, a_1);
    var _S14 : vec3<f32> = vec3<f32>(uv_1, min(a_1 + 1.0f, 2.0f));
    return mix(vec3<f32>(1.0f), mix((textureSampleLevel((caustics_0), (tiled_0), ((_S13)).xy, i32(((_S13)).z), (_S12))).xyz, (textureSampleLevel((caustics_0), (tiled_0), ((_S14)).xy, i32(((_S14)).z), (_S12))).xyz, vec3<f32>((slice_0 - a_1))), vec3<f32>((water_0.air_0.w * smoothstep(0.0f, 1.2000000476837158f, _S11))));
}

fn soften3_0( c_0 : vec3<f32>) -> vec3<f32>
{
    return mix(vec3<f32>(dot(c_0, vec3<f32>(0.3333333432674408f))), c_0, vec3<f32>(0.2199999988079071f));
}

fn submergedField_0( ray_2 : vec3<f32>) -> vec3<f32>
{
    var up_0 : f32 = 0.5f + 0.5f * ray_2.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_0 * up_0 * up_0)));
}

fn downwelling_0( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn steep_0( scene_0 : vec4<f32>,  ray_3 : vec3<f32>) -> vec3<f32>
{
    var _S15 : f32 = scene_0.w;
    var range_0 : f32 = rangeOf_0(_S15, ray_3);
    var _S16 : bool;
    if((_S15 > -0.00039999998989515007f))
    {
        _S16 = ((ray_3.y) > 0.0010000000474974513f);
    }
    else
    {
        _S16 = false;
    }
    var range_1 : f32;
    if(_S16)
    {
        range_1 = min(range_0, max(- frame_0.eye_0.y, 0.019999999552965164f) / ray_3.y);
    }
    else
    {
        range_1 = range_0;
    }
    var color_0 : vec3<f32> = scene_0.xyz;
    var p_3 : vec3<f32> = frame_0.eye_0.xyz + ray_3 * vec3<f32>(range_1);
    if((_S15 < -0.00039999998989515007f))
    {
        _S16 = ((p_3.y) < -0.89999997615814209f);
    }
    else
    {
        _S16 = false;
    }
    if(_S16)
    {
        _S16 = ((water_0.clock_0.w) > 0.0010000000474974513f);
    }
    else
    {
        _S16 = false;
    }
    var color_1 : vec3<f32>;
    if(_S16)
    {
        color_1 = color_0 * mix(vec3<f32>(1.0f), soften3_0(causticLight_0(p_3, max(0.0f, log2(range_1 * frame_0.motion_0.w * 2.0f * 1024.0f / water_0.tiles_0.x)))), vec3<f32>((0.62000000476837158f * saturate((- p_3.y - 0.89999997615814209f) * 0.69999998807907104f) * water_0.clock_0.w)));
    }
    else
    {
        color_1 = color_0;
    }
    var rate_0 : vec3<f32> = water_0.extinction_0.xyz - vec3<f32>(0.89999997615814209f) * water_0.attenuation_0.xyz * vec3<f32>(ray_3.y);
    return color_1 * exp(- water_0.extinction_0.xyz * vec3<f32>(range_1)) + submergedField_0(ray_3) * downwelling_0(frame_0.eye_0.y, water_0.attenuation_0) * water_0.ambient_0.xyz * water_0.extinction_0.xyz * (vec3<f32>(1.0f) - exp(- rate_0 * vec3<f32>(range_1))) / rate_0;
}

fn beams_0( pixel_0 : vec2<f32>,  a_2 : f32) -> vec3<f32>
{
    var width_1 : u32;
    var height_1 : u32;
    {var dim = textureDimensions((shafts_0));((width_1)) = dim.x;((height_1)) = dim.y;};
    var _S17 : vec2<i32> = vec2<i32>(i32(width_1), i32(height_1)) - vec2<i32>(i32(1));
    var _S18 : vec2<f32> = vec2<f32>(0.5f);
    var at_1 : vec2<f32> = (pixel_0 + _S18) * _S18 - _S18;
    var _S19 : vec2<i32> = vec2<i32>(floor(at_1));
    var _S20 : vec2<f32> = fract(at_1);
    var _S21 : vec3<f32> = vec3<f32>(0.0f);
    var k_0 : i32 = i32(0);
    var sum_0 : vec3<f32> = _S21;
    var weight_0 : f32 = 0.0f;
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
        var _S22 : vec3<i32> = vec3<i32>(clamp(_S19 + o_0, vec2<i32>(i32(0)), _S17), i32(0));
        var tap_0 : vec4<f32> = (textureLoad((shafts_0), ((_S22)).xy, ((_S22)).z));
        var b_1 : vec2<f32> = mix(vec2<f32>(1.0f) - _S20, _S20, vec2<f32>(o_0));
        var _S23 : f32 = tap_0.w;
        var w_1 : f32 = (b_1.x * b_1.y + 0.0020000000949949026f) * (1.0199999809265137f - smoothstep(0.079999998211860657f, 0.5f, abs(_S23 - a_2) / max(max(- _S23, - a_2), 0.012000000104308128f)));
        var sum_1 : vec3<f32> = sum_0 + tap_0.xyz * vec3<f32>(w_1);
        var weight_1 : f32 = weight_0 + w_1;
        k_0 = k_0 + i32(1);
        sum_0 = sum_1;
        weight_0 = weight_1;
    }
    return sum_0 / vec3<f32>(weight_0);
}

fn parted_0( pixel_1 : vec2<i32>,  scene_1 : vec4<f32>,  ray_4 : vec3<f32>) -> vec3<f32>
{
    var _S24 : vec2<f32> = vec2<f32>(pixel_1);
    var _S25 : vec2<f32> = (_S24 + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f);
    var nearW_0 : f32 = 0.0f;
    var farW_0 : f32 = 1.0e+06f;
    var i_0 : i32 = i32(0);
    loop
    {
        if((i_0 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var z_2 : f32 = (textureLoad((depths_0), (pixel_1), (i_0)));
        var invW_0 : f32;
        if(z_2 == (clearDepth_0()))
        {
            invW_0 = 0.0f;
        }
        else
        {
            var _S26 : Transform_std140_0 = frame_0.inverseCamera_0;
            var _S27 : vec4<f32> = Transform_apply_0(&(_S26), vec4<f32>(_S25, z_2, 1.0f));
            invW_0 = _S27.w;
        }
        var _S28 : f32 = max(nearW_0, invW_0);
        var _S29 : f32 = min(farW_0, invW_0);
        var _S30 : i32 = i_0 + i32(1);
        nearW_0 = _S28;
        farW_0 = _S29;
        i_0 = _S30;
    }
    if(((nearW_0 - farW_0) <= (0.11999999731779099f * nearW_0)))
    {
        return steep_0(scene_1, ray_4) + beams_0(_S24, scene_1.w);
    }
    var _S31 : vec3<f32> = vec3<f32>(0.0f);
    var j_0 : i32 = i32(0);
    var sum_2 : vec3<f32> = _S31;
    loop
    {
        if((j_0 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var sampleColor_0 : vec4<f32> = (textureLoad((radiance_0), (pixel_1), (j_0)));
        var sum_3 : vec3<f32> = sum_2 + (steep_0(sampleColor_0, ray_4) + beams_0(_S24, sampleColor_0.w));
        j_0 = j_0 + i32(1);
        sum_2 = sum_3;
    }
    return sum_2 * vec3<f32>(0.25f);
}

fn skyUV_0( r_1 : vec3<f32>) -> vec2<f32>
{
    var _S32 : f32 = r_1.x;
    var _S33 : f32 = r_1.z;
    var p_4 : vec2<f32> = vec2<f32>(_S32, _S33) / vec2<f32>((abs(_S32) + max(abs(r_1.y), 0.00050000002374872565f) + abs(_S33)));
    var _S34 : f32 = p_4.x;
    var _S35 : f32 = p_4.y;
    var _S36 : vec2<f32> = vec2<f32>(0.5f);
    return vec2<f32>(_S34 + _S35, _S34 - _S35) * _S36 + _S36;
}

fn airRadiance_0( r_2 : vec3<f32>,  lod_3 : f32) -> vec3<f32>
{
    return (textureSampleLevel((heavens_0), (clamped_0), (skyUV_0(r_2)), (lod_3))).xyz;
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
fn immerse( _S37 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S38 : vec2<i32> = vec2<i32>(clip_1.xy);
    var ray_5 : vec3<f32> = viewRay_0(_S37.ndc_2);
    var board_0 : f32 = freeboard_0(ray_5);
    var _S39 : vec3<i32> = vec3<i32>(_S38, i32(0));
    var scene_2 : vec4<f32> = (textureLoad((lit_0), ((_S39)).xy, ((_S39)).z));
    if(((abs(board_0)) >= 0.05000000074505806f))
    {
        var _S40 : vec4<f32>;
        if((board_0 > 0.0f))
        {
            _S40 = scene_2;
        }
        else
        {
            _S40 = vec4<f32>(parted_0(_S38, scene_2, ray_5), scene_2.w);
        }
        var _S41 : pixelOutput_0 = pixelOutput_0( _S40 );
        return _S41;
    }
    var w_2 : f32 = (fwidth((board_0))) + 0.00039999998989515007f;
    var wet_0 : f32 = smoothstep(w_2, - w_2, board_0);
    var line_0 : f32 = exp(- pow(abs(board_0 + 0.0035000001080334187f) / (0.0074999998323619366f + w_2), 2.0f));
    var width_2 : u32;
    var height_2 : u32;
    {var dim = textureDimensions((lit_0));((width_2)) = dim.x;((height_2)) = dim.y;};
    var at_2 : vec2<f32> = vec2<f32>(_S38) - vec2<f32>(0.0f, line_0 * 0.054999999701976776f * f32((i32(sign((board_0))))) * f32(height_2));
    var _S42 : vec2<i32> = vec2<i32>(floor(at_2));
    var _S43 : vec2<i32> = vec2<i32>(i32(width_2), i32(height_2)) - vec2<i32>(i32(1));
    var _S44 : vec2<f32> = fract(at_2);
    var _S45 : vec3<f32> = vec3<f32>(0.0f);
    var k_1 : i32 = i32(0);
    var dry_0 : vec3<f32> = _S45;
    var color_2 : vec3<f32> = _S45;
    loop
    {
        if((k_1 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var o_1 : vec2<i32> = vec2<i32>((k_1 & (i32(1))), (k_1 >> (u32(1))));
        var q_1 : vec2<i32> = clamp(_S42 + o_1, vec2<i32>(i32(0)), _S43);
        var b_2 : vec2<f32> = mix(vec2<f32>(1.0f) - _S44, _S44, vec2<f32>(o_1));
        var _S46 : vec3<i32> = vec3<i32>(q_1, i32(0));
        var tap_1 : vec4<f32> = (textureLoad((lit_0), ((_S46)).xy, ((_S46)).z));
        var _S47 : f32 = b_2.x * b_2.y;
        var _S48 : vec3<f32> = vec3<f32>(_S47);
        var dry_1 : vec3<f32> = dry_0 + _S48 * tap_1.xyz;
        var _S49 : bool;
        if((wet_0 > 0.0f))
        {
            _S49 = (_S47 > 0.0f);
        }
        else
        {
            _S49 = false;
        }
        if(_S49)
        {
            color_2 = color_2 + _S48 * parted_0(q_1, tap_1, ray_5);
        }
        k_1 = k_1 + i32(1);
        dry_0 = dry_1;
    }
    var _S50 : pixelOutput_0 = pixelOutput_0( vec4<f32>(mix(dry_0 * vec3<f32>((1.0f - 0.5f * line_0)) + vec3<f32>((line_0 * line_0 * 0.30000001192092896f)) * airRadiance_0(vec3<f32>(ray_5.x, 0.34999999403953552f, ray_5.z), 3.0f), color_2 * vec3<f32>((1.0f - 0.60000002384185791f * line_0)), vec3<f32>(wet_0)), scene_2.w) );
    return _S50;
}
