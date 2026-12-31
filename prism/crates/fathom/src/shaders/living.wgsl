@binding(0) @group(2) var behind_0 : texture_2d<f32>;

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
@binding(3) @group(1) var caustics_0 : texture_2d_array<f32>;

@binding(5) @group(1) var tiled_0 : sampler;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

@binding(1) @group(1) var swell_0 : texture_2d<f32>;

@binding(2) @group(1) var ripple_0 : texture_2d<f32>;

@binding(4) @group(1) var heavens_0 : texture_2d<f32>;

@binding(6) @group(1) var clamped_0 : sampler;

struct Medusa_std430_0
{
    @align(16) at_1 : vec4<f32>,
    @align(16) lean_0 : vec4<f32>,
    @align(16) tint_0 : vec4<f32>,
};

@binding(1) @group(2) var<storage, read> medusae_0 : array<Medusa_std430_0>;

@binding(3) @group(2) var<uniform> colony_0 : vec4<f32>;
@binding(2) @group(2) var<storage, read> thread_0 : array<vec4<f32>>;

struct Soft_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) uv_0 : vec2<f32>,
    @location(1) color_0 : vec4<f32>,
    @location(2) data_1 : vec4<f32>,
};

const _S1 : Soft_0 = Soft_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f), vec2<f32>(0.0f), vec4<f32>(0.0f), vec4<f32>(0.0f) );
struct ScreenPoint_0
{
    @builtin(position) clip_1 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn fullscreen_0( id_0 : u32,  z_1 : f32) -> ScreenPoint_0
{
    var s_0 : ScreenPoint_0;
    var _S2 : vec2<f32> = vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_0.ndc_0 = _S2;
    s_0.clip_1 = vec4<f32>(_S2, z_1, 1.0f);
    return s_0;
}

@vertex
fn cover(@builtin(vertex_index) id_1 : u32) -> ScreenPoint_0
{
    return fullscreen_0(id_1, 0.5f);
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) ndc_1 : vec2<f32>,
};

@fragment
fn carry( _S3 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S4 : vec3<i32> = vec3<i32>(vec2<i32>(clip_2.xy), i32(0));
    var _S5 : pixelOutput_0 = pixelOutput_0( (textureLoad((behind_0), ((_S4)).xy, ((_S4)).z)) );
    return _S5;
}

fn hash3_0( n_0 : u32) -> vec3<f32>
{
    var _S6 : vec3<u32> = (vec3<u32>(n_0, n_0 * u32(2654435769), n_0 * u32(2246822507)) + vec3<u32>(u32(1), u32(7), u32(31))) * vec3<u32>(u32(1664525)) + vec3<u32>(u32(1013904223));
    var h_0 : vec3<u32> = _S6;
    h_0[i32(0)] = h_0[i32(0)] + _S6.y * _S6.z;
    h_0[i32(1)] = h_0[i32(1)] + h_0.z * h_0.x;
    h_0[i32(2)] = h_0[i32(2)] + h_0.x * h_0.y;
    var _S7 : vec3<u32> = (h_0 ^ (((h_0 >> (vec3<u32>(u32(16)))))));
    h_0 = _S7;
    h_0[i32(0)] = h_0[i32(0)] + _S7.y * _S7.z;
    h_0[i32(1)] = h_0[i32(1)] + h_0.z * h_0.x;
    h_0[i32(2)] = h_0[i32(2)] + h_0.x * h_0.y;
    return vec3<f32>((h_0 >> (vec3<u32>(u32(8))))) / vec3<f32>(1.6777216e+07f);
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn focalScale_0() -> f32
{
    return length(vec3<f32>(frame_0.camera_0.x_0.y, frame_0.camera_0.y_0.y, frame_0.camera_0.z_0.y)) * 0.5f / frame_0.motion_0.w;
}

struct Bokeh_0
{
     half_0 : vec2<f32>,
     gain_0 : f32,
     w_1 : f32,
     clip_3 : vec4<f32>,
     blur_0 : f32,
};

fn disc_0( p_1 : vec3<f32>,  radius_0 : f32) -> Bokeh_0
{
    var b_0 : Bokeh_0;
    var _S8 : Transform_std140_0 = frame_0.camera_0;
    var _S9 : vec4<f32> = Transform_apply_0(&(_S8), vec4<f32>(p_1, 1.0f));
    b_0.clip_3 = _S9;
    var _S10 : f32 = max(_S9.w, 0.0099999997764825821f);
    b_0.w_1 = _S10;
    var f_0 : f32 = focalScale_0();
    var sharp_0 : f32 = radius_0 / _S10 * f_0;
    var blur_1 : f32 = water_0.focus_0.y * f_0 * abs(1.0f / _S10 - 1.0f / water_0.focus_0.x);
    var _S11 : f32 = sharp_0 * sharp_0;
    var r_0 : f32 = sqrt(_S11 + blur_1 * blur_1 + 0.55000001192092896f);
    b_0.gain_0 = _S11 / (r_0 * r_0);
    b_0.blur_0 = saturate(blur_1 / max(r_0, 0.0099999997764825821f));
    b_0.half_0 = vec2<f32>(r_0) * frame_0.motion_0.zw * vec2<f32>(2.0f);
    return b_0;
}

fn submergedField_0( ray_0 : vec3<f32>) -> vec3<f32>
{
    var up_0 : f32 = 0.5f + 0.5f * ray_0.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_0 * up_0 * up_0)));
}

fn downwelling_0( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn waterRadiance_0( ray_1 : vec3<f32>,  y_2 : f32) -> vec3<f32>
{
    return submergedField_0(ray_1) * downwelling_0(y_2, water_0.attenuation_0) * (water_0.extinction_0.xyz / (water_0.extinction_0.xyz - vec3<f32>(0.89999997615814209f) * water_0.attenuation_0.xyz * vec3<f32>(ray_1.y))) * water_0.ambient_0.xyz;
}

fn sunAt_0( y_3 : f32) -> vec3<f32>
{
    return water_0.sunlight_0.xyz * exp(vec3<f32>(min(y_3 - water_0.attenuation_0.w, 0.0f)) * water_0.attenuation_0.xyz / vec3<f32>(frame_0.sun_0.y) * vec3<f32>(0.80000001192092896f));
}

fn causticLight_0( p_2 : vec3<f32>,  lod_0 : f32) -> vec3<f32>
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
    var a_0 : f32 = floor(slice_0);
    var _S13 : f32 = lod_0 + 2.5999999046325684f * saturate((_S12 - 14.0f) / 45.0f);
    var _S14 : vec3<f32> = vec3<f32>(uv_1, a_0);
    var _S15 : vec3<f32> = vec3<f32>(uv_1, min(a_0 + 1.0f, 2.0f));
    return mix(vec3<f32>(1.0f), mix((textureSampleLevel((caustics_0), (tiled_0), ((_S14)).xy, i32(((_S14)).z), (_S13))).xyz, (textureSampleLevel((caustics_0), (tiled_0), ((_S15)).xy, i32(((_S15)).z), (_S13))).xyz, vec3<f32>((slice_0 - a_0))), vec3<f32>((water_0.air_0.w * smoothstep(0.0f, 1.2000000476837158f, _S12))));
}

