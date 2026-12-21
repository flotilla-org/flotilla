struct Transform_std140_0
{
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
};

struct SceneLighting_std140_0
{
    @align(16) strips_0 : u32,
    @align(4) fill_0 : u32,
    @align(8) vehicles_0 : u32,
    @align(4) sky_0 : u32,
};

struct Frame_std140_0
{
    @align(16) camera_0 : Transform_std140_0,
    @align(16) inverseCamera_0 : Transform_std140_0,
    @align(16) light_0 : Transform_std140_0,
    @align(16) eye_0 : vec4<f32>,
    @align(16) sun_0 : vec4<f32>,
    @align(16) motion_0 : vec4<f32>,
    @align(16) patchControls_0 : vec4<f32>,
    @align(16) optics_0 : vec4<f32>,
    @align(16) shaft_0 : vec4<f32>,
    @align(16) crop_0 : vec4<f32>,
    @align(16) aperture_0 : vec4<f32>,
    @align(16) course_0 : vec4<f32>,
    @align(16) route_0 : array<vec4<f32>, i32(64)>,
    @align(16) lighting_0 : SceneLighting_std140_0,
    @align(16) rings_0 : array<vec4<f32>, i32(4)>,
    @align(16) centers_0 : array<vec4<f32>, i32(2)>,
    @align(16) lateral_0 : vec4<f32>,
    @align(16) livery_0 : array<vec4<f32>, i32(2)>,
    @align(16) surface_0 : array<vec4<f32>, i32(2)>,
    @align(16) detail_0 : array<vec4<f32>, i32(2)>,
    @align(16) grade_0 : vec4<f32>,
    @align(16) equipmentFinish_0 : vec4<f32>,
};

@binding(0) @group(0) var<uniform> frame_0 : Frame_std140_0;
struct DiscHit_std430_0
{
    @align(16) paintDepth_0 : vec4<f32>,
    @align(16) normalValid_0 : vec4<f32>,
};

@binding(3) @group(1) var<storage, read> resolvedDiscs_0 : array<DiscHit_std430_0>;

@binding(8) @group(0) var displayMap_0 : texture_2d<f32>;

@binding(4) @group(0) var facingFilter_0 : sampler;

@binding(3) @group(0) var facingMap_0 : texture_2d<f32>;

struct RoadVehicle_std430_0
{
    @align(16) center_0 : vec4<f32>,
    @align(16) axle_0 : vec4<f32>,
};

@binding(7) @group(0) var<storage, read> vehicles_1 : array<RoadVehicle_std430_0>;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

struct Receiver_std430_0
{
    @align(16) sliders_0 : array<vec4<f32>, i32(5)>,
    @align(16) dials_0 : array<vec4<f32>, i32(4)>,
    @align(16) banks_0 : array<vec4<f32>, i32(2)>,
    @align(16) padExtent_0 : vec4<f32>,
};

@binding(5) @group(0) var<storage, read> receivers_0 : array<Receiver_std430_0>;

struct StripLight_std430_0
{
    @align(16) center_1 : vec4<f32>,
    @align(16) across_0 : vec4<f32>,
    @align(16) radiance_0 : vec4<f32>,
};

@binding(6) @group(0) var<storage, read> strips_1 : array<StripLight_std430_0>;

struct ScreenPoint_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

@vertex
fn screen(@builtin(vertex_index) id_0 : u32) -> ScreenPoint_0
{
    var s_0 : ScreenPoint_0;
    var _S1 : vec2<f32> = vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_0.ndc_0 = _S1;
    s_0.clip_0 = vec4<f32>(_S1, 1.0f, 1.0f);
    return s_0;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn captured_0( uv_0 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S2 : vec2<f32> = uv_0;
    _S2[i32(1)] = clamp(uv_0.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S2), (0.0f)));
}

fn environmentClear_0( ray_0 : vec3<f32>,  roughness_0 : f32) -> vec3<f32>
{
    var _S3 : f32 = - abs(ray_0.y);
    var _S4 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S3 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S3 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S4 * _S4 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S4)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn aggregateNoise_0( q_0 : vec2<f32>) -> f32
{
    var _S5 : vec2<i32> = vec2<i32>(floor(q_0));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S5.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S5.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var value_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var _S6 : vec2<f32> = smoothstep(vec2<f32>(0.0f), vec2<f32>(1.0f), fract(q_0));
    var _S7 : f32 = _S6.x;
    return mix(mix(value_0.x, value_0.y, _S7), mix(value_0.z, value_0.w, _S7), _S6.y) - 0.5f;
}

fn seaSky_0( ray_1 : vec3<f32>,  rough_0 : f32,  clear_0 : vec3<f32>) -> vec3<f32>
{
    var _S8 : f32 = ray_1.y;
    if((_S8 <= 0.0099999997764825821f))
    {
        return clear_0;
    }
    var _S9 : f32 = _S8 + 0.14000000059604645f;
    var p_1 : vec2<f32> = ray_1.xz * vec2<f32>(2.7000000476837158f, 6.0f) / vec2<f32>(_S9);
    var _S10 : f32 = max(rough_0 * 0.02199999988079071f, frame_0.motion_0.w) / _S9;
    var p_2 : vec2<f32> = p_1 + vec2<f32>(1.2999999523162842f) * vec2<f32>(aggregateNoise_0(p_1 * vec2<f32>(0.36000001430511475f)), aggregateNoise_0(p_1 * vec2<f32>(0.40999999642372131f) + vec2<f32>(39.0f)));
    if((rough_0 >= 0.47999998927116394f))
    {
        return mix(clear_0, vec3<f32>(0.18999999761581421f, 0.10199999809265137f, 0.15399999916553497f) + vec3<f32>(0.75999999046325684f, 0.31000000238418579f, 0.14000000059604645f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)), vec3<f32>((0.46000000834465027f * smoothstep(0.035000000149011612f, 0.31999999284744263f, _S8) * smoothstep(-0.36000001430511475f, 0.4699999988079071f, aggregateNoise_0(p_2)))));
    }
    var _S11 : vec2<f32> = vec2<f32>(2.2300000190734863f);
    var _S12 : vec2<f32> = vec2<f32>(31.0f);
    var density_0 : f32 = aggregateNoise_0(p_2) + 0.56999999284744263f * aggregateNoise_0(p_2 * _S11 + _S12);
    var _S13 : vec2<f32> = p_2 + frame_0.sun_0.xz * vec2<f32>(0.15999999642372131f);
    var edge_0 : f32 = aggregateNoise_0(_S13) + 0.56999999284744263f * aggregateNoise_0(_S13 * _S11 + _S12) - density_0;
    var q_1 : vec2<f32> = p_2 * vec2<f32>(4.4499998092651367f);
    var i_0 : i32 = i32(0);
    var weight_0 : f32 = 0.31000000238418579f;
    var footprint_0 : f32 = _S10;
    var density_1 : f32 = density_0;
    loop
    {
        if((i_0 < i32(3)))
        {
        }
        else
        {
            break;
        }
        var density_2 : f32 = density_1 + weight_0 * aggregateNoise_0(q_1) * (1.0f - smoothstep(0.004999999888241291f, 0.029999999329447746f, footprint_0));
        var _S14 : f32 = q_1.x;
        var _S15 : f32 = q_1.y;
        var _S16 : vec2<f32> = vec2<f32>(_S14 * 0.80000001192092896f - _S15 * 0.60000002384185791f, _S15 * 0.80000001192092896f + _S14 * 0.60000002384185791f) * vec2<f32>(2.119999885559082f);
        var footprint_1 : f32 = footprint_0 * 2.0f;
        var weight_1 : f32 = weight_0 * 0.51999998092651367f;
        var _S17 : i32 = i_0 + i32(1);
        q_1 = _S16;
        i_0 = _S17;
        weight_0 = weight_1;
        footprint_0 = footprint_1;
        density_1 = density_2;
    }
    var _S18 : f32 = rough_0 * 0.40000000596046448f;
    var _S19 : vec3<f32> = vec3<f32>(saturate(0.41999998688697815f - 1.7000000476837158f * edge_0 - 0.51999998092651367f * density_1));
    return mix(clear_0, mix(vec3<f32>(0.064999997615814209f, 0.048999998718500137f, 0.13400000333786011f), vec3<f32>(0.52999997138977051f, 0.2199999988079071f, 0.18000000715255737f), _S19) + vec3<f32>(1.7999999523162842f, 0.68000000715255737f, 0.25999999046325684f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)) * _S19, vec3<f32>((smoothstep(0.004999999888241291f, 0.18999999761581421f, _S8) * smoothstep(0.004999999888241291f - _S18, 0.36000001430511475f + _S18, density_1) * 0.82999998331069946f)));
}

fn environment_0( ray_2 : vec3<f32>,  roughness_1 : f32) -> vec3<f32>
{
    var _S20 : vec3<f32> = environmentClear_0(ray_2, roughness_1);
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        return mix(vec3<f32>(0.045000001788139343f, 0.17000000178813934f, 0.43999999761581421f), vec3<f32>(0.68999999761581421f, 0.86000001430511475f, 1.0399999618530273f), vec3<f32>(exp(-4.5999999046325684f * abs(ray_2.y)))) + vec3<f32>(1.3500000238418579f, 1.0199999809265137f, 0.62000000476837158f) * vec3<f32>(pow(saturate(dot(ray_2, frame_0.sun_0.xyz)), 9.0f)) + vec3<f32>(0.14000000059604645f, 0.10000000149011612f, 0.059999998658895493f) * _S20;
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        return seaSky_0(ray_2, roughness_1, _S20);
    }
    return _S20;
}