fn visibility_0( p_3 : vec3<f32>,  n_1 : vec3<f32>) -> f32
{
    var _S16 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S17 : f32 = dot(n_1, frame_0.sun_0.xyz);
    var _S18 : bool;
    if(_S16)
    {
        _S18 = (_S17 < 0.0f);
    }
    else
    {
        _S18 = false;
    }
    var _S19 : vec3<f32>;
    if(_S18)
    {
        _S19 = - n_1;
    }
    else
    {
        _S19 = n_1;
    }
    var _S20 : Transform_std140_0 = frame_0.light_0;
    var _S21 : vec4<f32> = Transform_apply_0(&(_S20), vec4<f32>(p_3 + vec3<f32>(0.018999999389052391f) * _S19, 1.0f));
    var _S22 : vec2<f32> = _S21.xy;
    var _S23 : vec2<f32> = _S22 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S22)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S18 = true;
    }
    else
    {
        _S18 = ((_S21.z) <= 0.0f);
    }
    if(_S18)
    {
        _S18 = true;
    }
    else
    {
        _S18 = ((_S21.z) >= 1.0f);
    }
    if(_S18)
    {
        return 1.0f;
    }
    var _S24 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S16)
    {
        var _S25 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S26 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S19, _S25), - dot(_S19, _S26)) / vec2<f32>(dot(_S25, _S25), dot(_S26, _S26)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S17))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S24;
    }
    var _S27 : f32 = _S21.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S23), (_S27 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn lampLight_0( p_4 : vec3<f32>,  n_2 : vec3<f32>,  wrap_0 : f32) -> vec3<f32>
{
    var _S28 : vec3<f32> = vec3<f32>(0.0f);
    var i_0 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S28;
    loop
    {
        if((i_0 < u32(water_0.focus_0.z)))
        {
        }
        else
        {
            break;
        }
        var d_0 : vec3<f32> = water_0.lamps_0.data_0[i_0].at_0.xyz - p_4;
        var _S29 : f32 = water_0.lamps_0.data_0[i_0].at_0.w;
        var r2_0 : f32 = dot(d_0, d_0) + _S29 * _S29;
        var r_1 : f32 = sqrt(r2_0);
        var sum_1 : vec3<f32> = sum_0 + water_0.lamps_0.data_0[i_0].glow_0.xyz * vec3<f32>((saturate((dot(n_2, d_0) / r_1 + wrap_0) / (1.0f + wrap_0)) / r2_0)) * exp(vec3<f32>(- r_1) * water_0.extinction_0.xyz);
        i_0 = i_0 + u32(1);
        sum_0 = sum_1;
    }
    return sum_0;
}

fn corner_0( id_2 : u32) -> vec2<f32>
{
    var c_0 : u32 = id_2 % u32(6);
    var _S30 : bool;
    if(c_0 == u32(1))
    {
        _S30 = true;
    }
    else
    {
        _S30 = c_0 == u32(2);
    }
    if(_S30)
    {
        _S30 = true;
    }
    else
    {
        _S30 = c_0 == u32(4);
    }
    var _S31 : f32;
    if(_S30)
    {
        _S31 = 1.0f;
    }
    else
    {
        _S31 = -1.0f;
    }
    if(c_0 == u32(2))
    {
        _S30 = true;
    }
    else
    {
        _S30 = c_0 == u32(4);
    }
    if(_S30)
    {
        _S30 = true;
    }
    else
    {
        _S30 = c_0 == u32(5);
    }
    var _S32 : f32;
    if(_S30)
    {
        _S32 = 1.0f;
    }
    else
    {
        _S32 = -1.0f;
    }
    return vec2<f32>(_S31, _S32);
}

@vertex
fn snow(@builtin(vertex_index) id_3 : u32, @builtin(instance_index) k_0 : u32) -> Soft_0
{
    var h_1 : vec3<f32> = hash3_0(k_0);
    var g_0 : vec3<f32> = hash3_0(k_0 + u32(65537));
    if(((h_1.x) > (water_0.deep_0.y * 1.0099999904632568f)))
    {
        return _S1;
    }
    var t_0 : f32 = water_0.clock_0.x;
    var _S33 : f32 = g_0.x;
    var _S34 : f32 = g_0.y;
    var _S35 : f32 = g_0.z;
    var _S36 : f32 = h_1.y;
    var _S37 : f32 = h_1.z;
    var _S38 : vec3<f32> = vec3<f32>(15.0f);
    var cell_0 : vec3<f32> = vec3<f32>(_S35, _S36, _S37) * _S38 + vec3<f32>(0.05000000074505806f * t_0 + 0.059999998658895493f * sin(t_0 * 0.31000000238418579f + _S33 * 6.2831854820251465f), -0.045000001788139343f * t_0 * (0.40000000596046448f + _S34) + 0.029999999329447746f * sin(t_0 * 0.5f + _S35 * 6.2831854820251465f), 0.029999999329447746f * t_0 + 0.059999998658895493f * cos(t_0 * 0.27000001072883606f + _S34 * 6.2831854820251465f)) - frame_0.eye_0.xyz;
    var off_0 : vec3<f32> = cell_0 - _S38 * floor(cell_0 / _S38) - vec3<f32>(7.5f);
    var p_5 : vec3<f32> = frame_0.eye_0.xyz + off_0;
    var range_0 : f32 = length(off_0);
    var _S39 : f32 = p_5.y;
    var _S40 : bool;
    if((_S39 > -0.059999998658895493f))
    {
        _S40 = true;
    }
    else
    {
        _S40 = (range_0 < 0.15999999642372131f);
    }
    if(_S40)
    {
        return _S1;
    }
    var b_1 : Bokeh_0 = disc_0(p_5, mix(0.00060000002849847078f, 0.0030000000260770321f, _S33 * _S33 * _S33));
    var fade_0 : f32 = (1.0f - smoothstep(5.0999999046325684f, 7.5f, max(max(abs(off_0.x), abs(off_0.y)), abs(off_0.z)))) * smoothstep(0.15999999642372131f, 0.44999998807907104f, range_0);
    var _S41 : vec3<f32> = vec3<f32>(range_0);
    var ray_2 : vec3<f32> = off_0 / _S41;
    var toward_0 : f32 = saturate(dot(ray_2, frame_0.sun_0.xyz));
    var _S42 : vec3<f32> = vec3<f32>(0.55000001192092896f);
    var light_1 : vec3<f32> = waterRadiance_0(- ray_2, _S39) * _S42 + waterRadiance_0(vec3<f32>(0.0f, 1.0f, 0.0f), _S39) * vec3<f32>(0.30000001192092896f);
    var light_2 : vec3<f32>;
    if(((water_0.clock_0.w) > 0.0010000000474974513f))
    {
        light_2 = light_1 + sunAt_0(_S39) * causticLight_0(p_5, 2.0f) * vec3<f32>(visibility_0(p_5, vec3<f32>(0.0f))) * vec3<f32>((0.10000000149011612f + 0.89999997615814209f * pow(toward_0, 5.0f)));
    }
    else
    {
        light_2 = light_1;
    }
    var c_1 : vec3<f32> = (light_2 + lampLight_0(p_5, ray_2, 1.0f) * _S42) * vec3<f32>(0.94999998807907104f, 0.97000002861022949f, 0.89999997615814209f) * vec3<f32>(0.85000002384185791f) + mix(vec3<f32>(0.059999998658895493f, 0.55000001192092896f, 1.0f), vec3<f32>(0.15000000596046448f, 1.0f, 0.72000002861022949f), vec3<f32>(step(0.80000001192092896f, _S35))) * vec3<f32>((pow(saturate(sin(t_0 * (0.60000002384185791f + 1.7000000476837158f * _S34) + 6.2831854820251465f * _S36 + 2.2000000476837158f * sin(p_5.x * 0.34999999403953552f + t_0 * 0.40000000596046448f) + 1.7999999523162842f * sin(p_5.z * 0.31000000238418579f - t_0 * 0.33000001311302185f))), 24.0f) * step(0.55000001192092896f, _S37))) * vec3<f32>(water_0.deep_0.x) * vec3<f32>((1.0f + 5.0f * _S33));
    var s_1 : Soft_0;
    var _S43 : vec2<f32> = corner_0(id_3);
    s_1.uv_0 = _S43;
    s_1.clip_0 = b_1.clip_3;
    var _S44 : vec2<f32> = b_1.clip_3.xy + _S43 * b_1.half_0 * vec2<f32>(b_1.clip_3.w);
    s_1.clip_0.x = _S44.x;
    s_1.clip_0.y = _S44.y;
    s_1.color_0 = vec4<f32>(c_1 * exp(- water_0.extinction_0.xyz * _S41), 0.64999997615814209f) * vec4<f32>(b_1.gain_0) * vec4<f32>(fade_0);
    s_1.data_1 = vec4<f32>(b_1.blur_0, 0.05000000074505806f, 0.0f, 0.0f);
    return s_1;
}

fn soften_0( clip_4 : vec4<f32>,  depth_0 : f32) -> f32
{
    var _S45 : vec3<i32> = vec3<i32>(vec2<i32>(clip_4.xy), i32(0));
    var a_1 : f32 = (textureLoad((behind_0), ((_S45)).xy, ((_S45)).z)).w;
    var w_2 : f32 = 1.0f / clip_4.w;
    var _S46 : f32;
    if((a_1 < -0.00039999998989515007f))
    {
        _S46 = saturate((-1.0f / a_1 - w_2) / depth_0 + 0.5f);
    }
    else
    {
        _S46 = 1.0f;
    }
    return _S46;
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) uv_2 : vec2<f32>,
    @location(1) color_1 : vec4<f32>,
    @location(2) data_2 : vec4<f32>,
};

@fragment
fn mote( _S47 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_1
{
    var r_2 : f32 = length(_S47.uv_2);
    if((r_2 > 1.0f))
    {
        discard;
    }
    var _S48 : pixelOutput_1 = pixelOutput_1( _S47.color_1 * vec4<f32>(mix(exp(-3.2000000476837158f * r_2 * r_2) * (1.0f - r_2 * r_2) * 2.5999999046325684f, (1.0f - smoothstep(0.86000001430511475f, 1.0f, r_2)) * (0.81999999284744263f + 0.44999998807907104f * smoothstep(0.55000001192092896f, 0.93000000715255737f, r_2)), smoothstep(0.5f, 0.94999998807907104f, _S47.data_2.x))) * vec4<f32>(soften_0(clip_5, _S47.data_2.y)) );
    return _S48;
}

fn crest_0( t_1 : texture_2d<f32>,  uv_3 : vec2<f32>,  lod_1 : f32) -> f32
{
    const parts_0 : vec4<f32> = vec4<f32>(1.0f, 0.0f, 0.0f, 1.0f);
    var plain_0 : f32 = dot((textureSampleLevel((t_1), (tiled_0), (uv_3), (lod_1))), parts_0);
    if((lod_1 >= 1.0f))
    {
        return plain_0;
    }
    var width_0 : u32;
    var height_0 : u32;
    {var dim = textureDimensions((t_1));((width_0)) = dim.x;((height_0)) = dim.y;};
    var _S49 : vec2<f32> = vec2<f32>(f32(width_0));
    var _S50 : vec2<f32> = vec2<f32>(0.5f);
    var x_1 : vec2<f32> = uv_3 * _S49 - _S50;
    var f_1 : vec2<f32> = fract(x_1);
    var x_2 : vec2<f32> = x_1 - f_1;
    var _S51 : vec2<f32> = vec2<f32>(1.0f);
    var g_1 : vec2<f32> = _S51 - f_1;
    var _S52 : vec2<f32> = vec2<f32>(6.0f);
    var a_2 : vec2<f32> = g_1 * g_1 * g_1 / _S52;
    var b_2 : vec2<f32> = (vec2<f32>(4.0f) - vec2<f32>(3.0f) * f_1 * f_1 * (vec2<f32>(2.0f) - f_1)) / _S52;
    var d_1 : vec2<f32> = f_1 * f_1 * f_1 / _S52;
    var l_0 : vec2<f32> = a_2 + b_2;
    var r_3 : vec2<f32> = _S51 - a_2 - b_2 - d_1 + d_1;
    var lo_0 : vec2<f32> = (x_2 - _S50 + b_2 / l_0) / _S49;
    var hi_0 : vec2<f32> = (x_2 + vec2<f32>(1.5f) + d_1 / r_3) / _S49;
    var _S53 : f32 = l_0.x;
    var _S54 : f32 = r_3.x;
    return mix(l_0.y * (_S53 * dot((textureSampleLevel((t_1), (tiled_0), (lo_0), (0.0f))), parts_0) + _S54 * dot((textureSampleLevel((t_1), (tiled_0), (vec2<f32>(hi_0.x, lo_0.y)), (0.0f))), parts_0)) + r_3.y * (_S53 * dot((textureSampleLevel((t_1), (tiled_0), (vec2<f32>(lo_0.x, hi_0.y)), (0.0f))), parts_0) + _S54 * dot((textureSampleLevel((t_1), (tiled_0), (hi_0), (0.0f))), parts_0)), plain_0, saturate(lod_1));
}

fn waveHeight_0( q_0 : vec2<f32>,  lod_2 : vec2<f32>) -> f32
{
    return crest_0(swell_0, q_0 / vec2<f32>(water_0.tiles_0.x), lod_2.x) + crest_0(ripple_0, q_0 / vec2<f32>(water_0.tiles_0.y), lod_2.y);
}

@vertex
fn bubble(@builtin(vertex_index) id_4 : u32, @builtin(instance_index) k_1 : u32) -> Soft_0
{
    var h_2 : vec3<f32> = hash3_0(k_1 + u32(301));
    var g_2 : vec3<f32> = hash3_0(k_1 + u32(90001));
    var t_2 : f32 = water_0.clock_0.x;
    var p_6 : vec3<f32>;
    var size_0 : f32;
    var fade_1 : f32;
    if((k_1 < u32(2600)))
    {
        var _S55 : f32 = h_2.x;
        var age_0 : f32 = t_2 - water_0.burst_0.w - _S55 * _S55 * 1.1000000238418579f;
        var _S56 : bool;
        if((age_0 <= 0.0f))
        {
            _S56 = true;
        }
        else
        {
            _S56 = (age_0 > 9.0f);
        }
        if(_S56)
        {
            return _S1;
        }
        var size_1 : f32 = mix(0.0010999999940395355f, 0.017000000923871994f, pow(g_2.x, 7.0f));
        var a_3 : f32 = 6.2831854820251465f * h_2.y;
        var spread_0 : f32 = 0.10000000149011612f + 1.25f * sqrt(g_2.y);
        var _S57 : f32 = g_2.z;
        var _S58 : f32 = h_2.z;
        var _S59 : vec3<f32> = water_0.burst_0.xyz + vec3<f32>(cos(a_3) * spread_0, - (1.8999999761581421f * _S57 * (1.0f - exp(-2.5999999046325684f * age_0))) + (0.17000000178813934f + 0.18999999761581421f * sqrt(size_1 / 0.012000000104308128f)) * age_0 - 0.15000000596046448f, sin(a_3) * spread_0 + 0.75f * _S58);
        p_6 = _S59;
        var _S60 : vec2<f32> = _S59.xz + vec2<f32>(sin(age_0 * 7.0f + _S58 * 6.2831854820251465f), cos(age_0 * 6.3000001907348633f + _S57 * 6.2831854820251465f)) * vec2<f32>((0.012000000104308128f + size_1 * 0.89999997615814209f)) * vec2<f32>(min(age_0, 1.0f));
        p_6.x = _S60.x;
        p_6.z = _S60.y;
        var _S61 : vec2<f32> = p_6.xz + vec2<f32>(0.15999999642372131f) * vec2<f32>(sin(p_6.y * 2.0999999046325684f + t_2), cos(p_6.y * 1.7000000476837158f - t_2 * 0.80000001192092896f));
        p_6.x = _S61.x;
        p_6.z = _S61.y;
        var _S62 : f32 = 1.0f - smoothstep(5.5f, 9.0f, age_0);
        size_0 = size_1;
        fade_1 = _S62;
    }
    else
    {
        if(((water_0.vent_0.w) <= 0.0f))
        {
            return _S1;
        }
        var _S63 : f32 = h_2.x;
        var age_1 : f32 = ((((t_2 + 17.0f - (f32((k_1 - u32(2600)) % u32(5)) + _S63 * _S63 * 0.41999998688697815f) * 17.0f / 5.0f)) % ((17.0f))));
        var size_2 : f32 = mix(0.0040000001899898052f, 0.034000001847743988f, pow(g_2.x, 3.0f));
        var _S64 : vec3<f32> = water_0.vent_0.xyz + vec3<f32>(0.0f, age_1 * (0.41999998688697815f + 0.34999999403953552f * sqrt(size_2 / 0.029999999329447746f)), 0.0f);
        p_6 = _S64;
        var cone_0 : f32 = 0.05000000074505806f + 0.10000000149011612f * age_1;
        p_6[i32(0)] = p_6[i32(0)] + (cone_0 * (g_2.y - 0.5f) * 1.6000000238418579f + 0.10000000149011612f * sin(_S64.y * 1.1000000238418579f + t_2 * 0.89999997615814209f) + 0.019999999552965164f * sin(age_1 * 8.0f + 6.2831854820251465f * h_2.y));
        p_6[i32(2)] = p_6[i32(2)] + (cone_0 * (g_2.z - 0.5f) * 1.6000000238418579f + 0.10000000149011612f * cos(p_6.y * 0.89999997615814209f - t_2 * 0.69999998807907104f) + 0.019999999552965164f * cos(age_1 * 7.0f + 6.2831854820251465f * h_2.z));
        var _S65 : f32 = water_0.vent_0.w * smoothstep(0.0f, 0.25f, age_1) * (1.0f - smoothstep(12.0f, 17.0f, age_1));
        size_0 = size_2;
        fade_1 = _S65;
    }
    if(((p_6.y) > (waveHeight_0(p_6.xz, vec2<f32>(0.0f)) - size_0)))
    {
        return _S1;
    }
    var range_1 : f32 = distance(p_6, frame_0.eye_0.xyz);
    var b_3 : Bokeh_0 = disc_0(p_6, size_0);
    var _S66 : f32 = b_3.clip_3.w;
    if((_S66 < 0.05000000074505806f))
    {
        return _S1;
    }
    var s_2 : Soft_0;
    s_2.uv_0 = corner_0(id_4);
    s_2.uv_0[i32(1)] = s_2.uv_0[i32(1)] * mix(1.0f, 0.80000001192092896f, smoothstep(0.0040000001899898052f, 0.019999999552965164f, size_0));
    s_2.clip_0 = b_3.clip_3;
    var _S67 : vec2<f32> = b_3.clip_3.xy + s_2.uv_0 * b_3.half_0 * vec2<f32>(_S66);
    s_2.clip_0.x = _S67.x;
    s_2.clip_0.y = _S67.y;
    s_2.color_0 = vec4<f32>(p_6, fade_1 * smoothstep(0.05000000074505806f, 0.2199999988079071f, _S66));
    s_2.data_1 = vec4<f32>(b_3.blur_0, size_0, b_3.gain_0, range_1);
    return s_2;
}

fn viewRay_0( ndc_2 : vec2<f32>) -> vec3<f32>
{
    var _S68 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S69 : vec4<f32> = Transform_apply_0(&(_S68), vec4<f32>(ndc_2, 0.5f, 1.0f));
    return normalize(_S69.xyz - frame_0.eye_0.xyz * vec3<f32>(_S69.w));
}

fn skyUV_0( r_4 : vec3<f32>) -> vec2<f32>
{
    var _S70 : f32 = r_4.x;
    var _S71 : f32 = r_4.z;
    var p_7 : vec2<f32> = vec2<f32>(_S70, _S71) / vec2<f32>((abs(_S70) + max(abs(r_4.y), 0.00050000002374872565f) + abs(_S71)));
    var _S72 : f32 = p_7.x;
    var _S73 : f32 = p_7.y;
    var _S74 : vec2<f32> = vec2<f32>(0.5f);
    return vec2<f32>(_S72 + _S73, _S72 - _S73) * _S74 + _S74;
}

fn airRadiance_0( r_5 : vec3<f32>,  lod_3 : f32) -> vec3<f32>
{
    return (textureSampleLevel((heavens_0), (clamped_0), (skyUV_0(r_5)), (lod_3))).xyz;
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) uv_4 : vec2<f32>,
    @location(1) color_2 : vec4<f32>,
    @location(2) data_3 : vec4<f32>,
};