fn skyline_0( ray_3 : vec3<f32>,  blur_0 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_3, blur_0);
    var _S21 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S21 = true;
    }
    else
    {
        _S21 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S21)
    {
        _S21 = true;
    }
    else
    {
        _S21 = ((ray_3.y) > 0.31999999284744263f);
    }
    if(_S21)
    {
        _S21 = true;
    }
    else
    {
        _S21 = ((ray_3.y) < -0.090000003576278687f);
    }
    if(_S21)
    {
        return color_0;
    }
    var _S22 : f32 = atan2(ray_3.x, ray_3.z);
    var _S23 : f32 = exp(-4.0f * length(ray_3 - frame_0.sun_0.xyz));
    var _S24 : f32 = frame_0.motion_0.w + 0.18000000715255737f * blur_0;
    var _S25 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S22 + 0.64999997615814209f * sin(8.0f * _S22))) + 0.028000000864267349f * abs(sin(17.0f * _S22))) - 0.017999999225139618f * abs(sin(69.0f * _S22 + 0.89999997615814209f * sin(31.0f * _S22))) - 0.008999999612569809f * abs(sin(180.0f * _S22 + 1.3999999761581421f * sin(113.0f * _S22)));
    var _S26 : f32 = ray_3.y;
    var _S27 : f32 = max(0.0f, _S25 - _S26);
    var _S28 : f32 = 31.0f * _S26;
    var _S29 : f32 = _S22 + _S27 * (0.37999999523162842f * sin(9.0f * _S22) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S22 + _S28);
    const _S30 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S31 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S32 : f32 = 0.31999999284744263f * _S23;
    var _S33 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S26);
    var _S34 : f32 = _S22 + 1.7359999418258667f;
    var _S35 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S34 + 0.64999997615814209f * sin(8.0f * _S34))) + 0.028000000864267349f * abs(sin(17.0f * _S34))) - 0.017999999225139618f * abs(sin(69.0f * _S34 + 0.89999997615814209f * sin(31.0f * _S34))) - 0.008999999612569809f * abs(sin(180.0f * _S34 + 1.3999999761581421f * sin(113.0f * _S34)));
    var _S36 : f32 = max(0.0f, _S35 - _S26);
    var _S37 : f32 = _S34 + _S36 * (0.37999999523162842f * sin(9.0f * _S34) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S34 + _S28);
    return mix(mix(color_0, mix(_S30, _S31, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S29 + 0.64999997615814209f * sin(83.0f * _S29)) + 0.49000000953674316f * sin(138.0f * _S29 - 62.0f * _S27) + 0.20999999344348907f * sin(351.0f * _S29 + 93.0f * _S27)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S32 + 1.9500000476837158f * _S27)) * (1.0f - smoothstep(_S25 - _S24, _S25 + _S24, _S26)) * _S33))), mix(_S30, _S31, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S37 + 0.64999997615814209f * sin(83.0f * _S37)) + 0.49000000953674316f * sin(138.0f * _S37 - 62.0f * _S36) + 0.20999999344348907f * sin(351.0f * _S37 + 93.0f * _S36)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S32 + 1.9500000476837158f * _S36)) * (1.0f - smoothstep(_S35 - _S24, _S35 + _S24, _S26)) * _S33)));
}

fn wakeBounce_0( p_3 : vec3<f32>,  ray_4 : vec3<f32>,  rough_1 : f32) -> vec4<f32>
{
    var _S38 : f32 = ray_4.y;
    if((_S38 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S39 : f32 = - _S38;
    var _S40 : f32 = max(0.035000000149011612f, _S39);
    var _S41 : f32 = p_3.y;
    var t_0 : f32 = max(0.0f, _S41) / _S40;
    var i_1 : i32 = i32(0);
    loop
    {
        if((i_1 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S42 : f32 = mix(t_0, max(0.0f, _S41 - captured_0(vec2<f32>(0.5f) + (p_3.xz + ray_4.xz * vec2<f32>(t_0)) / vec2<f32>(16.0f), 0.5f).z) / _S40, 0.67000001668930054f);
        var _S43 : i32 = i_1 + i32(1);
        t_0 = _S42;
        i_1 = _S43;
    }
    var q_2 : vec2<f32> = p_3.xz + ray_4.xz * vec2<f32>(t_0);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S39) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_2.x), abs(q_2.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_1 : vec2<f32> = vec2<f32>(0.5f) + q_2 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_0 * rough_1 * rough_1 * 0.017999999225139618f), 0.0f);
    var _S44 : vec2<f32> = w_1.yx;
    var water_0 : vec4<f32> = (captured_0(uv_1, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_1 + w_1, 0.5f) + captured_0(uv_1 - w_1, 0.5f)) + (captured_0(uv_1 + _S44, 0.5f) + captured_0(uv_1 - _S44, 0.5f))) * vec4<f32>(0.125f);
    var _S45 : vec2<f32> = water_0.xy;
    var n_0 : vec3<f32> = vec3<f32>(water_0.x, sqrt(saturate(1.0f - dot(_S45, _S45))), water_0.y);
    var r_0 : vec3<f32> = reflect(ray_4, n_0);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_0, rough_1), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_0, ray_4)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_0, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_0.w * 1.4199999570846558f))), mask_0);
}

fn laneAt_0( p_4 : vec3<f32>) -> u32
{
    var _S46 : u32;
    if(((dot(frame_0.lateral_0.xyz, p_4 - vec3<f32>(0.5f) * (frame_0.centers_0[i32(0)].xyz + frame_0.centers_0[i32(1)].xyz))) > 0.0f))
    {
        _S46 = u32(1);
    }
    else
    {
        _S46 = u32(0);
    }
    return _S46;
}

fn longitudinal_0() -> vec3<f32>
{
    return cross(frame_0.lateral_0.xyz, vec3<f32>(0.0f, 1.0f, 0.0f));
}

fn flankUV_0( local_0 : vec3<f32>,  lane_0 : u32) -> vec2<f32>
{
    return vec2<f32>(0.5f, 0.25f + 0.5f * f32(lane_0)) + vec2<f32>(0.20000000298023224f) * vec2<f32>(dot(local_0, longitudinal_0()), - local_0.y);
}