@fragment
fn pearl( _S75 : pixelInput_2, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_2
{
    var _S76 : vec2<f32> = _S75.uv_4;
    var r2_1 : f32 = dot(_S76, _S76);
    if((r2_1 > 1.0f))
    {
        discard;
    }
    var ray_3 : vec3<f32> = viewRay_0(vec2<f32>(clip_6.x * frame_0.motion_0.z * 2.0f - 1.0f, 1.0f - clip_6.y * frame_0.motion_0.w * 2.0f));
    var right_0 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), ray_3));
    var z_2 : f32 = sqrt(1.0f - r2_1);
    var n_3 : vec3<f32> = right_0 * vec3<f32>(_S75.uv_4.x) + cross(ray_3, right_0) * vec3<f32>(_S75.uv_4.y) - ray_3 * vec3<f32>(z_2);
    var r_6 : vec3<f32> = reflect(ray_3, n_3);
    var fresnel_0 : f32 = mix(0.029999999329447746f + 0.97000002861022949f * pow(1.0f - z_2, 4.0f), 1.0f, smoothstep(0.69999998807907104f, 0.62000000476837158f, z_2));
    var _S77 : f32 = _S75.color_2.xyz.y;
    var sky_0 : vec3<f32> = waterRadiance_0(r_6, _S77);
    var sky_1 : vec3<f32>;
    if(((r_6.y) > 0.6600000262260437f))
    {
        sky_1 = sky_0 + airRadiance_0(r_6, 2.0f) * downwelling_0(_S77, water_0.attenuation_0) * vec3<f32>(0.55000001192092896f);
    }
    else
    {
        sky_1 = sky_0;
    }
    var body_0 : f32 = fresnel_0 * (1.0f - smoothstep(0.93000000715255737f, 1.0f, sqrt(r2_1)));
    var _S78 : pixelOutput_2 = pixelOutput_2( vec4<f32>((sky_1 * vec3<f32>(1.5f) + sunAt_0(_S77) * vec3<f32>((pow(saturate(dot(r_6, frame_0.sun_0.xyz)), 90.0f) * 26.0f + pow(saturate(dot(refract(ray_3, n_3, 1.0f), - frame_0.sun_0.xyz)), 6.0f) * 0.05000000074505806f))) * vec3<f32>(fresnel_0) * exp(- water_0.extinction_0.xyz * vec3<f32>(_S75.data_3.w)) * vec3<f32>(body_0) * vec3<f32>(mix(1.0f, 0.60000002384185791f, _S75.data_3.x)), body_0 * 0.85000002384185791f) * vec4<f32>((_S75.color_2.w * _S75.data_3.z * soften_0(clip_6, 0.029999999329447746f))) );
    return _S78;
}

fn contraction_0( t_3 : f32) -> f32
{
    var x_3 : f32 = fract(t_3);
    var _S79 : f32;
    if((x_3 < 0.2800000011920929f))
    {
        _S79 = smoothstep(0.0f, 0.2800000011920929f, x_3);
    }
    else
    {
        _S79 = exp(- (x_3 - 0.2800000011920929f) * 4.1999998092651367f) * (1.0f - smoothstep(0.85000002384185791f, 1.0f, x_3));
    }
    return _S79;
}

fn medusaCentre_0( m_0 : ptr<function, Medusa_std430_0>,  c_2 : ptr<function, f32>) -> vec3<f32>
{
    var _S80 : f32 = (*m_0).tint_0.w;
    var _S81 : vec4<f32> = (*m_0).lean_0;
    var t_4 : f32 = water_0.clock_0.x * (0.33000001311302185f + 0.11999999731779099f * _S80) + (*m_0).lean_0.w;
    (*c_2) = contraction_0(t_4);
    var _S82 : f32 = (*m_0).at_1.w;
    return (*m_0).at_1.xyz + _S81.xyz * vec3<f32>(((floor(t_4) + smoothstep(0.05000000074505806f, 0.69999998807907104f, fract(t_4))) * 0.34000000357627869f * _S82 - 0.34000000357627869f * _S82 * 8.0f)) + vec3<f32>((0.25f * _S82)) * vec3<f32>(sin(t_4 * 0.69999998807907104f + _S80 * 20.0f), 0.0f, cos(t_4 * 0.55000001192092896f + _S80 * 13.0f));
}

fn frameOf_0( axis_0 : vec3<f32>,  x_4 : ptr<function, vec3<f32>>,  z_3 : ptr<function, vec3<f32>>)
{
    var _S83 : vec3<f32> = normalize(cross(axis_0, vec3<f32>(0.12999999523162842f, 0.019999999552965164f, 1.0f)));
    (*x_4) = _S83;
    (*z_3) = cross(_S83, axis_0);
    return;
}

fn bellPoint_0( a_4 : f32,  v_0 : f32,  c_3 : f32,  seed_0 : f32) -> vec3<f32>
{
    var th_0 : f32 = v_0 * 1.9199999570846558f;
    var lobe_0 : f32 = smoothstep(0.72000002861022949f, 1.0f, v_0);
    var _S84 : f32 = cos(a_4 * 16.0f);
    var r_7 : f32 = sin(min(th_0, 1.7200000286102295f) + max(th_0 - 1.7200000286102295f, 0.0f) * 0.20000000298023224f) * (1.0f + 0.11999999731779099f * (1.0f - c_3) * v_0 - 0.23999999463558197f * c_3 * v_0 * v_0) * (1.0f + 0.045000001788139343f * lobe_0 * _S84);
    return vec3<f32>(r_7 * cos(a_4), (0.69999998807907104f + 0.20000000298023224f * c_3) * cos(th_0) - 0.05000000074505806f * lobe_0 * _S84 - 0.029999999329447746f * sin(a_4 * 3.0f + seed_0 * 9.0f) * v_0, r_7 * sin(a_4));
}