fn otherVehicle_0( p_5 : vec3<f32>,  ray_5 : vec3<f32>,  rough_2 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_5);
    var _S47 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S47 * vec3<f32>(farDepth_0);
    var cosine_0 : f32 = - dot(inward_0, ray_5);
    if((cosine_0 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_5 - frame_0.centers_0[target_0].xyz;
    var distance_0 : f32 = dot(offset_1, inward_0);
    var step_0 : vec3<f32> = ray_5 / vec3<f32>(cosine_0);
    var hit_0 : vec3<f32> = offset_1 + step_0 * vec3<f32>((distance_0 - 1.0f));
    var crossed_0 : bool;
    if(((abs(hit_0.y)) > 1.6499999761581421f))
    {
        crossed_0 = true;
    }
    else
    {
        crossed_0 = ((abs(dot(hit_0, longitudinal_0()))) > 3.5999999046325684f);
    }
    if(crossed_0)
    {
        return vec4<f32>(0.0f);
    }
    var i_2 : i32 = i32(0);
    farDepth_0 = 1.6499999761581421f;
    loop
    {
        if((i_2 < i32(12)))
        {
        }
        else
        {
            crossed_0 = false;
            break;
        }
        var farDepth_1 : f32 = farDepth_0 - 0.15000000596046448f;
        var local_1 : vec3<f32> = offset_1 + step_0 * vec3<f32>((distance_0 - farDepth_1));
        if(((abs(local_1.y)) > 1.2400000095367432f))
        {
            crossed_0 = true;
        }
        else
        {
            crossed_0 = ((abs(dot(local_1, longitudinal_0()))) > 2.4900000095367432f);
        }
        if(crossed_0)
        {
            i_2 = i_2 + i32(1);
            farDepth_0 = farDepth_1;
            continue;
        }
        if(((captured_0(flankUV_0(local_1, target_0), 0.0f).w - 2.0f) >= farDepth_1))
        {
            crossed_0 = true;
            farDepth_0 = farDepth_1;
            break;
        }
        i_2 = i_2 + i32(1);
        farDepth_0 = farDepth_1;
    }
    if(!crossed_0)
    {
        return vec4<f32>(0.0f);
    }
    var nearDepth_0 : f32 = farDepth_0 + 0.15000000596046448f;
    i_2 = i32(0);
    loop
    {
        if((i_2 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var mid_0 : f32 = 0.5f * (nearDepth_0 + farDepth_0);
        if(((captured_0(flankUV_0(offset_1 + step_0 * vec3<f32>((distance_0 - mid_0)), target_0), 0.0f).w - 2.0f) < mid_0))
        {
            nearDepth_0 = mid_0;
        }
        else
        {
            farDepth_0 = mid_0;
        }
        i_2 = i_2 + i32(1);
    }
    var _S48 : f32 = distance_0 - farDepth_0;
    var _S49 : vec3<f32> = step_0 * vec3<f32>(_S48);
    var _S50 : vec2<f32> = flankUV_0(offset_1 + _S49, target_0);
    var transmission_0 : f32;
    var j_0 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S51 : vec3<f32> = p_5 + _S49;
        transmission_0 = 1.0f;
        j_0 = i32(1);
        loop
        {
            if((j_0 <= i32(4)))
            {
            }
            else
            {
                break;
            }
            var point_0 : vec3<f32> = mix(p_5, _S51, vec3<f32>((f32(j_0) * 0.25f)));
            var _S52 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_0.y - captured_0(vec2<f32>(0.5f) + point_0.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S53 : i32 = j_0 + i32(1);
            transmission_0 = _S52;
            j_0 = _S53;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S54 : f32 = clamp(0.026000000536441803f * rough_2 * rough_2 * _S48 / cosine_0, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S55 : vec4<f32> = vec4<f32>(0.0f);
    j_0 = i32(-1);
    var sum_0 : vec4<f32> = _S55;
    loop
    {
        if((j_0 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var k_0 : i32 = i32(-1);
        loop
        {
            if((k_0 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var tap_0 : vec4<f32> = captured_0(_S50 + vec2<f32>(f32(j_0), f32(k_0)) * vec2<f32>(_S54), 0.0f);
            if(j_0 == i32(0))
            {
                farDepth_0 = 2.0f;
            }
            else
            {
                farDepth_0 = 1.0f;
            }
            if(k_0 == i32(0))
            {
                nearDepth_0 = 2.0f;
            }
            else
            {
                nearDepth_0 = 1.0f;
            }
            var sum_1 : vec4<f32> = sum_0 + vec4<f32>((farDepth_0 * nearDepth_0)) * vec4<f32>(tap_0.xyz, saturate(tap_0.w));
            k_0 = k_0 + i32(1);
            sum_0 = sum_1;
        }
        j_0 = j_0 + i32(1);
    }
    var _S56 : f32 = sum_0.w;
    return vec4<f32>(sum_0.xyz / vec3<f32>(max(1.0f, _S56)), transmission_0 * _S56 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_0));
}

fn mineralSurface_0( p_6 : vec3<f32>,  footprint_2 : f32,  rock_0 : bool,  paint_0 : ptr<function, vec3<f32>>,  n_1 : ptr<function, vec3<f32>>,  rough_3 : ptr<function, f32>)
{
    var _S57 : f32 = p_6.x;
    var _S58 : f32 = p_6.y;
    var _S59 : f32 = p_6.z;
    var a_0 : vec2<f32> = vec2<f32>(_S57 + 0.37000000476837158f * _S58, _S59 - 0.8399999737739563f * _S58);
    var b_0 : vec2<f32> = vec2<f32>(_S58 - 0.27000001072883606f * _S57, _S57 + 0.67000001668930054f * _S59);
    var strata_0 : f32 = aggregateNoise_0(b_0 * vec2<f32>(3.2000000476837158f)) + 0.55000001192092896f * aggregateNoise_0(a_0 * vec2<f32>(8.0f));
    var uv_2 : vec2<f32> = a_0 * vec2<f32>(1.0f, 1.2300000190734863f) + vec2<f32>((strata_0 * 0.035000000149011612f));
    var grit_0 : vec2<f32> = vec2<f32>(aggregateNoise_0(uv_2 * vec2<f32>(81.0f)), aggregateNoise_0(b_0 * vec2<f32>(103.0f))) * vec2<f32>((1.0f - smoothstep(0.0030000000260770321f, 0.014000000432133675f, footprint_2)));
    var chips_0 : vec2<f32> = vec2<f32>(0.62999999523162842f) * (vec2<f32>(aggregateNoise_0(uv_2 * vec2<f32>(17.0f)), aggregateNoise_0(b_0 * vec2<f32>(23.0f))) * vec2<f32>((1.0f - smoothstep(0.014000000432133675f, 0.064999997615814209f, footprint_2)))) + vec2<f32>(0.75999999046325684f) * grit_0 + vec2<f32>(0.57999998331069946f) * (vec2<f32>(aggregateNoise_0(a_0 * vec2<f32>(326.0f)), aggregateNoise_0(b_0 * vec2<f32>(452.0f))) * vec2<f32>((1.0f - smoothstep(0.000699999975040555f, 0.0035000001080334187f, footprint_2))));
    var _S60 : f32 = chips_0.x;
    var _S61 : f32 = chips_0.y;
    var change_0 : vec3<f32> = vec3<f32>(_S60, _S61 - _S60 * 0.40000000596046448f, _S61);
    var seam_0 : f32 = (1.0f - smoothstep(0.019999999552965164f, 0.23999999463558197f, abs(sin((_S58 - 0.18999999761581421f * _S57 + 0.12999999523162842f * _S59) * 44.0f + strata_0 * 2.7999999523162842f + _S61 * 0.64999997615814209f)))) * (1.0f - smoothstep(0.0060000000521540642f, 0.039999999105930328f, footprint_2));
    if(rock_0)
    {
        change_0[i32(1)] = change_0[i32(1)] + 0.18999999761581421f * seam_0;
        var _S62 : vec3<f32> = (*paint_0) * vec3<f32>((1.0f - 0.37999999523162842f * seam_0));
        (*paint_0) = _S62;
        (*paint_0) = _S62 + vec3<f32>(0.18999999761581421f, 0.15999999642372131f, 0.11999999731779099f) * vec3<f32>(smoothstep(0.27000001072883606f, 0.55000001192092896f, strata_0 + grit_0.y * 0.36000001430511475f)) * vec3<f32>(saturate((*n_1).y + 0.30000001192092896f));
    }
    var _S63 : vec3<f32> = (*n_1);
    var _S64 : vec3<f32> = change_0 - (*n_1) * vec3<f32>(dot((*n_1), change_0));
    var _S65 : f32;
    if(rock_0)
    {
        _S65 = 0.55000001192092896f;
    }
    else
    {
        _S65 = 0.72000002861022949f;
    }
    (*n_1) = normalize(_S63 + _S64 * vec3<f32>(_S65));
    (*paint_0) = (*paint_0) * vec3<f32>(clamp(0.81999999284744263f + 0.38999998569488525f * strata_0 + 0.8399999737739563f * _S60 + 0.55000001192092896f * _S61, 0.18000000715255737f, 1.6799999475479126f));
    (*rough_3) = clamp((*rough_3) + 0.23000000417232513f * _S61, 0.51999998092651367f, 0.99000000953674316f);
    return;
}

fn roadSky_0( position_0 : vec2<f32>) -> f32
{
    var i_3 : u32 = u32(0);
    var sky_1 : f32 = 1.0f;
    loop
    {
        if((i_3 < (frame_0.lighting_0.vehicles_0)))
        {
        }
        else
        {
            break;
        }
        var _S66 : vec2<f32> = position_0 - vehicles_1[i_3].center_0.xz;
        var _S67 : RoadVehicle_std430_0 = vehicles_1[i_3];
        var _S68 : vec2<f32> = abs(vec2<f32>(dot(_S66, _S67.axle_0.xy), dot(_S66, vec2<f32>(- _S67.axle_0.y, _S67.axle_0.x)))) - _S67.axle_0.zw;
        var _S69 : vec2<f32> = max(_S68 - vec2<f32>(0.0f, 0.31999999284744263f), vec2<f32>(0.0f));
        var _S70 : vec2<f32> = _S68 * vec2<f32>(5.5f, 4.4000000953674316f);
        var sky_2 : f32 = sky_1 * (1.0f - 0.76999998092651367f * exp2(-7.0f * dot(_S69, _S69))) * (1.0f - 0.92000001668930054f * exp2(- dot(_S70, _S70)));
        i_3 = i_3 + u32(1);
        sky_1 = sky_2;
    }
    return sky_1;
}

fn grain_0( q_3 : vec2<f32>) -> f32
{
    var u_0 : vec2<f32> = fract(q_3);
    var u_1 : vec2<f32> = u_0 * u_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * u_0);
    var h_2 : vec4<f32> = fract(vec4<f32>(dot(floor(q_3), vec2<f32>(0.067110002040863037f, 0.0058400002308189869f))) + vec4<f32>(0.0f, 0.067110002040863037f, 0.0058400002308189869f, 0.072949998080730438f));
    var h_3 : vec4<f32> = fract(h_2 * (h_2 + vec4<f32>(19.190000534057617f)) * vec4<f32>(52.981998443603516f));
    var _S71 : f32 = u_1.x;
    return mix(mix(h_3.x, h_3.y, _S71), mix(h_3.z, h_3.w, _S71), u_1.y) - 0.5f;
}

fn visibility_0( p_7 : vec3<f32>,  n_2 : vec3<f32>) -> f32
{
    var _S72 : Transform_std140_0 = frame_0.light_0;
    var _S73 : vec4<f32> = Transform_apply_0(&(_S72), vec4<f32>(p_7 + vec3<f32>(0.018999999389052391f) * n_2, 1.0f));
    var _S74 : vec2<f32> = _S73.xy;
    var _S75 : vec2<f32> = _S74 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S76 : bool;
    if((any((((abs(_S74)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S76 = true;
    }
    else
    {
        _S76 = ((_S73.z) <= 0.0f);
    }
    if(_S76)
    {
        _S76 = true;
    }
    else
    {
        _S76 = ((_S73.z) >= 1.0f);
    }
    if(_S76)
    {
        return 1.0f;
    }
    var _S77 : f32 = _S73.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S75), (_S77), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn normalVariance_0( n_3 : vec3<f32>,  scale_0 : f32,  limit_0 : f32) -> f32
{
    var _S78 : vec3<f32> = dpdx(n_3);
    var _S79 : vec3<f32> = dpdy(n_3);
    return min(limit_0, scale_0 * (dot(_S78, _S78) + dot(_S79, _S79)));
}

struct Surface_0
{
    @location(0) clip_1 : vec4<f32>,
    @location(0) point_1 : vec4<f32>,
    @location(0) normal_0 : vec4<f32>,
    @location(0) paint_1 : vec4<f32>,
    @location(0) station_0 : vec2<f32>,
    @location(0) transfer_0 : vec4<f32>,
};

fn matter_0( s_1 : Surface_0,  n_4 : vec3<f32>,  v_0 : vec3<f32>,  l_0 : vec3<f32>,  shadow_0 : f32) -> vec3<f32>
{
    var _S80 : f32 = s_1.point_1.w;
    var _S81 : bool = (_S80 > 7.5f);
    var _S82 : f32;
    if(_S81)
    {
        _S82 = saturate(_S80 - 8.0f);
    }
    else
    {
        _S82 = 0.0f;
    }
    var _S83 : f32;
    if(_S81)
    {
        _S83 = 0.0f;
    }
    else
    {
        _S83 = saturate(_S80 - 6.0f);
    }
    var _S84 : f32 = saturate(s_1.paint_1.w);
    var _S85 : f32 = saturate(1.0f - _S83 - _S84 - _S82);
    var _S86 : f32 = s_1.normal_0.w;
    var _S87 : vec3<f32>;
    if(((abs(n_4.z)) < 0.99900001287460327f))
    {
        _S87 = vec3<f32>(0.0f, 0.0f, 1.0f);
    }
    else
    {
        _S87 = vec3<f32>(0.0f, 1.0f, 0.0f);
    }
    var _S88 : vec3<f32> = normalize(cross(n_4, _S87));
    var _S89 : vec3<f32> = cross(_S88, n_4);
    var _S90 : vec3<f32> = normalize(v_0 + l_0);
    var _S91 : f32 = dot(n_4, l_0);
    var _S92 : f32 = saturate(_S91);
    var _S93 : f32 = max(0.0010000000474974513f, dot(n_4, v_0));
    var _S94 : f32 = saturate(dot(n_4, _S90));
    var _S95 : vec2<f32> = mix(vec2<f32>((_S86 * _S86)) * mix(vec2<f32>(1.0f), vec2<f32>(0.51999998092651367f, 1.8500000238418579f), vec2<f32>(_S83)), vec2<f32>(0.054999999701976776f, 0.23000000417232513f) + vec2<f32>(_S86) * vec2<f32>(0.10000000149011612f, 0.31000000238418579f), vec2<f32>(_S82));
    var _S96 : vec2<f32> = sqrt(_S95 * _S95 + vec2<f32>(normalVariance_0(n_4, 0.079999998211860657f, 0.02500000037252903f)));
    var _S97 : f32 = dot(_S90, _S89);
    var _S98 : vec2<f32> = vec2<f32>(_S97, dot(_S90, _S88)) / _S96;
    var _S99 : f32 = max(0.0010000000474974513f, dot(_S98, _S98) + _S94 * _S94);
    var _S100 : f32 = 0.045000001788139343f + 0.95499998331069946f * pow(1.0f - saturate(dot(_S90, v_0)), 5.0f);
    var _S101 : vec3<f32> = s_1.paint_1.xyz;
    var _S102 : f32 = 1.0f - _S93;
    return vec3<f32>(shadow_0) * vec3<f32>(1.6499999761581421f, 1.3200000524520874f, 1.1499999761581421f) * (vec3<f32>((1.0f - _S100)) * _S101 * vec3<f32>(mix(_S92, max(0.0f, _S91 + 0.55000001192092896f) / 2.4024999141693115f, 0.74000000953674316f * _S85)) + vec3<f32>((_S92 * min(5.0f, 3.1400001049041748f * (1.0f / (3.1415929794311523f * _S96.x * _S96.y * _S99 * _S99) * _S100 * 0.5f / max(9.9999997473787516e-05f, _S93 * length(vec3<f32>(_S96 * vec2<f32>(dot(l_0, _S89), dot(l_0, _S88)), _S92)) + _S92 * length(vec3<f32>(_S96 * vec2<f32>(dot(v_0, _S89), dot(v_0, _S88)), _S93)))))))) + environment_0(reflect(- v_0, n_4), _S86) * vec3<f32>((0.039999999105930328f + 0.95999997854232788f * pow(_S102, 5.0f))) * vec3<f32>((0.2199999988079071f + 0.77999997138977051f * _S84)) + sqrt(_S101) * vec3<f32>((0.059999998658895493f + 0.34000000357627869f * _S82 + 0.47999998927116394f * (max(_S82, _S83) * _S102 * _S102 * (1.0f - abs(_S97))) + 0.15999999642372131f * _S85 * (1.0f - _S92))) * vec3<f32>((0.44999998807907104f + 0.55000001192092896f * shadow_0)) + _S101 * vec3<f32>((0.15999999642372131f + 0.23999999463558197f * saturate(n_4.y)));
}

fn deckContact_0( receiver_0 : u32,  p_8 : vec2<f32>,  r_1 : vec3<f32>) -> f32
{
    var _S103 : vec2<f32> = r_1.xz / vec2<f32>(max(0.25f, r_1.y));
    var _S104 : f32 = 1.0f / max(9.9999997473787516e-05f, dot(_S103, _S103));
    var shade_0 : f32 = 0.0f;
    var i_4 : i32 = i32(0);
    loop
    {
        if((i_4 < i32(5)))
        {
        }
        else
        {
            break;
        }
        var _S105 : vec4<f32> = receivers_0[receiver_0].sliders_0[i_4];
        var _S106 : vec2<f32> = p_8 - receivers_0[receiver_0].sliders_0[i_4].xy;
        var _S107 : bool;
        if(((receivers_0[receiver_0].sliders_0[i_4].z) > 0.0f))
        {
            _S107 = (all((((abs(_S106)) < (_S105.zw + vec2<f32>(50.0f))))));
        }
        else
        {
            _S107 = false;
        }
        if(_S107)
        {
            var _S108 : vec2<f32> = _S105.zw;
            var _S109 : vec2<f32> = vec2<f32>(0.0f);
            var _S110 : vec2<f32> = max(abs(_S106) - _S108, _S109);
            var _S111 : vec2<f32> = max(abs(_S106 + vec2<f32>(clamp(- dot(_S106, _S103) * _S104, 4.25f, 10.350000381469727f)) * _S103) - _S108, _S109);
            shade_0 = max(shade_0, 0.20000000298023224f * exp2(- dot(_S110, _S110) / 8.0f) + 0.76999998092651367f * exp2(- dot(_S111, _S111) / 6.0f));
        }
        i_4 = i_4 + i32(1);
    }
    var j_1 : i32 = i32(0);
    loop
    {
        if((j_1 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S112 : f32 = max(0.0f, length(p_8 - receivers_0[receiver_0].dials_0[j_1].xy) - receivers_0[receiver_0].dials_0[j_1].z);
        var _S113 : f32 = receivers_0[receiver_0].dials_0[j_1].w;
        if((_S113 > 0.0f))
        {
            shade_0 = max(shade_0, 0.34999999403953552f * exp2(- _S112 * 8.0f / _S113));
        }
        j_1 = j_1 + i32(1);
    }
    return 1.0f - shade_0;
}

fn bankContact_0( receiver_1 : u32,  p_9 : vec2<f32>) -> f32
{
    var shade_1 : f32 = 0.0f;
    var i_5 : i32 = i32(0);
    loop
    {
        if((i_5 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S114 : vec4<f32> = receivers_0[receiver_1].banks_0[i_5];
        var _S115 : vec2<f32> = receivers_0[receiver_1].banks_0[i_5].zw;
        if((all((((abs(_S115)) > vec2<f32>(0.0f))))))
        {
            var _S116 : vec2<f32>;
            if(i_5 == i32(0))
            {
                _S116 = receivers_0[receiver_1].padExtent_0.xy;
            }
            else
            {
                _S116 = receivers_0[receiver_1].padExtent_0.zw;
            }
            var _S117 : vec2<f32> = p_9 - _S114.xy;
            var _S118 : vec2<f32> = vec2<f32>(0.0f);
            var _S119 : vec2<f32> = max(abs(_S117 - clamp(round(_S117 / _S115), _S118, vec2<f32>(3.0f)) * _S115) - _S116, _S118);
            shade_1 = max(shade_1, 0.4699999988079071f * exp2(- dot(_S119, _S119) / 26.0f));
        }
        i_5 = i_5 + i32(1);
    }
    return 1.0f - shade_1;
}

struct LightPlane_0
{
     centre_0 : vec3<f32>,
     axis_0 : vec3<f32>,
     right_0 : vec3<f32>,
     up_0 : vec3<f32>,
};

fn LightPlane_x24init_0( centre_1 : vec3<f32>,  axis_1 : vec3<f32>,  right_1 : vec3<f32>,  up_1 : vec3<f32>) -> LightPlane_0
{
    var _S120 : LightPlane_0;
    _S120.centre_0 = centre_1;
    _S120.axis_0 = axis_1;
    _S120.right_0 = right_1;
    _S120.up_0 = up_1;
    return _S120;
}

struct Panel_0
{
     centre_2 : vec3<f32>,
     size_0 : vec2<f32>,
     studio_0 : vec3<f32>,
     club_0 : vec3<f32>,
};

fn panelPlane_0( light_1 : Panel_0,  zSign_0 : f32) -> LightPlane_0
{
    var _S121 : vec3<f32> = light_1.centre_2 * vec3<f32>(1.0f, 1.0f, zSign_0);
    var _S122 : vec3<f32> = normalize(_S121 - vec3<f32>(0.0f, 99.0f, 8.0f * zSign_0));
    var _S123 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S122));
    return LightPlane_x24init_0(_S121, _S122, _S123, cross(_S122, _S123));
}

fn panelFlux_0( light_2 : Panel_0,  club_1 : f32) -> vec3<f32>
{
    return mix(light_2.studio_0, light_2.club_0, vec3<f32>(club_1));
}

fn fittedPanel_0( p_10 : vec3<f32>,  r_2 : vec3<f32>,  light_3 : Panel_0,  blur_1 : f32,  club_2 : f32) -> vec3<f32>
{
    var _S124 : LightPlane_0 = panelPlane_0(light_3, -1.0f);
    var _S125 : f32 = dot(_S124.centre_0 - p_10, _S124.axis_0) / max(0.0099999997764825821f, dot(r_2, _S124.axis_0));
    var _S126 : vec3<f32> = p_10 + r_2 * vec3<f32>(_S125) - _S124.centre_0;
    var _S127 : f32 = max(1.0f, blur_1 * _S125);
    var _S128 : vec2<f32> = vec2<f32>(1.0f) - smoothstep(vec2<f32>(- _S127), vec2<f32>(_S127), abs(vec2<f32>(dot(_S126, _S124.right_0), dot(_S126, _S124.up_0))) - vec2<f32>(0.5f) * light_3.size_0);
    var _S129 : f32 = _S128.x * _S128.y * saturate(_S125 * 0.0099999997764825821f);
    if(club_2 == 0.0f)
    {
        return vec3<f32>(_S129);
    }
    return vec3<f32>(_S129) * (panelFlux_0(light_3, club_2) / light_3.studio_0);
}

fn hash2_0( p_11 : vec2<f32>) -> f32
{
    var q_4 : vec3<f32> = fract(p_11.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_5 : vec3<f32> = q_4 + vec3<f32>(dot(q_4, q_4.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_5.x + q_5.y) * q_5.z);
}

fn noise2_0( p_12 : vec2<f32>) -> f32
{
    var i_6 : vec2<f32> = floor(p_12);
    var f_0 : vec2<f32> = fract(p_12);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S130 : f32 = f_1.x;
    return mix(mix(hash2_0(i_6), hash2_0(i_6 + vec2<f32>(1.0f, 0.0f)), _S130), mix(hash2_0(i_6 + vec2<f32>(0.0f, 1.0f)), hash2_0(i_6 + vec2<f32>(1.0f)), _S130), f_1.y);
}

fn walnut_0( p_13 : vec3<f32>) -> vec4<f32>
{
    var _S131 : f32 = p_13.y;
    var x_1 : f32 = p_13.x + _S131 * 0.34999999403953552f;
    var z_1 : f32 = p_13.z + _S131 * 0.75999999046325684f;
    var r_3 : f32 = length(vec2<f32>(x_1 * 0.065999999642372131f, z_1 - 119.0f + (noise2_0(vec2<f32>(x_1 * 0.0080000003799796104f, z_1 * 0.017999999225139618f)) * 15.0f + noise2_0(vec2<f32>(x_1 * 0.024000000208616257f, z_1 * 0.05000000074505806f)) * 2.4000000953674316f)));
    var phase_0 : f32 = r_3 * 3.25f + noise2_0(vec2<f32>(x_1 * 0.05000000074505806f, z_1 * 0.25f)) * 1.2999999523162842f;
    var ring_0 : f32 = 0.5f + 0.5f * cos(phase_0) * (1.0f - smoothstep(1.2000000476837158f, 4.5f, (fwidth((phase_0)))));
    var t_1 : f32 = saturate(0.23000000417232513f + 0.4699999988079071f * noise2_0(vec2<f32>(x_1 * 0.013000000268220901f, r_3 * 0.27500000596046448f)) + 0.2199999988079071f * ring_0 - 0.18000000715255737f * pow(ring_0, 9.0f) + 0.20000000298023224f * (noise2_0(vec2<f32>(x_1 * 0.079999998211860657f, r_3 * 3.0999999046325684f)) - 0.5f));
    return vec4<f32>(mix(vec3<f32>(0.048999998718500137f, 0.012000000104308128f, 0.0060000000521540642f), vec3<f32>(0.54000002145767212f, 0.21600000560283661f, 0.061000000685453415f), vec3<f32>((t_1 * t_1))), 0.49000000953674316f - 0.2199999988079071f * t_1);
}

fn surface_1( localMM_0 : vec3<f32>,  base_0 : vec3<f32>,  weights_0 : vec2<f32>) -> vec4<f32>
{
    var grain_1 : vec4<f32> = walnut_0(localMM_0);
    var _S132 : f32 = max(base_0.x, max(base_0.y, base_0.z));
    var wood_0 : vec4<f32>;
    if((_S132 < 0.0060000000521540642f))
    {
        wood_0 = vec4<f32>(0.008999999612569809f, 0.0030000000260770321f, 0.0010000000474974513f, 0.60000002384185791f);
    }
    else
    {
        if((_S132 < 0.013000000268220901f))
        {
            wood_0 = grain_1 * vec4<f32>(0.25f, 0.2800000011920929f, 0.31000000238418579f, 1.0f);
        }
        else
        {
            if((_S132 < 0.05000000074505806f))
            {
                wood_0 = grain_1;
            }
            else
            {
                if((_S132 < 0.56000000238418579f))
                {
                    wood_0 = vec4<f32>(0.6600000262260437f, 0.34000000357627869f, 0.10000000149011612f, 0.23999999463558197f);
                }
                else
                {
                    wood_0 = vec4<f32>(1.0f, 0.85000002384185791f, 0.52999997138977051f, 0.41999998688697815f);
                }
            }
        }
    }
    var _S133 : vec3<f32>;
    if((_S132 > 0.56000000238418579f))
    {
        _S133 = vec3<f32>(0.039999999105930328f, 0.72000002861022949f, 0.93999999761581421f);
    }
    else
    {
        _S133 = vec3<f32>(0.0020000000949949026f, 0.004999999888241291f, 0.017999999225139618f);
    }
    return mix(vec4<f32>(base_0, 0.5f), mix(wood_0, vec4<f32>(_S133, 0.41999998688697815f), vec4<f32>(weights_0.y)), vec4<f32>(weights_0.x));
}

fn diffuserEdge_0( uv_3 : vec2<f32>,  inner_0 : f32,  outer_0 : f32) -> f32
{
    return smoothstep(inner_0, outer_0, max(uv_3.x, uv_3.y));
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S134 : Reflectance_0;
    _S134.f0_0 = f0_1;
    _S134.diffuse_0 = diffuse_1;
    return _S134;
}

fn metallicWorkflow_0( base_1 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_1, vec3<f32>(metal_0)), base_1 * vec3<f32>((1.0f - metal_0)));
}

fn equipment_0( s_2 : Surface_0,  r_4 : vec3<f32>,  shadow_1 : f32,  response_0 : ptr<function, vec4<f32>>) -> vec3<f32>
{
    (*response_0) = vec4<f32>(0.0f, 0.0f, 0.0f, 0.11999999731779099f);
    var _S135 : f32 = s_2.point_1.w;
    var _S136 : f32 = 0.80000001192092896f + 0.20000000298023224f * shadow_1;
    var _S137 : f32;
    if((_S135 > 14.5f))
    {
        var _S138 : vec3<f32> = s_2.paint_1.xyz;
        var _S139 : f32 = s_2.paint_1.w;
        var _S140 : u32 = u32(round(s_2.station_0.x));
        if((_S139 < 0.5f))
        {
            _S137 = deckContact_0(_S140, _S138.xz, r_4);
        }
        else
        {
            if((_S139 < 1.5f))
            {
                _S137 = bankContact_0(_S140, _S138.xz);
            }
            else
            {
                _S137 = 1.0f;
            }
        }
        var _S141 : vec3<f32>;
        if((_S139 > 1.5f))
        {
            var _S142 : f32 = saturate(s_2.normal_0.y);
            if((_S139 > 3.5f))
            {
                _S141 = vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.43999999761581421f);
            }
            else
            {
                if((_S139 > 2.5f))
                {
                    _S141 = vec3<f32>(0.020999999716877937f, 0.02199999988079071f, 0.024000000208616257f);
                }
                else
                {
                    _S141 = vec3<f32>(0.15000000596046448f, 0.15000000596046448f, 0.16300000250339508f);
                }
            }
            (*response_0) = vec4<f32>(_S141 * vec3<f32>(_S137), 0.12999999523162842f);
            var _S143 : f32 = frame_0.equipmentFinish_0.z;
            var _S144 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
            var _S145 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
            var _S146 : Panel_0 = Panel_0( _S144, _S145, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
            return vec3<f32>((_S136 * _S137 * (0.2800000011920929f + 0.72000002861022949f * _S142))) * (_S141 + vec3<f32>(0.14000000059604645f) * fittedPanel_0(_S138, r_4, _S146, 0.54000002145767212f, _S143));
        }
        var _S147 : f32 = fract(sin(floor(_S138.z * 4.0f) * 0.76999998092651367f) * 412.0f);
        var _S148 : f32 = smoothstep(0.079999998211860657f, 0.34999999403953552f, s_2.clip_1.w * 0.0010000000474974513f / frame_0.motion_0.w);
        var _S149 : vec2<f32> = frame_0.equipmentFinish_0.xy;
        var _S150 : f32 = _S149.x;
        var _S151 : f32 = _S149.y;
        var _S152 : f32 = max(_S150, _S151);
        var _S153 : bool = (_S139 > 0.5f);
        if(_S153)
        {
            _S141 = vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f);
        }
        else
        {
            _S141 = vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f);
        }
        var _S154 : vec4<f32> = vec4<f32>(_S141, 0.5f);
        var _S155 : bool = (_S152 > 0.0f);
        var layer_0 : vec4<f32>;
        if(_S155)
        {
            layer_0 = surface_1(_S138, _S141, vec2<f32>(_S152, _S151));
        }
        else
        {
            layer_0 = _S154;
        }
        var _S156 : f32 = mix(0.8399999737739563f * s_2.normal_0.w + 0.054999999701976776f * (_S147 - 0.5f) * _S148, layer_0.w, _S150);
        var _S157 : vec3<f32> = layer_0.xyz;
        (*response_0) = vec4<f32>(_S157 * vec3<f32>(_S137), max(0.035000000149011612f, _S156 * 0.20000000298023224f));
        var _S158 : f32 = frame_0.equipmentFinish_0.z;
        var _S159 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S160 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S161 : Panel_0 = Panel_0( _S159, _S160, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S162 : vec3<f32> = fittedPanel_0(_S138, r_4, _S161, _S156, _S158);
        var _S163 : f32 = frame_0.equipmentFinish_0.z;
        var _S164 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S165 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S166 : Panel_0 = Panel_0( _S164, _S165, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S167 : vec3<f32> = fittedPanel_0(_S138, r_4, _S166, _S156, _S163);
        var _S168 : f32 = frame_0.equipmentFinish_0.z;
        var _S169 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S170 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S171 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S172 : Panel_0 = Panel_0( _S169, _S170, _S171, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S173 : vec3<f32> = fittedPanel_0(_S138, r_4, _S172, _S156, _S168);
        var _S174 : f32 = frame_0.equipmentFinish_0.z;
        var _S175 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S176 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S177 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S178 : Panel_0 = Panel_0( _S175, _S176, _S177, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S179 : vec3<f32> = fittedPanel_0(_S138, r_4, _S178, _S156, _S174);
        if(_S155)
        {
            if(_S153)
            {
                _S141 = vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S162 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S167 + vec3<f32>(0.47999998927116394f) * _S173 + vec3<f32>(0.090000003576278687f) * _S179;
            }
            else
            {
                _S141 = vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S162 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S167 + vec3<f32>(0.9100000262260437f) * _S173 + vec3<f32>(0.10999999940395355f) * _S179;
            }
            var _S180 : vec3<f32> = vec3<f32>(1.0f);
            return vec3<f32>((_S136 * _S137)) * (_S157 + _S141 * mix(_S180, vec3<f32>(0.37000000476837158f, 0.27000001072883606f, 0.18000000715255737f), vec3<f32>(_S150)) * mix(_S180, vec3<f32>(0.11999999731779099f, 0.75f, 1.0f), vec3<f32>(_S151)));
        }
        if(_S153)
        {
            return vec3<f32>((_S136 * _S137)) * (vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f) + vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S162 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S167 + vec3<f32>(0.47999998927116394f) * _S173 + vec3<f32>(0.090000003576278687f) * _S179);
        }
        return vec3<f32>((_S136 * _S137)) * (vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f) + vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S162 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S167 + vec3<f32>(0.9100000262260437f) * _S173 + vec3<f32>(0.10999999940395355f) * _S179);
    }
    var _S181 : bool = (_S135 > 13.5f);
    var _S182 : bool;
    if(_S181)
    {
        _S182 = true;
    }
    else
    {
        if((_S135 > 11.5f))
        {
            _S182 = (_S135 < 12.5f);
        }
        else
        {
            _S182 = false;
        }
    }
    if(_S182)
    {
        var _S183 : vec2<f32> = abs(s_2.paint_1.xy * vec2<f32>(2.0f) - vec2<f32>(1.0f));
        var _S184 : f32 = 1.0f - diffuserEdge_0(_S183, 0.60000002384185791f, 1.0f);
        var _S185 : f32 = saturate(s_2.normal_0.y);
        if(_S181)
        {
            var _S186 : f32 = exp(-2.0f * dot(_S183, _S183));
            var _S187 : vec3<f32> = vec3<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S185));
            (*response_0) = vec4<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f, 0.14000000059604645f);
            return _S187 + vec3<f32>(0.054000001400709152f, 0.075000002980232239f, 0.2800000011920929f) * vec3<f32>(s_2.paint_1.w) * vec3<f32>((0.5f + 0.20999999344348907f * _S184 + 0.28999999165534973f * _S186));
        }
        var _S188 : vec3<f32> = vec3<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S185));
        (*response_0) = vec4<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f, 0.15999999642372131f);
        return _S188 + vec3<f32>(0.55000001192092896f, 0.15999999642372131f, 0.070000000298023224f) * vec3<f32>(s_2.paint_1.w) * vec3<f32>((0.51999998092651367f + 0.47999998927116394f * _S184));
    }
    if((_S135 > 12.5f))
    {
        var _S189 : vec3<f32> = s_2.paint_1.xyz * vec3<f32>(0.56999999284744263f) + vec3<f32>(0.045000001788139343f);
        (*response_0) = vec4<f32>(_S189, 0.11999999731779099f);
        return vec3<f32>(_S136) * _S189 + vec3<f32>(0.85000002384185791f, 0.46000000834465027f, 0.052000001072883606f) * vec3<f32>(s_2.paint_1.w);
    }
    var _S190 : f32 = saturate(_S135 - 10.0f);
    if((_S135 > 11.0f))
    {
        var _S191 : f32 = s_2.paint_1.x;
        var _S192 : f32 = r_4.y;
        if((_S192 < 0.0f))
        {
            _S137 = 177.80000305175781f - s_2.paint_1.y;
        }
        else
        {
            _S137 = s_2.paint_1.y;
        }
        var _S193 : vec3<f32> = vec3<f32>(_S191, _S137, s_2.paint_1.z);
        var _S194 : vec3<f32> = vec3<f32>(r_4.x, abs(_S192), r_4.z);
        var _S195 : f32 = frame_0.equipmentFinish_0.z;
        var _S196 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S197 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S198 : Panel_0 = Panel_0( _S196, _S197, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S199 : vec3<f32> = fittedPanel_0(_S193, _S194, _S198, 0.23999999463558197f, _S195);
        var _S200 : f32 = frame_0.equipmentFinish_0.z;
        var _S201 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S202 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S203 : Panel_0 = Panel_0( _S201, _S202, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S204 : vec3<f32> = fittedPanel_0(_S193, _S194, _S203, 0.2199999988079071f, _S200);
        var _S205 : f32 = frame_0.equipmentFinish_0.z;
        var _S206 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S207 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S208 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S209 : Panel_0 = Panel_0( _S206, _S207, _S208, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S210 : vec3<f32> = fittedPanel_0(_S193, _S194, _S209, 0.18999999761581421f, _S205);
        var _S211 : f32 = frame_0.equipmentFinish_0.z;
        var _S212 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S213 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S214 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S215 : Panel_0 = Panel_0( _S212, _S213, _S214, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S216 : f32 = mix(0.34000000357627869f, 1.0f, smoothstep(-0.11999999731779099f, 0.11999999731779099f, _S192));
        var _S217 : vec3<f32> = vec3<f32>(1.7999999523162842f, 1.6399999856948853f, 1.3600000143051147f) * _S199 + vec3<f32>(2.2999999523162842f, 2.7000000476837158f, 3.0999999046325684f) * _S204 + vec3<f32>(1.6499999761581421f) * _S210 + vec3<f32>(0.80000001192092896f) * fittedPanel_0(_S193, _S194, _S215, 0.25999999046325684f, _S211);
        (*response_0) = vec4<f32>(0.059999998658895493f, 0.061000000685453415f, 0.063000001013278961f, 0.045000001788139343f);
        return vec3<f32>(_S136) * vec3<f32>(0.57099997997283936f, 0.58399999141693115f, 0.59700000286102295f) * (vec3<f32>(0.10499999672174454f) + vec3<f32>(_S216) * _S217);
    }
    var _S218 : f32 = s_2.normal_0.w;
    var _S219 : f32 = 0.10499999672174454f + pow(saturate(dot(r_4, normalize(vec3<f32>(-0.60000002384185791f, 0.80000001192092896f, -0.30000001192092896f)))), 10.0f) + 1.3999999761581421f * pow(saturate(dot(r_4, normalize(vec3<f32>(0.64999997615814209f, 0.5f, 0.89999997615814209f)))), 18.0f) + 0.60000002384185791f * pow(saturate(dot(r_4, normalize(vec3<f32>(0.60000002384185791f, 0.60000002384185791f, -0.89999997615814209f)))), 14.0f) + 1.7999999523162842f * pow(abs(dot(r_4, normalize(vec3<f32>(0.87000000476837158f, 0.0f, 0.5f)))), 10.0f / _S218);
    var _S220 : vec3<f32> = s_2.paint_1.xyz;
    var _S221 : Reflectance_0 = metallicWorkflow_0(_S220, _S190);
    var _S222 : vec3<f32> = _S221.diffuse_0 * vec3<f32>((0.31999999284744263f + 0.62000000476837158f * saturate(s_2.normal_0.y)));
    (*response_0) = vec4<f32>(_S221.diffuse_0, max(0.039999999105930328f, _S218 * 0.23000000417232513f));
    return vec3<f32>(_S136) * (_S222 + _S221.f0_0 * vec3<f32>(_S219)) + _S220 * vec3<f32>(s_2.paint_1.w);
}

fn lightStrips_0( p_14 : vec3<f32>,  n_5 : vec3<f32>,  r_5 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_2 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S223 : vec3<f32> = vec3<f32>(0.0f);
    var i_7 : u32 = u32(0);
    var sum_2 : vec3<f32> = _S223;
    loop
    {
        if((i_7 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S224 : StripLight_std430_0 = strips_1[i_7];
        var _S225 : bool;
        if(generalOnly_0)
        {
            _S225 = (_S224.radiance_0.w) == 0.0f;
        }
        else
        {
            _S225 = false;
        }
        if(_S225)
        {
            i_7 = i_7 + u32(1);
            continue;
        }
        var _S226 : vec3<f32> = _S224.center_1.xyz - p_14;
        var _S227 : f32 = max(dot(_S226, _S226), 0.0099999997764825821f);
        var _S228 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S227);
        var _S229 : bool;
        if((_S228 <= 0.0f))
        {
            _S229 = true;
        }
        else
        {
            _S229 = ((_S226.y) <= 0.0f);
        }
        if(_S229)
        {
            i_7 = i_7 + u32(1);
            continue;
        }
        var _S230 : f32 = _S224.center_1.w;
        var _S231 : f32 = _S224.across_0.w;
        var _S232 : vec2<f32> = vec2<f32>(_S230, _S231);
        var _S233 : f32 = _S226.y;
        var light_4 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_5, _S226) * _S233 / _S227) * (4.0f * _S230 * _S231 / _S227) * 0.31830999255180359f));
        var _S234 : f32 = r_5.y;
        var light_5 : vec3<f32>;
        if((_S234 > 0.10000000149011612f))
        {
            var _S235 : f32 = _S233 / _S234;
            var _S236 : vec3<f32> = r_5 * vec3<f32>(_S235) - _S226;
            var _S237 : vec3<f32> = _S224.across_0.xyz;
            var _S238 : vec2<f32> = vec2<f32>(dot(_S236, _S237), dot(_S236, cross(_S237, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S239 : f32 = max(0.035000000149011612f, _S235 * blur_2);
            var _S240 : vec2<f32> = vec2<f32>(- _S239);
            var _S241 : vec2<f32> = vec2<f32>(_S239);
            var _S242 : vec2<f32> = smoothstep(_S240, _S241, _S238 + _S232) - smoothstep(_S240, _S241, _S238 - _S232);
            light_5 = light_4 + vec3<f32>((fresnel_0 * _S242.x * _S242.y));
        }
        else
        {
            light_5 = light_4;
        }
        sum_2 = sum_2 + light_5 * _S224.radiance_0.xyz * vec3<f32>(_S228);
        i_7 = i_7 + u32(1);
    }
    return sum_2;
}

fn ringLight_0( p_15 : vec3<f32>,  n_6 : vec3<f32>) -> vec3<f32>
{
    var i_8 : i32 = i32(0);
    var energy_0 : f32 = 0.0f;
    loop
    {
        if((i_8 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S243 : vec4<f32> = frame_0.rings_0[i_8];
        var _S244 : f32 = frame_0.rings_0[i_8].w;
        if((_S244 <= 0.0f))
        {
            break;
        }
        var _S245 : f32 = length(p_15.xz - _S243.xy) - _S243.z;
        var energy_1 : f32 = energy_0 + _S244 * (1.7000000476837158f * exp2(-900.0f * _S245 * _S245) + 0.23999999463558197f * exp2(-42.0f * _S245 * _S245));
        i_8 = i_8 + i32(1);
        energy_0 = energy_1;
    }
    return vec3<f32>(0.15000000596046448f, 0.86000001430511475f, 1.0f) * vec3<f32>(energy_0) * vec3<f32>((0.31999999284744263f + 0.68000000715255737f * abs(n_6.y)));
}

fn fresnelResponse_0( material_0 : Reflectance_0,  weights_1 : vec2<f32>) -> vec3<f32>
{
    return material_0.f0_0 * vec3<f32>(weights_1.x) + (vec3<f32>(1.0f) - material_0.f0_0) * vec3<f32>(weights_1.y);
}

fn reflectedRay_0( material_1 : Reflectance_0,  cosine_1 : f32) -> vec3<f32>
{
    return fresnelResponse_0(material_1, vec2<f32>(1.0f, pow(1.0f - cosine_1, 5.0f)));
}

fn shadeMaterial_0( s_3 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>) -> vec3<f32>
{
    var _S246 : vec3<f32> = s_3.point_1.xyz;
    var _S247 : vec3<f32> = eye_1 - _S246;
    var _S248 : vec3<f32> = normalize(_S247);
    var _S249 : vec3<f32> = frame_0.sun_0.xyz;
    var _S250 : vec3<f32> = normalize(s_3.normal_0.xyz);
    var n_7 : vec3<f32> = _S250;
    if(((dot(_S250, _S248)) < 0.0f))
    {
        n_7 = - n_7;
    }
    var _S251 : f32 = s_3.point_1.w;
    var _S252 : f32 = s_3.normal_0.w;
    var rough_4 : f32 = clamp(_S252, 0.11999999731779099f, 1.0f);
    var paint_2 : vec3<f32> = s_3.paint_1.xyz;
    var _S253 : f32 = 1.0f - s_3.transfer_0.w;
    if(((abs(_S251 - 24.5f)) < 0.75f))
    {
        mineralSurface_0(_S246, frame_0.motion_0.w / max(9.9999997473787516e-06f, s_3.clip_1.w * max(0.15000000596046448f, dot(n_7, _S248))), (_S251 > 24.5f), &(paint_2), &(n_7), &(rough_4));
    }
    var _S254 : bool;
    if(((abs(_S251 + 4.5f)) < 0.75f))
    {
        _S254 = ((abs(s_3.station_0.x)) < 4.5f);
    }
    else
    {
        _S254 = false;
    }
    var _S255 : vec2<f32>;
    var access_0 : f32;
    var grit_1 : f32;
    if(_S254)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S255 = _S246.xz;
            }
            else
            {
                _S255 = s_3.station_0;
            }
            access_0 = roadSky_0(_S255);
        }
        else
        {
            access_0 = _S253;
        }
        var _S256 : f32 = s_3.station_0.x;
        var _S257 : vec2<f32> = vec2<f32>(_S256, s_3.station_0.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S258 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S258 < 0.02199999988079071f))
        {
            grit_1 = aggregateNoise_0(_S257 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S258));
        }
        else
        {
            grit_1 = 0.0f;
        }
        var _S259 : f32 = abs(_S256);
        var _S260 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S259 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S261 : f32 = grit_1 + 0.62000000476837158f * aggregateNoise_0(_S257 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S257 * vec2<f32>(5.0f, 2.0f));
        var _S262 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_4) * (1.0f - smoothstep(4.0f, 4.5f, _S259));
        paint_2 = paint_2 * vec3<f32>((1.0f + _S262 * (0.47999998927116394f * _S261 - 0.14000000059604645f * _S260)));
        rough_4 = clamp(rough_4 + _S262 * (0.25f * _S261 - 0.20999999344348907f * _S260), 0.11999999731779099f, 1.0f);
    }
    else
    {
        access_0 = _S253;
    }
    if(((abs(_S251 + 4.0f)) < 0.5f))
    {
        _S254 = ((abs(s_3.station_0.x)) > 5.625f);
    }
    else
    {
        _S254 = false;
    }
    if(_S254)
    {
        var z_2 : f32 = s_3.station_0.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_3.station_0.x);
        var _S263 : f32 = _S246.y;
        var layer_1 : f32 = _S263 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_2 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_2 - 2.0f * across_1);
        var uv_4 : vec2<f32> = vec2<f32>(z_2 + 0.40000000596046448f * across_1, _S263 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_4 * vec2<f32>(4.3000001907348633f));
        var phase_1 : f32 = layer_1 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S247));
        var shelf_0 : f32 = sin(phase_1 + 0.34000000357627869f * sin(phase_1 * 2.0f));
        var seam_1 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_4 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_1 * 3.7000000476837158f + sin(5.0f * z_2)) * detail_1;
        var exposed_0 : f32 = smoothstep(5.625f, 6.375f, across_1) * (1.0f - saturate(s_3.paint_1.w * 2.0f));
        var _S264 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S265 : f32 = _S264 * _S252;
        var _S266 : f32 = 1.0f - 0.88999998569488525f * _S265;
        var _S267 : f32 = aggregateNoise_0(uv_4 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S268 : f32 = 0.37999999523162842f * _S267;
        var _S269 : vec3<f32> = vec3<f32>(exposed_0);
        paint_2 = mix(paint_2, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_1 * 5.0f + _S267 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * n_7.y + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S268))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, n_7.y + _S268 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S265) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S263 + 1.6000000238418579f * _S267)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_1)), _S269);
        rough_4 = mix(mix(rough_4, 0.72000002861022949f, _S264), 0.62000000476837158f + 0.20000000298023224f * seam_1 + 0.2800000011920929f * chip_0, exposed_0);
        n_7 = normalize(n_7 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_7 * vec3<f32>(n_7.y)) * _S269 * vec3<f32>((0.12999999523162842f * cos(phase_1) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        access_0 = _S266;
    }
    var _S270 : f32 = visibility_0(_S246, n_7);
    if((_S251 > 5.5f))
    {
        _S254 = (_S251 < 9.5f);
    }
    else
    {
        _S254 = false;
    }
    if(_S254)
    {
        return matter_0(s_3, n_7, _S248, _S249, _S270);
    }
    if((_S251 > 9.5f))
    {
        _S254 = (_S251 < 15.5f);
    }
    else
    {
        _S254 = false;
    }
    var base_2 : vec3<f32>;
    if(_S254)
    {
        var _S271 : vec3<f32> = - _S248;
        var response_1 : vec4<f32>;
        var base_3 : vec3<f32> = equipment_0(s_3, reflect(_S271, n_7), _S270, &(response_1));
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_2 = base_3 + lightStrips_0(_S246, n_7, reflect(_S271, n_7), response_1.xyz, 0.039999999105930328f, response_1.w, true);
        }
        else
        {
            base_2 = base_3;
        }
        if(((frame_0.rings_0[i32(0)].w) > 0.0f))
        {
            return base_2 + ringLight_0(_S246, n_7);
        }
        return base_2;
    }
    if(((abs(_S251 - 23.0f)) < 0.5f))
    {
        return paint_2 * (vec3<f32>(s_3.paint_1.w) * vec3<f32>(0.5f, 0.62000000476837158f, 0.89999997615814209f) + vec3<f32>((_S270 * saturate(dot(n_7, _S249)))) * vec3<f32>(2.2999999523162842f, 1.3200000524520874f, 0.75f));
    }
    var _S272 : bool = ((abs(_S251 - 20.0f)) < 0.5f);
    var _S273 : bool = ((abs(_S251 - 21.0f)) < 0.5f);
    if(_S272)
    {
        _S254 = ((s_3.paint_1.w) < -0.5f);
    }
    else
    {
        _S254 = false;
    }
    var _S274 : f32 = s_3.paint_1.w;
    var _S275 : i32;
    if((_S274 < -1.5f))
    {
        _S275 = i32(1);
    }
    else
    {
        _S275 = i32(0);
    }
    var _S276 : vec4<f32>;
    if(_S254)
    {
        _S276 = frame_0.surface_0[_S275];
    }
    else
    {
        _S276 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S254)
    {
        _S255 = frame_0.detail_0[_S275].xy;
    }
    else
    {
        _S255 = vec2<f32>(0.0f, 1.0f);
    }
    if(((abs(_S251 - 3.0f)) < 0.5f))
    {
        grit_1 = 0.81999999284744263f;
    }
    else
    {
        if(_S272)
        {
            grit_1 = _S276.y;
        }
        else
        {
            grit_1 = 0.0f;
        }
    }
    var _S277 : bool = ((abs(_S251 - 2.0f)) < 0.5f);
    var _S278 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S270)) * mix(vec3<f32>(0.10499999672174454f, 0.064999997615814209f, 0.14000000059604645f), vec3<f32>(0.5f, 0.62000000476837158f, 0.89999997615814209f), vec3<f32>(saturate(n_7.y * 0.68999999761581421f + 0.31000000238418579f)));
    var _S279 : f32 = saturate(dot(n_7, _S249));
    var _S280 : f32 = saturate(dot(n_7, _S248));
    var _S281 : vec3<f32> = normalize(_S248 + _S249);
    var _S282 : bool;
    if(_S272)
    {
        var _S283 : f32 = _S280 * _S280;
        paint_2 = paint_2 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S283)) + vec3<f32>((0.041999999433755875f * (1.0f - _S283))) * sqrt(paint_2);
        rough_4 = max(rough_4, 0.31999999284744263f);
        var _S284 : f32 = smoothstep(470.0f, 1800.0f, _S280 * s_3.clip_1.w / max(frame_0.motion_0.w, 9.9999997473787516e-06f));
        if(_S254)
        {
            rough_4 = _S276.x;
        }
        var _S285 : f32 = _S276.w;
        if((_S285 > 0.0f))
        {
            var _S286 : f32 = s_3.station_0.x;
            var _S287 : f32 = _S286 + 0.023000000044703484f * sin(s_3.station_0.y * 5.0f + _S286 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_3.station_0 * vec2<f32>(6.0f));
            paint_2 = paint_2 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S287 + 2.0f * sin(37.0f * _S287))) + _S284 * 0.47999998927116394f * aggregateNoise_0(s_3.station_0 * vec2<f32>(390.0f, 14.0f)), _S285));
        }
        var _S288 : f32 = _S255.x;
        if((_S288 > 0.0f))
        {
            paint_2 = mix(paint_2, paint_2.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S280) * 0.86000001430511475f * _S288)));
        }
        if((_S284 > 0.0f))
        {
            _S282 = ((_S255.y) > 0.0f);
        }
        else
        {
            _S282 = false;
        }
        if(_S282)
        {
            var _S289 : f32 = aggregateNoise_0(s_3.station_0 * vec2<f32>(485.0f));
            var _S290 : f32 = aggregateNoise_0(s_3.station_0 * vec2<f32>(-297.0f, 321.0f));
            var _S291 : f32 = _S284 * _S255.y;
            paint_2 = paint_2 * vec3<f32>((1.0f + _S291 * (0.41999998688697815f * _S289 + 0.18999999761581421f * _S290)));
            rough_4 = clamp(rough_4 + _S291 * (0.11999999731779099f * _S290 - 0.079999998211860657f * _S289), 0.11999999731779099f, 1.0f);
        }
    }
    var _S292 : f32 = saturate(dot(n_7, _S281));
    var _S293 : f32 = rough_4 * rough_4;
    var _S294 : f32 = _S293 * _S293;
    var _S295 : f32 = _S292 * _S292;
    var _S296 : f32 = 1.0f - _S295 * (1.0f - _S294);
    var _S297 : f32 = (rough_4 + 1.0f) * (rough_4 + 1.0f) * 0.125f;
    var _S298 : f32 = _S294 / (_S296 * _S296 * 4.0f * mix(_S279, 1.0f, _S297) * mix(_S280, 1.0f, _S297));
    var _S299 : Reflectance_0 = metallicWorkflow_0(paint_2, grit_1);
    var _S300 : vec3<f32> = reflectedRay_0(_S299, saturate(dot(_S281, _S248)));
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S282 = ((abs(_S251 - 24.0f)) < 0.5f);
    }
    else
    {
        _S282 = false;
    }
    var _S301 : vec3<f32> = _S299.diffuse_0 * _S278 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_3.transfer_0.xyz);
    var _S302 : vec3<f32> = paint_2;
    if(_S254)
    {
        _S254 = true;
    }
    else
    {
        _S254 = _S282;
    }
    if(_S254)
    {
        grit_1 = 0.0f;
    }
    else
    {
        grit_1 = _S274;
    }
    var color_1 : vec3<f32> = _S301 + _S302 * vec3<f32>(grit_1);
    if(_S282)
    {
        grit_1 = clamp(1.0f + 4.0f * _S274, 0.15000000596046448f, 4.0f);
    }
    else
    {
        grit_1 = 1.0f;
    }
    var _S303 : vec3<f32> = reflect(- _S248, n_7);
    var _S304 : vec3<f32> = bounce_0.xyz;
    var _S305 : vec3<f32> = vec3<f32>(bounce_0.w);
    var color_2 : vec3<f32> = color_1 + vec3<f32>(2.2999999523162842f, 1.3200000524520874f, 0.75f) * vec3<f32>(_S270) * vec3<f32>(_S279) * vec3<f32>(grit_1) * ((vec3<f32>(1.0f) - _S300) * _S299.diffuse_0 + _S300 * vec3<f32>(min(_S298, 80.0f))) + vec3<f32>(access_0) * mix(environment_0(_S303, rough_4) + vec3<f32>(0.15999999642372131f, 0.75f, 1.2999999523162842f) * vec3<f32>(pow(saturate(dot(_S303, normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f)))), 10.0f)), _S304, _S305) * reflectedRay_0(_S299, _S280) * vec3<f32>((1.0f - 0.87999999523162842f * rough_4));
    if(_S272)
    {
        _S254 = ((_S276.z) > 0.0f);
    }
    else
    {
        _S254 = false;
    }
    if(_S254)
    {
        _S254 = true;
    }
    else
    {
        _S254 = _S273;
    }
    if(_S254)
    {
        var _S306 : f32 = pow(1.0f - _S280, 5.0f);
        var _S307 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S306;
        var _S308 : vec3<f32> = mix(skyline_0(_S303, 0.11999999731779099f), _S304, _S305);
        if(_S273)
        {
            grit_1 = 0.18999999761581421f + 0.81000000238418579f * _S306;
        }
        else
        {
            grit_1 = _S307;
        }
        var _S309 : vec3<f32> = n_7;
        if(_S273)
        {
            base_2 = vec3<f32>(0.0f);
        }
        else
        {
            base_2 = _S299.diffuse_0;
        }
        var _S310 : f32;
        if(_S273)
        {
            _S310 = 0.023000000044703484f;
        }
        else
        {
            _S310 = 0.046999998390674591f;
        }
        var _S311 : vec3<f32> = lightStrips_0(_S246, _S309, _S303, base_2, grit_1, _S310, false);
        var _S312 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S295 * 0.99984002113342285f, 2.0f));
        if(_S273)
        {
            base_2 = paint_2 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            base_2 = color_2;
        }
        var _S313 : vec3<f32> = base_2 * vec3<f32>((1.0f - _S307)) + _S308 * vec3<f32>(grit_1) * vec3<f32>(access_0) + _S311 + vec3<f32>((_S270 * _S279 * min(_S312, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S314 : f32 = _S276.z;
        if(_S314 == 1.0f)
        {
            base_2 = _S313;
        }
        else
        {
            base_2 = mix(base_2, _S313, vec3<f32>(_S314));
        }
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_2 = color_2 + lightStrips_0(_S246, n_7, _S303, _S299.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_4 * 0.23000000417232513f), true);
        }
        else
        {
            base_2 = color_2;
        }
    }
    if(_S277)
    {
        base_2 = vec3<f32>(0.37999999523162842f) * base_2 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S280, 3.0f)));
    }
    return base_2;
}

fn solid_0( s_4 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S315 : f32 = s_4.point_1.w;
    if(((abs(_S315 - 30.0f)) < 0.5f))
    {
        return (textureSampleLevel((displayMap_0), (facingFilter_0), (s_4.paint_1.xy), (0.0f))).xyz;
    }
    var _S316 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        if(((abs(_S315 - 3.0f)) < 0.5f))
        {
            _S316 = true;
        }
        else
        {
            if((_S315 > 19.5f))
            {
                _S316 = (_S315 < 21.5f);
            }
            else
            {
                _S316 = false;
            }
        }
    }
    else
    {
        _S316 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S316)
    {
        var _S317 : vec3<f32> = s_4.point_1.xyz;
        var _S318 : vec3<f32> = reflect(normalize(_S317 - eye_2), normalize(s_4.normal_0.xyz));
        var _S319 : f32 = s_4.normal_0.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S317, _S318, _S319);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S317, _S318, _S319);
            var coverage_0 : f32 = hull_0.w * frame_0.centers_0[i32(0)].w;
            var remaining_0 : f32 = bounce_2.w * (1.0f - coverage_0);
            var opacity_0 : f32 = coverage_0 + remaining_0;
            bounce_1 = vec4<f32>((hull_0.xyz * vec3<f32>(coverage_0) + bounce_2.xyz * vec3<f32>(remaining_0)) / vec3<f32>(max(opacity_0, 9.9999997473787516e-06f)), opacity_0);
        }
        else
        {
            bounce_1 = bounce_2;
        }
        return shadeMaterial_0(s_4, eye_2, bounce_1);
    }
    var _S320 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S316 = (_S315 > 19.5f);
    }
    else
    {
        _S316 = false;
    }
    if(_S316)
    {
        _S316 = (_S315 < 21.5f);
    }
    else
    {
        _S316 = false;
    }
    if(_S316)
    {
        var _S321 : vec3<f32> = s_4.point_1.xyz;
        bounce_1 = otherVehicle_0(_S321, reflect(normalize(_S321 - eye_2), normalize(s_4.normal_0.xyz)), s_4.normal_0.w);
    }
    else
    {
        bounce_1 = _S320;
    }
    return shadeMaterial_0(s_4, eye_2, bounce_1);
}