struct Bell_0
{
    @builtin(position) clip_7 : vec4<f32>,
    @location(0) p_8 : vec3<f32>,
    @location(1) n_4 : vec3<f32>,
    @location(2) where_0 : vec4<f32>,
    @location(3) tint_1 : vec4<f32>,
};

@vertex
fn bell(@builtin(vertex_index) id_5 : u32, @builtin(instance_index) k_2 : u32) -> Bell_0
{
    var _S85 : Medusa_std430_0 = medusae_0[k_2];
    var quad_0 : u32 = id_5 / u32(6);
    var q_1 : u32 = id_5 % u32(6);
    var _S86 : u32 = quad_0 % u32(72);
    var _S87 : bool;
    if(q_1 == u32(1))
    {
        _S87 = true;
    }
    else
    {
        _S87 = q_1 == u32(2);
    }
    if(_S87)
    {
        _S87 = true;
    }
    else
    {
        _S87 = q_1 == u32(4);
    }
    var _S88 : u32;
    if(_S87)
    {
        _S88 = u32(1);
    }
    else
    {
        _S88 = u32(0);
    }
    var i_1 : u32 = _S86 + _S88;
    var _S89 : u32 = quad_0 / u32(72);
    if(q_1 == u32(2))
    {
        _S87 = true;
    }
    else
    {
        _S87 = q_1 == u32(4);
    }
    if(_S87)
    {
        _S87 = true;
    }
    else
    {
        _S87 = q_1 == u32(5);
    }
    if(_S87)
    {
        _S88 = u32(1);
    }
    else
    {
        _S88 = u32(0);
    }
    var a_5 : f32 = 6.2831854820251465f * f32(i_1) / 72.0f;
    var v_1 : f32 = f32(_S89 + _S88) / 22.0f;
    var c_4 : f32;
    var _S90 : vec3<f32> = medusaCentre_0(&(_S85), &(c_4));
    var _S91 : vec4<f32> = _S85.lean_0;
    var _S92 : vec3<f32> = _S85.lean_0.xyz;
    var x_5 : vec3<f32>;
    var z_4 : vec3<f32>;
    frameOf_0(_S92, &(x_5), &(z_4));
    var _S93 : vec4<f32> = _S85.tint_0;
    var _S94 : f32 = _S85.tint_0.w;
    var l_1 : vec3<f32> = bellPoint_0(a_5, v_1, c_4, _S94);
    var da_0 : vec3<f32> = bellPoint_0(a_5 + 0.019999999552965164f, v_1, c_4, _S94) - bellPoint_0(a_5 - 0.019999999552965164f, v_1, c_4, _S94);
    var dv_0 : vec3<f32> = bellPoint_0(a_5, v_1 + 0.019999999552965164f, c_4, _S94) - bellPoint_0(a_5, max(v_1 - 0.019999999552965164f, 0.0f), c_4, _S94);
    var n_5 : vec3<f32>;
    if((v_1 < 0.029999999329447746f))
    {
        n_5 = vec3<f32>(0.0f, 1.0f, 0.0f);
    }
    else
    {
        n_5 = normalize(cross(dv_0, da_0));
    }
    var b_4 : Bell_0;
    var _S95 : vec3<f32> = _S90 + vec3<f32>(_S85.at_1.w) * (x_5 * vec3<f32>(l_1.x) + _S92 * vec3<f32>(l_1.y) + z_4 * vec3<f32>(l_1.z));
    b_4.p_8 = _S95;
    b_4.n_4 = x_5 * vec3<f32>(n_5.x) + _S92 * vec3<f32>(n_5.y) + z_4 * vec3<f32>(n_5.z);
    b_4.where_0 = vec4<f32>(a_5, v_1, c_4, _S91.w);
    b_4.tint_1 = _S93;
    var _S96 : Transform_std140_0 = frame_0.camera_0;
    var _S97 : vec4<f32> = Transform_apply_0(&(_S96), vec4<f32>(_S95, 1.0f));
    b_4.clip_7 = _S97;
    return b_4;
}

struct pixelOutput_3
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) p_9 : vec3<f32>,
    @location(1) n_6 : vec3<f32>,
    @location(2) where_1 : vec4<f32>,
    @location(3) tint_2 : vec4<f32>,
};

@fragment
fn veil( _S98 : pixelInput_3, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_3
{
    var d_2 : vec3<f32> = frame_0.eye_0.xyz - _S98.p_9;
    var range_2 : f32 = length(d_2);
    var _S99 : vec3<f32> = normalize(_S98.n_6);
    var _S100 : vec3<f32> = vec3<f32>(range_2);
    var nv_0 : f32 = abs(dot(_S99, d_2 / _S100));
    var a_6 : f32 = _S98.where_1.x;
    var v_2 : f32 = _S98.where_1.y;
    var _S101 : f32 = a_6 * 16.0f;
    var px_0 : f32 = (fwidth((_S101))) + 0.0010000000474974513f;
    var rim_0 : f32 = pow(1.0f - nv_0, 2.4000000953674316f);
    var canal_0 : f32 = pow(0.5f + 0.5f * cos(_S101), 18.0f) * smoothstep(0.2199999988079071f, 0.5f, v_2) * (1.0f - smoothstep(0.20000000298023224f, 1.3999999761581421f, px_0));
    var _S102 : f32 = abs(cos(a_6 * 2.0f));
    var tint_3 : vec3<f32> = _S98.tint_2.xyz;
    var _S103 : pixelOutput_3 = pixelOutput_3( vec4<f32>(((tint_3 * vec3<f32>((0.054999999701976776f + 0.62000000476837158f * rim_0 + 0.31999999284744263f * canal_0 + 0.15999999642372131f * (pow(0.5f + 0.5f * cos(a_6 * 48.0f + 4.0f * sin(v_2 * 21.0f)), 10.0f) * smoothstep(0.55000001192092896f, 0.89999997615814209f, v_2) * (1.0f - smoothstep(0.20000000298023224f, 0.80000001192092896f, px_0))))) * vec3<f32>((0.64999997615814209f + 0.5f * _S98.where_1.z)) + mix(tint_3, vec3<f32>(1.0f, 0.36000001430511475f, 0.20000000298023224f), vec3<f32>(0.72000002861022949f)) * vec3<f32>((exp(- pow((v_2 - 0.30000001192092896f - 0.054999999701976776f * _S102) / 0.054999999701976776f, 2.0f)) * (0.34999999403953552f + 0.64999997615814209f * _S102))) * vec3<f32>(1.1499999761581421f) + mix(tint_3, vec3<f32>(0.69999998807907104f, 1.0f, 1.0f), vec3<f32>(0.5f)) * vec3<f32>((smoothstep(0.93000000715255737f, 0.98500001430511475f, v_2) * (0.34999999403953552f + 2.0f * pow(0.5f + 0.5f * cos(a_6 * 32.0f), 8.0f)) + pow(0.5f + 0.5f * cos(a_6 - water_0.clock_0.x * 2.7000000476837158f - _S98.where_1.w * 3.0f), 14.0f) * smoothstep(0.55000001192092896f, 1.0f, v_2) * (1.6000000238418579f + 2.5999999046325684f * canal_0)))) * vec3<f32>(water_0.deep_0.z) + waterRadiance_0(_S99, _S98.p_9.y) * vec3<f32>((0.05000000074505806f + 0.34999999403953552f * rim_0))) * exp(- vec3<f32>(0.11500000208616257f, 0.056000001728534698f, 0.035999998450279236f) * _S100), 0.10000000149011612f + 0.25f * rim_0) * vec4<f32>((smoothstep(0.0f, 0.15999999642372131f, nv_0) * soften_0(clip_8, 0.05000000074505806f) * smoothstep(0.15000000596046448f, 0.60000002384185791f, range_2))) );
    return _S103;
}

fn strandPoint_0( m_1 : ptr<function, Medusa_std430_0>,  centre_0 : vec3<f32>,  x_6 : vec3<f32>,  z_5 : vec3<f32>,  c_5 : f32,  n_7 : u32,  u_0 : f32) -> vec3<f32>
{
    var arm_0 : bool = (n_7 >= u32(18));
    var r_8 : f32;
    if(arm_0)
    {
        r_8 = f32(n_7 - u32(18)) / 4.0f + 0.11999999731779099f;
    }
    else
    {
        var _S104 : f32 = f32(n_7);
        r_8 = _S104 / 18.0f + 0.019999999552965164f * sin(_S104 * 5.0f);
    }
    var a_7 : f32 = 6.2831854820251465f * r_8;
    if(arm_0)
    {
        r_8 = 0.15999999642372131f;
    }
    else
    {
        r_8 = 0.93000000715255737f * (1.0f - 0.2199999988079071f * c_5);
    }
    var h_3 : vec3<f32> = hash3_0(n_7 * u32(31) + u32((*m_1).tint_0.w * 977.0f));
    var len_0 : f32;
    if(arm_0)
    {
        len_0 = 2.0999999046325684f + 0.5f * h_3.x;
    }
    else
    {
        len_0 = 3.5999999046325684f + 3.4000000953674316f * h_3.x;
    }
    var lag_0 : f32 = water_0.clock_0.x * 0.89999997615814209f - u_0 * 3.4000000953674316f + h_3.y * 6.2831854820251465f;
    var sway_0 : f32 = u_0 * (0.25f + 0.55000001192092896f * u_0);
    var _S105 : vec2<f32> = vec2<f32>(cos(a_7), sin(a_7));
    var _S106 : f32 = 1.0f + 0.25f * u_0 * (1.0f - u_0);
    var _S107 : f32;
    if(arm_0)
    {
        _S107 = -0.40000000596046448f * u_0;
    }
    else
    {
        _S107 = 0.34999999403953552f * u_0;
    }
    var o_0 : vec2<f32> = _S105 * vec2<f32>((r_8 * (_S106 - _S107))) + vec2<f32>(sway_0) * vec2<f32>(sin(lag_0) + 0.40000000596046448f * sin(lag_0 * 2.2999999523162842f + 1.0f), cos(lag_0 * 0.82999998331069946f + h_3.z * 4.0f) + 0.40000000596046448f * cos(lag_0 * 1.8999999761581421f));
    if(arm_0)
    {
        r_8 = 0.10000000149011612f;
    }
    else
    {
        r_8 = -0.30000001192092896f + 0.059999998658895493f * c_5;
    }
    return centre_0 + vec3<f32>((*m_1).at_1.w) * (x_6 * vec3<f32>(o_0.x) + (*m_1).lean_0.xyz * vec3<f32>((r_8 - len_0 * u_0 * (1.0f + 0.059999998658895493f * c_5))) + z_5 * vec3<f32>(o_0.y));
}

struct Ribbon_0
{
     p_10 : vec3<f32>,
     half_1 : f32,
     color_3 : vec4<f32>,
     along_0 : f32,
};

fn ribbon_0( a_8 : Ribbon_0,  tangent_0 : vec3<f32>,  side_0 : f32) -> Soft_0
{
    var d_3 : vec3<f32> = frame_0.eye_0.xyz - a_8.p_10;
    var _S108 : Transform_std140_0 = frame_0.camera_0;
    var _S109 : vec4<f32> = Transform_apply_0(&(_S108), vec4<f32>(a_8.p_10, 1.0f));
    var _S110 : f32 = max(a_8.half_1, max(_S109.w, 0.05000000074505806f) / focalScale_0() * 0.75f);
    var across_0 : vec3<f32> = normalize(cross(tangent_0, d_3) + vec3<f32>(9.9999997473787516e-06f));
    var s_3 : Soft_0;
    var _S111 : Transform_std140_0 = frame_0.camera_0;
    var _S112 : vec4<f32> = Transform_apply_0(&(_S111), vec4<f32>(a_8.p_10 + across_0 * vec3<f32>(_S110) * vec3<f32>(side_0), 1.0f));
    s_3.clip_0 = _S112;
    s_3.uv_0 = vec2<f32>(side_0, a_8.along_0);
    var range_3 : f32 = length(d_3);
    s_3.color_0 = vec4<f32>(a_8.color_3.xyz * exp(- vec3<f32>(0.11500000208616257f, 0.056000001728534698f, 0.035999998450279236f) * vec3<f32>(range_3)), a_8.color_3.w) * vec4<f32>((a_8.half_1 / _S110)) * vec4<f32>(smoothstep(0.11999999731779099f, 0.5f, range_3));
    s_3.data_1 = vec4<f32>(0.0f, 0.05000000074505806f, 0.0f, 0.0f);
    return s_3;
}

@vertex
fn strand(@builtin(vertex_index) id_6 : u32, @builtin(instance_index) k_3 : u32) -> Soft_0
{
    var _S113 : Medusa_std430_0 = medusae_0[k_3 / u32(22)];
    var n_8 : u32 = k_3 % u32(22);
    var q_2 : u32 = id_6 % u32(6);
    var _S114 : u32 = id_6 / u32(6);
    var _S115 : bool;
    if(q_2 == u32(1))
    {
        _S115 = true;
    }
    else
    {
        _S115 = q_2 == u32(2);
    }
    if(_S115)
    {
        _S115 = true;
    }
    else
    {
        _S115 = q_2 == u32(4);
    }
    var _S116 : u32;
    if(_S115)
    {
        _S116 = u32(1);
    }
    else
    {
        _S116 = u32(0);
    }
    var link_0 : u32 = _S114 + _S116;
    if(q_2 == u32(2))
    {
        _S115 = true;
    }
    else
    {
        _S115 = q_2 == u32(4);
    }
    if(_S115)
    {
        _S115 = true;
    }
    else
    {
        _S115 = q_2 == u32(5);
    }
    var side_1 : f32;
    if(_S115)
    {
        side_1 = 1.0f;
    }
    else
    {
        side_1 = -1.0f;
    }
    var u_1 : f32 = f32(link_0) / 30.0f;
    var c_6 : f32;
    var _S117 : vec3<f32> = medusaCentre_0(&(_S113), &(c_6));
    var x_7 : vec3<f32>;
    var z_6 : vec3<f32>;
    frameOf_0(_S113.lean_0.xyz, &(x_7), &(z_6));
    var _S118 : vec3<f32> = strandPoint_0(&(_S113), _S117, x_7, z_6, c_6, n_8, u_1);
    var _S119 : vec3<f32> = strandPoint_0(&(_S113), _S117, x_7, z_6, c_6, n_8, u_1 + 0.019999999552965164f);
    var _S120 : vec3<f32> = strandPoint_0(&(_S113), _S117, x_7, z_6, c_6, n_8, u_1 - 0.019999999552965164f);
    var dp_0 : vec3<f32> = _S119 - _S120;
    var arm_1 : bool = (n_8 >= u32(18));
    var r_9 : Ribbon_0;
    r_9.p_10 = _S118;
    r_9.along_0 = u_1;
    var _S121 : f32 = _S113.at_1.w;
    var _S122 : f32;
    if(arm_1)
    {
        _S122 = 0.094999998807907104f * (1.0f - 0.75f * u_1) * (1.0f + 0.44999998807907104f * sin(u_1 * 46.0f + f32(n_8)));
    }
    else
    {
        _S122 = 0.0074999998323619366f * (1.0f - 0.60000002384185791f * u_1);
    }
    r_9.half_1 = _S121 * _S122;
    var run_0 : f32 = pow(saturate(0.5f + 0.5f * sin(u_1 * 9.0f - water_0.clock_0.x * 3.0999999046325684f + f32(n_8) * 1.7000000476837158f)), 9.0f);
    var _S123 : vec3<f32> = _S113.tint_0.xyz;
    var _S124 : vec3<f32>;
    if(arm_1)
    {
        _S124 = vec3<f32>(1.0f, 0.41999998688697815f, 0.31999999284744263f);
    }
    else
    {
        _S124 = vec3<f32>(0.44999998807907104f, 0.89999997615814209f, 1.0f);
    }
    if(arm_1)
    {
        _S122 = 0.44999998807907104f;
    }
    else
    {
        _S122 = 0.25f;
    }
    var tint_4 : vec3<f32> = mix(_S123, _S124, vec3<f32>(_S122));
    if(arm_1)
    {
        _S122 = 0.25999999046325684f;
    }
    else
    {
        _S122 = 1.1000000238418579f;
    }
    var _S125 : vec3<f32> = tint_4 * vec3<f32>(_S122) * vec3<f32>((0.34999999403953552f + 1.7000000476837158f * run_0)) * vec3<f32>((1.0f - 0.75f * u_1)) * vec3<f32>(water_0.deep_0.z);
    if(arm_1)
    {
        _S122 = 0.15999999642372131f;
    }
    else
    {
        _S122 = 0.10000000149011612f;
    }
    r_9.color_3 = vec4<f32>(_S125, _S122);
    return ribbon_0(r_9, normalize(dp_0), side_1);
}

struct pixelOutput_4
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) uv_5 : vec2<f32>,
    @location(1) color_4 : vec4<f32>,
    @location(2) data_4 : vec4<f32>,
};