fn atmosphere_0( ray_6 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_6, 0.0f);
}

fn mist_0( color_3 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        var _S322 : f32 = length(delta_0);
        return mix(atmosphere_0(- normalize(delta_0)), color_3, exp(vec3<f32>(- _S322) * vec3<f32>(0.012000000104308128f, 0.008999999612569809f, 0.0060000000521540642f) * vec3<f32>((1.0f - exp(-0.045000001788139343f * _S322)))));
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_3, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
}

fn beam_0( ray_7 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S323 : vec3<f32> = frame_0.sun_0.xyz;
    var _S324 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S325 : vec3<f32> = _S324 - _S323 * vec3<f32>(dot(_S324, _S323));
    var _S326 : vec3<f32> = ray_7 - _S323 * vec3<f32>(dot(ray_7, _S323));
    var _S327 : f32 = max(dot(_S326, _S326), 9.9999997473787516e-06f);
    var _S328 : f32 = - dot(_S325, _S326) / _S327;
    var _S329 : vec3<f32> = _S325 + vec3<f32>(_S328) * _S326;
    var _S330 : f32 = frame_0.shaft_0.w;
    var _S331 : f32 = _S330 * _S330;
    var _S332 : f32 = sqrt(max(0.0f, _S331 - dot(_S329, _S329)) / _S327);
    var _S333 : f32 = max(0.0f, _S328 - _S332);
    var _S334 : f32 = (min(end_0, _S328 + _S332) - _S333) / 12.0f;
    if((_S334 <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var j_2 : i32 = i32(0);
    var sum_3 : f32 = 0.0f;
    loop
    {
        if((j_2 < i32(12)))
        {
        }
        else
        {
            break;
        }
        var _S335 : vec3<f32> = _S324 + vec3<f32>((_S333 + (f32(j_2) + 0.5f) * _S334)) * ray_7;
        var _S336 : f32 = dot(_S335, _S323);
        var _S337 : vec3<f32> = _S335 - _S323 * vec3<f32>(_S336);
        var _S338 : Transform_std140_0 = frame_0.light_0;
        var _S339 : vec4<f32> = Transform_apply_0(&(_S338), vec4<f32>(_S335 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S339.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S339.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S337, _S337) / _S331) * smoothstep(-1.0f, 1.0f, _S336) * (1.0f - smoothstep(7.0f, 10.0f, _S336));
        j_2 = j_2 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S334) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_0 : vec3<f32>,  p_16 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_0;
    }
    var _S340 : vec3<f32> = p_16 - frame_0.eye_0.xyz;
    return c_0 + beam_0(normalize(_S340), length(_S340));
}

struct DiscOutput_0
{
    @location(0) color_4 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

struct pixelInput_0
{
    @location(0) ndc_1 : vec2<f32>,
};

@fragment
fn developDisc( _S341 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> DiscOutput_0
{
    var hit_1 : DiscHit_std430_0 = resolvedDiscs_0[u32(clip_2.y) * u32(round(1.0f / frame_0.motion_0.z)) + u32(clip_2.x)];
    if((hit_1.normalValid_0.w) == 0.0f)
    {
        discard;
    }
    var depth_1 : f32 = hit_1.paintDepth_0.w;
    var _S342 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S343 : vec4<f32> = Transform_apply_0(&(_S342), vec4<f32>(_S341.ndc_1, depth_1, 1.0f));
    var _S344 : f32 = _S343.w;
    var p_17 : vec3<f32> = _S343.xyz / vec3<f32>(_S344);
    var s_5 : Surface_0;
    s_5.clip_1 = vec4<f32>(clip_2.xy, depth_1, _S344);
    s_5.point_1 = vec4<f32>(p_17, 25.0f);
    s_5.normal_0 = vec4<f32>(hit_1.normalValid_0.xyz, 0.81999999284744263f);
    s_5.paint_1 = vec4<f32>(hit_1.paintDepth_0.xyz, 0.0f);
    s_5.station_0 = p_17.xz;
    s_5.transfer_0 = vec4<f32>(0.0f);
    var o_0 : DiscOutput_0;
    o_0.color_4 = vec4<f32>(aerial_0(mist_0(solid_0(s_5, frame_0.eye_0.xyz), frame_0.eye_0.xyz - p_17), p_17), 0.0f);
    o_0.depth_0 = depth_1;
    return o_0;
}