@fragment
fn filament( _S126 : pixelInput_4, @builtin(position) clip_9 : vec4<f32>) -> pixelOutput_4
{
    var _S127 : f32 = _S126.uv_5.x;
    var _S128 : pixelOutput_4 = pixelOutput_4( _S126.color_4 * vec4<f32>((1.0f - _S127 * _S127)) * vec4<f32>(soften_0(clip_9, _S126.data_4.y)) );
    return _S128;
}

fn threadAt_0( s_4 : f32) -> vec3<f32>
{
    var i_2 : f32 = clamp(s_4 / colony_0.y, 0.0f, colony_0.x - 1.0010000467300415f);
    var a_9 : u32 = u32(i_2);
    var t_5 : f32 = water_0.clock_0.x;
    return mix(thread_0[a_9].xyz, thread_0[a_9 + u32(1)].xyz, vec3<f32>((i_2 - f32(a_9)))) + vec3<f32>(0.10000000149011612f * sin(s_4 * 0.31000000238418579f + t_5 * 0.34999999403953552f), 0.12999999523162842f * sin(s_4 * 0.23000000417232513f - t_5 * 0.27000001072883606f), 0.10000000149011612f * cos(s_4 * 0.27000001072883606f + t_5 * 0.31000000238418579f));
}

fn threadColor_0( s_5 : f32,  h_4 : f32) -> vec3<f32>
{
    var _S129 : f32 = colony_0.w;
    var inner_0 : f32 = saturate((s_5 - _S129) / (colony_0.z - _S129));
    return mix(mix(mix(vec3<f32>(0.059999998658895493f, 0.30000001192092896f, 1.0f), vec3<f32>(0.15999999642372131f, 0.80000001192092896f, 0.94999998807907104f), vec3<f32>(h_4)), vec3<f32>(0.62000000476837158f, 0.25999999046325684f, 1.0f), vec3<f32>((smoothstep(0.15000000596046448f, 0.75f, inner_0) * 0.80000001192092896f))), vec3<f32>(3.4000000953674316f, 0.94999998807907104f, 0.23999999463558197f), vec3<f32>(smoothstep(0.55000001192092896f, 0.94999998807907104f, inner_0)));
}

fn signal_0( s_6 : f32) -> f32
{
    var d_4 : f32 = fract((water_0.deep_0.w * 8.5f - s_6) / 46.0f) * 46.0f;
    return exp(- d_4 * 0.41999998688697815f) * smoothstep(0.0f, 0.34999999403953552f, d_4) + 1.1499999761581421f * exp(- pow((d_4 - 1.0f) * 1.6000000238418579f, 2.0f));
}

@vertex
fn stem(@builtin(vertex_index) id_7 : u32) -> Soft_0
{
    var q_3 : u32 = id_7 % u32(6);
    var _S130 : u32 = id_7 / u32(6);
    var _S131 : bool;
    if(q_3 == u32(1))
    {
        _S131 = true;
    }
    else
    {
        _S131 = q_3 == u32(2);
    }
    if(_S131)
    {
        _S131 = true;
    }
    else
    {
        _S131 = q_3 == u32(4);
    }
    var _S132 : u32;
    if(_S131)
    {
        _S132 = u32(1);
    }
    else
    {
        _S132 = u32(0);
    }
    var s_7 : f32 = f32(_S130 + _S132) * 0.05000000074505806f;
    var r_10 : Ribbon_0;
    r_10.p_10 = threadAt_0(s_7);
    r_10.half_1 = 0.008500000461935997f;
    r_10.along_0 = s_7;
    r_10.color_3 = vec4<f32>(threadColor_0(s_7, 0.40000000596046448f) * vec3<f32>((0.89999997615814209f + 7.5f * signal_0(s_7))) * vec3<f32>(water_0.spiral_0.w), 0.25f);
    var _S133 : Ribbon_0 = r_10;
    var _S134 : vec3<f32> = normalize(threadAt_0(s_7 + 0.05000000074505806f) - threadAt_0(s_7 - 0.05000000074505806f));
    if(q_3 == u32(2))
    {
        _S131 = true;
    }
    else
    {
        _S131 = q_3 == u32(4);
    }
    if(_S131)
    {
        _S131 = true;
    }
    else
    {
        _S131 = q_3 == u32(5);
    }
    var _S135 : f32;
    if(_S131)
    {
        _S135 = 1.0f;
    }
    else
    {
        _S135 = -1.0f;
    }
    return ribbon_0(_S133, _S134, _S135);
}

@vertex
fn zooid(@builtin(vertex_index) id_8 : u32, @builtin(instance_index) k_4 : u32) -> Soft_0
{
    var _S136 : f32 = f32(k_4);
    var s_8 : f32 = (_S136 + 0.5f) * 0.035999998450279236f;
    if((s_8 > (colony_0.z)))
    {
        return _S1;
    }
    var h_5 : vec3<f32> = hash3_0(k_4 + u32(5003));
    var dir_0 : vec3<f32> = normalize(threadAt_0(s_8 + 0.05000000074505806f) - threadAt_0(s_8 - 0.05000000074505806f));
    var x_8 : vec3<f32> = normalize(cross(dir_0, vec3<f32>(0.10000000149011612f, 1.0f, 0.20000000298023224f)));
    var _S137 : f32 = h_5.x;
    var a_10 : f32 = _S136 * 2.3999600410461426f + _S137 * 0.69999998807907104f;
    var _S138 : f32 = h_5.y;
    var p_11 : vec3<f32> = threadAt_0(s_8) + (x_8 * vec3<f32>(cos(a_10)) + cross(x_8, dir_0) * vec3<f32>(sin(a_10))) * vec3<f32>((0.02199999988079071f + 0.029999999329447746f * _S138));
    var polyp_0 : bool = (k_4 % u32(7)) == u32(3);
    var _S139 : f32;
    if(polyp_0)
    {
        _S139 = 0.012000000104308128f;
    }
    else
    {
        _S139 = mix(0.016000000759959221f, 0.034000001847743988f, h_5.z);
    }
    var b_5 : Bokeh_0 = disc_0(p_11, _S139);
    var _S140 : f32 = b_5.clip_3.w;
    if((_S140 < 0.059999998658895493f))
    {
        return _S1;
    }
    var range_4 : f32 = distance(p_11, frame_0.eye_0.xyz);
    var c_7 : vec3<f32>;
    if(polyp_0)
    {
        c_7 = vec3<f32>(1.0f, 0.30000001192092896f, 0.10000000149011612f) * vec3<f32>(2.5999999046325684f);
    }
    else
    {
        c_7 = threadColor_0(s_8, _S138) * vec3<f32>(0.94999998807907104f);
    }
    var c_8 : vec3<f32> = c_7 * vec3<f32>(((0.41999998688697815f + 5.1999998092651367f * signal_0(s_8)) * water_0.spiral_0.w));
    var o_1 : Soft_0;
    var _S141 : vec2<f32> = corner_0(id_8);
    o_1.uv_0 = _S141;
    o_1.clip_0 = b_5.clip_3;
    var _S142 : vec2<f32> = b_5.clip_3.xy + _S141 * b_5.half_0 * vec2<f32>(_S140);
    o_1.clip_0.x = _S142.x;
    o_1.clip_0.y = _S142.y;
    var _S143 : vec3<f32> = c_8 * exp(- vec3<f32>(0.11500000208616257f, 0.056000001728534698f, 0.035999998450279236f) * vec3<f32>(range_4));
    if(polyp_0)
    {
        _S139 = 0.30000001192092896f;
    }
    else
    {
        _S139 = 0.11999999731779099f;
    }
    o_1.color_0 = vec4<f32>(_S143, _S139) * vec4<f32>(b_5.gain_0) * vec4<f32>(smoothstep(0.059999998658895493f, 0.40000000596046448f, _S140));
    if(polyp_0)
    {
        _S139 = 1.0f;
    }
    else
    {
        _S139 = 0.0f;
    }
    o_1.data_1 = vec4<f32>(b_5.blur_0, 0.05000000074505806f, _S139, _S137);
    return o_1;
}

struct pixelOutput_5
{
    @location(0) output_5 : vec4<f32>,
};

struct pixelInput_5
{
    @location(0) uv_6 : vec2<f32>,
    @location(1) color_5 : vec4<f32>,
    @location(2) data_5 : vec4<f32>,
};

@fragment
fn clone( _S144 : pixelInput_5, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_5
{
    var r_11 : f32 = length(_S144.uv_6);
    if((r_11 > 1.0f))
    {
        discard;
    }
    var _S145 : f32 = 1.0f - r_11 * r_11;
    var _S146 : vec2<f32> = _S144.uv_6 - vec2<f32>(0.11999999731779099f, 0.20000000298023224f);
    var _S147 : pixelOutput_5 = pixelOutput_5( _S144.color_5 * vec4<f32>(mix(smoothstep(0.41999998688697815f, 0.86000001430511475f, r_11) * (1.0f - smoothstep(0.86000001430511475f, 1.0f, r_11)) * 1.5f + 0.10000000149011612f * _S145 + 0.89999997615814209f * exp(-26.0f * dot(_S146, _S146)), exp(-3.0f * r_11 * r_11) * _S145 * 2.2000000476837158f, max(_S144.data_5.z, smoothstep(0.34999999403953552f, 0.80000001192092896f, _S144.data_5.x)))) * vec4<f32>(soften_0(clip_10, _S144.data_5.y)) );
    return _S147;
}

fn lurePoint_0( s_9 : f32,  h_6 : vec3<f32>,  u_2 : f32) -> vec3<f32>
{
    var _S148 : f32 = h_6.x;
    var lag_1 : f32 = water_0.clock_0.x * 0.55000001192092896f - u_2 * 2.5999999046325684f + s_9 * 0.55000001192092896f;
    var _S149 : f32 = 0.34000000357627869f * u_2 * u_2;
    return threadAt_0(s_9) + vec3<f32>(_S149 * sin(lag_1 + h_6.y * 2.0f), - mix(0.69999998807907104f, 2.9000000953674316f, _S148 * _S148) * (u_2 - 0.10000000149011612f * u_2 * u_2), _S149 * cos(lag_1 * 0.80000001192092896f + h_6.z * 2.0f));
}

@vertex
fn lure(@builtin(vertex_index) id_9 : u32, @builtin(instance_index) k_5 : u32) -> Soft_0
{
    var s_10 : f32 = (f32(k_5) + 0.5f) * 0.085000000894069672f;
    if((s_10 > (colony_0.z)))
    {
        return _S1;
    }
    var h_7 : vec3<f32> = hash3_0(k_5 + u32(70001));
    var q_4 : u32 = id_9 % u32(6);
    var _S150 : u32 = id_9 / u32(6);
    var _S151 : bool;
    if(q_4 == u32(1))
    {
        _S151 = true;
    }
    else
    {
        _S151 = q_4 == u32(2);
    }
    if(_S151)
    {
        _S151 = true;
    }
    else
    {
        _S151 = q_4 == u32(4);
    }
    var _S152 : u32;
    if(_S151)
    {
        _S152 = u32(1);
    }
    else
    {
        _S152 = u32(0);
    }
    var u_3 : f32 = f32(_S150 + _S152) / 26.0f;
    var r_12 : Ribbon_0;
    r_12.p_10 = lurePoint_0(s_10, h_7, u_3);
    r_12.half_1 = 0.002099999925121665f;
    r_12.along_0 = u_3;
    var bead_0 : f32 = pow(saturate(0.5f + 0.5f * sin(u_3 * 70.0f + h_7.y * 6.0f)), 6.0f);
    r_12.color_3 = vec4<f32>(mix(threadColor_0(s_10, h_7.z), vec3<f32>(1.0f, 0.34000000357627869f, 0.15999999642372131f), vec3<f32>((0.55000001192092896f * bead_0))) * vec3<f32>((1.5f + 2.4000000953674316f * bead_0)) * vec3<f32>((0.40000000596046448f + 4.1999998092651367f * signal_0(s_10 - u_3 * 1.3999999761581421f))) * vec3<f32>((1.0f - 0.80000001192092896f * u_3)) * vec3<f32>(water_0.spiral_0.w), 0.05000000074505806f);
    var _S153 : Ribbon_0 = r_12;
    var _S154 : vec3<f32> = normalize(lurePoint_0(s_10, h_7, u_3 + 0.019999999552965164f) - lurePoint_0(s_10, h_7, u_3 - 0.019999999552965164f));
    if(q_4 == u32(2))
    {
        _S151 = true;
    }
    else
    {
        _S151 = q_4 == u32(4);
    }
    if(_S151)
    {
        _S151 = true;
    }
    else
    {
        _S151 = q_4 == u32(5);
    }
    var _S155 : f32;
    if(_S151)
    {
        _S155 = 1.0f;
    }
    else
    {
        _S155 = -1.0f;
    }
    return ribbon_0(_S153, _S154, _S155);
}

@vertex
fn star(@builtin(vertex_index) id_10 : u32, @builtin(instance_index) k_6 : u32) -> Soft_0
{
    var h_8 : vec3<f32> = hash3_0(k_6 + u32(400009));
    var g_3 : vec3<f32> = hash3_0(k_6 + u32(800011));
    var t_6 : f32 = water_0.clock_0.x;
    var r_13 : f32 = 1.0f + 21.0f * pow(h_8.x, 0.77999997138977051f);
    var a_11 : f32 = 6.2831854820251465f * h_8.y + t_6 * 0.05000000074505806f / (1.0f + 0.11999999731779099f * r_13);
    var a_12 : f32 = a_11 - 0.55000001192092896f * sin(a_11 - r_13 * 6.2831854820251465f / 1.3200000524520874f) * (1.0f - smoothstep(6.0f, 11.0f, r_13));
    var _S156 : f32 = g_3.x;
    var _S157 : f32 = g_3.y;
    var p_12 : vec3<f32> = water_0.spiral_0.xyz + vec3<f32>(r_13 * cos(a_12), (_S156 + _S157 + hash3_0(k_6).x - 1.5f) * (0.5f + 0.090000003576278687f * r_13) * 1.5f, r_13 * sin(a_12));
    var range_5 : f32 = distance(p_12, frame_0.eye_0.xyz);
    var magnitude_0 : f32 = pow(g_3.z, 9.0f);
    var _S158 : f32 = h_8.z;
    var twinkle_0 : f32 = 0.34999999403953552f + 0.64999997615814209f * pow(0.5f + 0.5f * sin(t_6 * (0.69999998807907104f + 2.4000000953674316f * _S157) + 6.2831854820251465f * _S158), 3.0f);
    var _S159 : f32 = colony_0.z;
    var sweep_0 : f32 = signal_0(_S159 - r_13 / 8.0f * (_S159 - colony_0.w) * (r_13 / 8.0f));
    var b_6 : Bokeh_0 = disc_0(p_12, mix(0.002199999988079071f, 0.008500000461935997f, magnitude_0));
    var _S160 : f32 = b_6.clip_3.w;
    if((_S160 < 0.10000000149011612f))
    {
        return _S1;
    }
    var c_9 : vec3<f32> = mix(mix(vec3<f32>(0.10000000149011612f, 0.41999998688697815f, 1.0f), vec3<f32>(0.34999999403953552f, 0.94999998807907104f, 1.0f), vec3<f32>(_S158)), vec3<f32>(1.2999999523162842f, 0.55000001192092896f, 0.25f), vec3<f32>(max(step(0.89999997615814209f, _S156), 1.0f - smoothstep(1.5f, 5.0f, r_13) * 0.94999998807907104f - 0.05000000074505806f))) * vec3<f32>(((8.0f + 60.0f * magnitude_0) * twinkle_0 * (1.0f + 1.3999999761581421f * sweep_0) * water_0.spiral_0.w * smoothstep(1.5f, 4.5f, range_5)));
    var s_11 : Soft_0;
    var _S161 : vec2<f32> = corner_0(id_10);
    s_11.uv_0 = _S161;
    s_11.clip_0 = b_6.clip_3;
    var _S162 : vec2<f32> = b_6.clip_3.xy + _S161 * b_6.half_0 * vec2<f32>(_S160);
    s_11.clip_0.x = _S162.x;
    s_11.clip_0.y = _S162.y;
    s_11.color_0 = vec4<f32>(c_9 * exp(- vec3<f32>(0.11500000208616257f, 0.056000001728534698f, 0.035999998450279236f) * vec3<f32>(range_5) * vec3<f32>(0.69999998807907104f)), 0.0f) * vec4<f32>(b_6.gain_0);
    s_11.data_1 = vec4<f32>(b_6.blur_0, 0.05000000074505806f, 0.0f, 0.0f);
    return s_11;
}
