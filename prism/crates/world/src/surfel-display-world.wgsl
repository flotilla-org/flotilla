@binding(4) @group(1) var<storage, read> occupied_0 : array<u32>;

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
    @align(16) directLight_0 : vec4<f32>,
    @align(16) groundLight_0 : vec4<f32>,
    @align(16) skyLight_0 : vec4<f32>,
    @align(16) rimLight_0 : vec4<f32>,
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
    @align(16) waterPlane_0 : vec4<f32>,
    @align(16) downwelling_0 : vec4<f32>,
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

@binding(5) @group(0) var<storage, read> contactWords_0 : array<vec4<f32>>;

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
fn discTile(@builtin(vertex_index) id_0 : u32, @builtin(instance_index) tile_0 : u32) -> ScreenPoint_0
{
    var s_0 : ScreenPoint_0;
    s_0.ndc_0 = vec2<f32>(0.0f);
    if(occupied_0[tile_0] != u32(0))
    {
        var columns_0 : u32 = (u32(round(1.0f / frame_0.motion_0.z)) + u32(7)) / u32(8);
        var corner_0 : vec2<u32> = vec2<u32>((id_0 & (u32(1))), (id_0 >> (u32(1))));
        var _S1 : u32 = tile_0 % columns_0;
        var _S2 : u32 = tile_0 / columns_0;
        s_0.ndc_0 = (vec2<f32>(vec2<u32>(u32(8)) * (vec2<u32>(_S1, _S2) + corner_0)) * frame_0.motion_0.zw - vec2<f32>(0.5f)) * vec2<f32>(2.0f, -2.0f);
    }
    s_0.clip_0 = vec4<f32>(s_0.ndc_0, 0.0f, 1.0f);
    return s_0;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn captured_0( uv_0 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S3 : vec2<f32> = uv_0;
    _S3[i32(1)] = clamp(uv_0.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S3), (0.0f)));
}

fn environmentClear_0( ray_0 : vec3<f32>,  roughness_0 : f32) -> vec3<f32>
{
    var _S4 : f32 = - abs(ray_0.y);
    var _S5 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S4 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S4 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S5 * _S5 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S5)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn aggregateNoise_0( q_0 : vec2<f32>) -> f32
{
    var _S6 : vec2<i32> = vec2<i32>(floor(q_0));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S6.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S6.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var value_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var _S7 : vec2<f32> = smoothstep(vec2<f32>(0.0f), vec2<f32>(1.0f), fract(q_0));
    var _S8 : f32 = _S7.x;
    return mix(mix(value_0.x, value_0.y, _S8), mix(value_0.z, value_0.w, _S8), _S7.y) - 0.5f;
}

fn seaSky_0( ray_1 : vec3<f32>,  rough_0 : f32,  clear_0 : vec3<f32>,  pixelHeight_0 : f32) -> vec3<f32>
{
    var _S9 : f32 = ray_1.y;
    if((_S9 <= 0.0099999997764825821f))
    {
        return clear_0;
    }
    var _S10 : f32 = _S9 + 0.14000000059604645f;
    var p_1 : vec2<f32> = ray_1.xz * vec2<f32>(2.7000000476837158f, 6.0f) / vec2<f32>(_S10);
    var _S11 : f32 = max(rough_0 * 0.02199999988079071f, pixelHeight_0) / _S10;
    var p_2 : vec2<f32> = p_1 + vec2<f32>(1.2999999523162842f) * vec2<f32>(aggregateNoise_0(p_1 * vec2<f32>(0.36000001430511475f)), aggregateNoise_0(p_1 * vec2<f32>(0.40999999642372131f) + vec2<f32>(39.0f)));
    if((rough_0 >= 0.47999998927116394f))
    {
        return mix(clear_0, vec3<f32>(0.18999999761581421f, 0.10199999809265137f, 0.15399999916553497f) + vec3<f32>(0.75999999046325684f, 0.31000000238418579f, 0.14000000059604645f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)), vec3<f32>((0.46000000834465027f * smoothstep(0.035000000149011612f, 0.31999999284744263f, _S9) * smoothstep(-0.36000001430511475f, 0.4699999988079071f, aggregateNoise_0(p_2)))));
    }
    var _S12 : vec2<f32> = vec2<f32>(2.2300000190734863f);
    var _S13 : vec2<f32> = vec2<f32>(31.0f);
    var density_0 : f32 = aggregateNoise_0(p_2) + 0.56999999284744263f * aggregateNoise_0(p_2 * _S12 + _S13);
    var _S14 : vec2<f32> = p_2 + frame_0.sun_0.xz * vec2<f32>(0.15999999642372131f);
    var edge_0 : f32 = aggregateNoise_0(_S14) + 0.56999999284744263f * aggregateNoise_0(_S14 * _S12 + _S13) - density_0;
    var q_1 : vec2<f32> = p_2 * vec2<f32>(4.4499998092651367f);
    var i_0 : i32 = i32(0);
    var weight_0 : f32 = 0.31000000238418579f;
    var footprint_0 : f32 = _S11;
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
        var _S15 : f32 = q_1.x;
        var _S16 : f32 = q_1.y;
        var _S17 : vec2<f32> = vec2<f32>(_S15 * 0.80000001192092896f - _S16 * 0.60000002384185791f, _S16 * 0.80000001192092896f + _S15 * 0.60000002384185791f) * vec2<f32>(2.119999885559082f);
        var footprint_1 : f32 = footprint_0 * 2.0f;
        var weight_1 : f32 = weight_0 * 0.51999998092651367f;
        var _S18 : i32 = i_0 + i32(1);
        q_1 = _S17;
        i_0 = _S18;
        weight_0 = weight_1;
        footprint_0 = footprint_1;
        density_1 = density_2;
    }
    var _S19 : f32 = rough_0 * 0.40000000596046448f;
    var _S20 : vec3<f32> = vec3<f32>(saturate(0.41999998688697815f - 1.7000000476837158f * edge_0 - 0.51999998092651367f * density_1));
    return mix(clear_0, mix(vec3<f32>(0.064999997615814209f, 0.048999998718500137f, 0.13400000333786011f), vec3<f32>(0.52999997138977051f, 0.2199999988079071f, 0.18000000715255737f), _S20) + vec3<f32>(1.7999999523162842f, 0.68000000715255737f, 0.25999999046325684f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)) * _S20, vec3<f32>((smoothstep(0.004999999888241291f, 0.18999999761581421f, _S9) * smoothstep(0.004999999888241291f - _S19, 0.36000001430511475f + _S19, density_1) * 0.82999998331069946f)));
}

fn submergedField_0( ray_2 : vec3<f32>) -> vec3<f32>
{
    var up_0 : f32 = 0.5f + 0.5f * ray_2.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_0 * up_0 * up_0)));
}

fn environment_0( ray_3 : vec3<f32>,  roughness_1 : f32,  pixelHeight_1 : f32) -> vec3<f32>
{
    var _S21 : vec3<f32> = environmentClear_0(ray_3, roughness_1);
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        return mix(vec3<f32>(0.045000001788139343f, 0.17000000178813934f, 0.43999999761581421f), vec3<f32>(0.68999999761581421f, 0.86000001430511475f, 1.0399999618530273f), vec3<f32>(exp(-4.5999999046325684f * abs(ray_3.y)))) + vec3<f32>(1.3500000238418579f, 1.0199999809265137f, 0.62000000476837158f) * vec3<f32>(pow(saturate(dot(ray_3, frame_0.sun_0.xyz)), 9.0f)) + vec3<f32>(0.14000000059604645f, 0.10000000149011612f, 0.059999998658895493f) * _S21;
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        return seaSky_0(ray_3, roughness_1, _S21, pixelHeight_1);
    }
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return submergedField_0(ray_3);
    }
    return _S21;
}

fn skyline_0( ray_4 : vec3<f32>,  blur_0 : f32,  pixelHeight_2 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_4, blur_0, pixelHeight_2);
    var _S22 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S22 = true;
    }
    else
    {
        _S22 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S22)
    {
        _S22 = true;
    }
    else
    {
        _S22 = ((ray_4.y) > 0.31999999284744263f);
    }
    if(_S22)
    {
        _S22 = true;
    }
    else
    {
        _S22 = ((ray_4.y) < -0.090000003576278687f);
    }
    if(_S22)
    {
        return color_0;
    }
    var _S23 : f32 = atan2(ray_4.x, ray_4.z);
    var _S24 : f32 = exp(-4.0f * length(ray_4 - frame_0.sun_0.xyz));
    var _S25 : f32 = pixelHeight_2 + 0.18000000715255737f * blur_0;
    var _S26 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S23 + 0.64999997615814209f * sin(8.0f * _S23))) + 0.028000000864267349f * abs(sin(17.0f * _S23))) - 0.017999999225139618f * abs(sin(69.0f * _S23 + 0.89999997615814209f * sin(31.0f * _S23))) - 0.008999999612569809f * abs(sin(180.0f * _S23 + 1.3999999761581421f * sin(113.0f * _S23)));
    var _S27 : f32 = ray_4.y;
    var _S28 : f32 = max(0.0f, _S26 - _S27);
    var _S29 : f32 = 31.0f * _S27;
    var _S30 : f32 = _S23 + _S28 * (0.37999999523162842f * sin(9.0f * _S23) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S23 + _S29);
    const _S31 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S32 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S33 : f32 = 0.31999999284744263f * _S24;
    var _S34 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S27);
    var _S35 : f32 = _S23 + 1.7359999418258667f;
    var _S36 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S35 + 0.64999997615814209f * sin(8.0f * _S35))) + 0.028000000864267349f * abs(sin(17.0f * _S35))) - 0.017999999225139618f * abs(sin(69.0f * _S35 + 0.89999997615814209f * sin(31.0f * _S35))) - 0.008999999612569809f * abs(sin(180.0f * _S35 + 1.3999999761581421f * sin(113.0f * _S35)));
    var _S37 : f32 = max(0.0f, _S36 - _S27);
    var _S38 : f32 = _S35 + _S37 * (0.37999999523162842f * sin(9.0f * _S35) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S35 + _S29);
    return mix(mix(color_0, mix(_S31, _S32, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S30 + 0.64999997615814209f * sin(83.0f * _S30)) + 0.49000000953674316f * sin(138.0f * _S30 - 62.0f * _S28) + 0.20999999344348907f * sin(351.0f * _S30 + 93.0f * _S28)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S33 + 1.9500000476837158f * _S28)) * (1.0f - smoothstep(_S26 - _S25, _S26 + _S25, _S27)) * _S34))), mix(_S31, _S32, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S38 + 0.64999997615814209f * sin(83.0f * _S38)) + 0.49000000953674316f * sin(138.0f * _S38 - 62.0f * _S37) + 0.20999999344348907f * sin(351.0f * _S38 + 93.0f * _S37)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S33 + 1.9500000476837158f * _S37)) * (1.0f - smoothstep(_S36 - _S25, _S36 + _S25, _S27)) * _S34)));
}

fn wakeBounce_0( p_3 : vec3<f32>,  ray_5 : vec3<f32>,  rough_1 : f32) -> vec4<f32>
{
    var _S39 : f32 = ray_5.y;
    if((_S39 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S40 : f32 = - _S39;
    var _S41 : f32 = max(0.035000000149011612f, _S40);
    var _S42 : f32 = p_3.y;
    var t_0 : f32 = max(0.0f, _S42) / _S41;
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
        var _S43 : f32 = mix(t_0, max(0.0f, _S42 - captured_0(vec2<f32>(0.5f) + (p_3.xz + ray_5.xz * vec2<f32>(t_0)) / vec2<f32>(16.0f), 0.5f).z) / _S41, 0.67000001668930054f);
        var _S44 : i32 = i_1 + i32(1);
        t_0 = _S43;
        i_1 = _S44;
    }
    var q_2 : vec2<f32> = p_3.xz + ray_5.xz * vec2<f32>(t_0);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S40) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_2.x), abs(q_2.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_1 : vec2<f32> = vec2<f32>(0.5f) + q_2 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_0 * rough_1 * rough_1 * 0.017999999225139618f), 0.0f);
    var _S45 : vec2<f32> = w_1.yx;
    var water_0 : vec4<f32> = (captured_0(uv_1, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_1 + w_1, 0.5f) + captured_0(uv_1 - w_1, 0.5f)) + (captured_0(uv_1 + _S45, 0.5f) + captured_0(uv_1 - _S45, 0.5f))) * vec4<f32>(0.125f);
    var _S46 : vec2<f32> = water_0.xy;
    var n_0 : vec3<f32> = vec3<f32>(water_0.x, sqrt(saturate(1.0f - dot(_S46, _S46))), water_0.y);
    var r_0 : vec3<f32> = reflect(ray_5, n_0);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_0, rough_1, frame_0.motion_0.w), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_0, ray_5)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_0, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_0.w * 1.4199999570846558f))), mask_0);
}

fn laneAt_0( p_4 : vec3<f32>) -> u32
{
    var _S47 : u32;
    if(((dot(frame_0.lateral_0.xyz, p_4 - vec3<f32>(0.5f) * (frame_0.centers_0[i32(0)].xyz + frame_0.centers_0[i32(1)].xyz))) > 0.0f))
    {
        _S47 = u32(1);
    }
    else
    {
        _S47 = u32(0);
    }
    return _S47;
}

fn longitudinal_0() -> vec3<f32>
{
    return cross(frame_0.lateral_0.xyz, vec3<f32>(0.0f, 1.0f, 0.0f));
}

fn flankUV_0( local_0 : vec3<f32>,  lane_0 : u32) -> vec2<f32>
{
    return vec2<f32>(0.5f, 0.25f + 0.5f * f32(lane_0)) + vec2<f32>(0.20000000298023224f) * vec2<f32>(dot(local_0, longitudinal_0()), - local_0.y);
}

fn otherVehicle_0( p_5 : vec3<f32>,  ray_6 : vec3<f32>,  rough_2 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_5);
    var _S48 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S48 * vec3<f32>(farDepth_0);
    var cosine_0 : f32 = - dot(inward_0, ray_6);
    if((cosine_0 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_5 - frame_0.centers_0[target_0].xyz;
    var distance_0 : f32 = dot(offset_1, inward_0);
    var step_0 : vec3<f32> = ray_6 / vec3<f32>(cosine_0);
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
    var _S49 : f32 = distance_0 - farDepth_0;
    var _S50 : vec3<f32> = step_0 * vec3<f32>(_S49);
    var _S51 : vec2<f32> = flankUV_0(offset_1 + _S50, target_0);
    var transmission_0 : f32;
    var j_0 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S52 : vec3<f32> = p_5 + _S50;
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
            var point_0 : vec3<f32> = mix(p_5, _S52, vec3<f32>((f32(j_0) * 0.25f)));
            var _S53 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_0.y - captured_0(vec2<f32>(0.5f) + point_0.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S54 : i32 = j_0 + i32(1);
            transmission_0 = _S53;
            j_0 = _S54;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S55 : f32 = clamp(0.026000000536441803f * rough_2 * rough_2 * _S49 / cosine_0, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S56 : vec4<f32> = vec4<f32>(0.0f);
    j_0 = i32(-1);
    var sum_0 : vec4<f32> = _S56;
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
            var tap_0 : vec4<f32> = captured_0(_S51 + vec2<f32>(f32(j_0), f32(k_0)) * vec2<f32>(_S55), 0.0f);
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
    var _S57 : f32 = sum_0.w;
    return vec4<f32>(sum_0.xyz / vec3<f32>(max(1.0f, _S57)), transmission_0 * _S57 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_0));
}

fn mineralSurface_0( p_6 : vec3<f32>,  footprint_2 : f32,  rock_0 : bool,  paint_0 : ptr<function, vec3<f32>>,  n_1 : ptr<function, vec3<f32>>,  rough_3 : ptr<function, f32>)
{
    var _S58 : f32 = p_6.x;
    var _S59 : f32 = p_6.y;
    var _S60 : f32 = p_6.z;
    var a_0 : vec2<f32> = vec2<f32>(_S58 + 0.37000000476837158f * _S59, _S60 - 0.8399999737739563f * _S59);
    var b_0 : vec2<f32> = vec2<f32>(_S59 - 0.27000001072883606f * _S58, _S58 + 0.67000001668930054f * _S60);
    var strata_0 : f32 = aggregateNoise_0(b_0 * vec2<f32>(3.2000000476837158f)) + 0.55000001192092896f * aggregateNoise_0(a_0 * vec2<f32>(8.0f));
    var uv_2 : vec2<f32> = a_0 * vec2<f32>(1.0f, 1.2300000190734863f) + vec2<f32>((strata_0 * 0.035000000149011612f));
    var grit_0 : vec2<f32> = vec2<f32>(aggregateNoise_0(uv_2 * vec2<f32>(81.0f)), aggregateNoise_0(b_0 * vec2<f32>(103.0f))) * vec2<f32>((1.0f - smoothstep(0.0030000000260770321f, 0.014000000432133675f, footprint_2)));
    var chips_0 : vec2<f32> = vec2<f32>(0.62999999523162842f) * (vec2<f32>(aggregateNoise_0(uv_2 * vec2<f32>(17.0f)), aggregateNoise_0(b_0 * vec2<f32>(23.0f))) * vec2<f32>((1.0f - smoothstep(0.014000000432133675f, 0.064999997615814209f, footprint_2)))) + vec2<f32>(0.75999999046325684f) * grit_0 + vec2<f32>(0.57999998331069946f) * (vec2<f32>(aggregateNoise_0(a_0 * vec2<f32>(326.0f)), aggregateNoise_0(b_0 * vec2<f32>(452.0f))) * vec2<f32>((1.0f - smoothstep(0.000699999975040555f, 0.0035000001080334187f, footprint_2))));
    var _S61 : f32 = chips_0.x;
    var _S62 : f32 = chips_0.y;
    var change_0 : vec3<f32> = vec3<f32>(_S61, _S62 - _S61 * 0.40000000596046448f, _S62);
    var seam_0 : f32 = (1.0f - smoothstep(0.019999999552965164f, 0.23999999463558197f, abs(sin((_S59 - 0.18999999761581421f * _S58 + 0.12999999523162842f * _S60) * 44.0f + strata_0 * 2.7999999523162842f + _S62 * 0.64999997615814209f)))) * (1.0f - smoothstep(0.0060000000521540642f, 0.039999999105930328f, footprint_2));
    if(rock_0)
    {
        change_0[i32(1)] = change_0[i32(1)] + 0.18999999761581421f * seam_0;
        var _S63 : vec3<f32> = (*paint_0) * vec3<f32>((1.0f - 0.37999999523162842f * seam_0));
        (*paint_0) = _S63;
        (*paint_0) = _S63 + vec3<f32>(0.18999999761581421f, 0.15999999642372131f, 0.11999999731779099f) * vec3<f32>(smoothstep(0.27000001072883606f, 0.55000001192092896f, strata_0 + grit_0.y * 0.36000001430511475f)) * vec3<f32>(saturate((*n_1).y + 0.30000001192092896f));
    }
    var _S64 : vec3<f32> = (*n_1);
    var _S65 : vec3<f32> = change_0 - (*n_1) * vec3<f32>(dot((*n_1), change_0));
    var _S66 : f32;
    if(rock_0)
    {
        _S66 = 0.55000001192092896f;
    }
    else
    {
        _S66 = 0.72000002861022949f;
    }
    (*n_1) = normalize(_S64 + _S65 * vec3<f32>(_S66));
    (*paint_0) = (*paint_0) * vec3<f32>(clamp(0.81999999284744263f + 0.38999998569488525f * strata_0 + 0.8399999737739563f * _S61 + 0.55000001192092896f * _S62, 0.18000000715255737f, 1.6799999475479126f));
    (*rough_3) = clamp((*rough_3) + 0.23000000417232513f * _S62, 0.51999998092651367f, 0.99000000953674316f);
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
        var _S67 : vec2<f32> = position_0 - vehicles_1[i_3].center_0.xz;
        var _S68 : RoadVehicle_std430_0 = vehicles_1[i_3];
        var _S69 : vec2<f32> = abs(vec2<f32>(dot(_S67, _S68.axle_0.xy), dot(_S67, vec2<f32>(- _S68.axle_0.y, _S68.axle_0.x)))) - _S68.axle_0.zw;
        var _S70 : vec2<f32> = max(_S69 - vec2<f32>(0.0f, 0.31999999284744263f), vec2<f32>(0.0f));
        var _S71 : vec2<f32> = _S69 * vec2<f32>(5.5f, 4.4000000953674316f);
        var sky_2 : f32 = sky_1 * (1.0f - 0.76999998092651367f * exp2(-7.0f * dot(_S70, _S70))) * (1.0f - 0.92000001668930054f * exp2(- dot(_S71, _S71)));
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
    var _S72 : f32 = u_1.x;
    return mix(mix(h_3.x, h_3.y, _S72), mix(h_3.z, h_3.w, _S72), u_1.y) - 0.5f;
}

fn visibility_0( p_7 : vec3<f32>,  n_2 : vec3<f32>) -> f32
{
    var _S73 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S74 : f32 = dot(n_2, frame_0.sun_0.xyz);
    var _S75 : bool;
    if(_S73)
    {
        _S75 = (_S74 < 0.0f);
    }
    else
    {
        _S75 = false;
    }
    var _S76 : vec3<f32>;
    if(_S75)
    {
        _S76 = - n_2;
    }
    else
    {
        _S76 = n_2;
    }
    var _S77 : Transform_std140_0 = frame_0.light_0;
    var _S78 : vec4<f32> = Transform_apply_0(&(_S77), vec4<f32>(p_7 + vec3<f32>(0.018999999389052391f) * _S76, 1.0f));
    var _S79 : vec2<f32> = _S78.xy;
    var _S80 : vec2<f32> = _S79 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S79)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S75 = true;
    }
    else
    {
        _S75 = ((_S78.z) <= 0.0f);
    }
    if(_S75)
    {
        _S75 = true;
    }
    else
    {
        _S75 = ((_S78.z) >= 1.0f);
    }
    if(_S75)
    {
        return 1.0f;
    }
    var _S81 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S73)
    {
        var _S82 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S83 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S76, _S82), - dot(_S76, _S83)) / vec2<f32>(dot(_S82, _S82), dot(_S83, _S83)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S74))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S81;
    }
    var _S84 : f32 = _S78.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S80), (_S84 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn normalVariance_0( n_3 : vec3<f32>,  scale_0 : f32,  limit_0 : f32) -> f32
{
    var _S85 : vec3<f32> = dpdx(n_3);
    var _S86 : vec3<f32> = dpdy(n_3);
    return min(limit_0, scale_0 * (dot(_S85, _S85) + dot(_S86, _S86)));
}

struct Surface_0
{
    clip_1 : vec4<f32>,
    point_1 : vec4<f32>,
    normal_0 : vec4<f32>,
    paint_1 : vec4<f32>,
    station_0 : vec2<f32>,
    transfer_0 : vec4<f32>,
};

fn matter_0( s_1 : Surface_0,  n_4 : vec3<f32>,  v_0 : vec3<f32>,  l_0 : vec3<f32>,  shadow_0 : f32,  pixelHeight_3 : f32) -> vec3<f32>
{
    var _S87 : f32 = s_1.point_1.w;
    var _S88 : bool = (_S87 > 7.5f);
    var _S89 : f32;
    if(_S88)
    {
        _S89 = saturate(_S87 - 8.0f);
    }
    else
    {
        _S89 = 0.0f;
    }
    var _S90 : f32;
    if(_S88)
    {
        _S90 = 0.0f;
    }
    else
    {
        _S90 = saturate(_S87 - 6.0f);
    }
    var _S91 : f32 = saturate(s_1.paint_1.w);
    var _S92 : f32 = saturate(1.0f - _S90 - _S91 - _S89);
    var _S93 : f32 = s_1.normal_0.w;
    var _S94 : vec3<f32>;
    if(((abs(n_4.z)) < 0.99900001287460327f))
    {
        _S94 = vec3<f32>(0.0f, 0.0f, 1.0f);
    }
    else
    {
        _S94 = vec3<f32>(0.0f, 1.0f, 0.0f);
    }
    var _S95 : vec3<f32> = normalize(cross(n_4, _S94));
    var _S96 : vec3<f32> = cross(_S95, n_4);
    var _S97 : vec3<f32> = normalize(v_0 + l_0);
    var _S98 : f32 = dot(n_4, l_0);
    var _S99 : f32 = saturate(_S98);
    var _S100 : f32 = max(0.0010000000474974513f, dot(n_4, v_0));
    var _S101 : f32 = saturate(dot(n_4, _S97));
    var _S102 : vec2<f32> = mix(vec2<f32>((_S93 * _S93)) * mix(vec2<f32>(1.0f), vec2<f32>(0.51999998092651367f, 1.8500000238418579f), vec2<f32>(_S90)), vec2<f32>(0.054999999701976776f, 0.23000000417232513f) + vec2<f32>(_S93) * vec2<f32>(0.10000000149011612f, 0.31000000238418579f), vec2<f32>(_S89));
    var _S103 : vec2<f32> = sqrt(_S102 * _S102 + vec2<f32>(normalVariance_0(n_4, 0.079999998211860657f, 0.02500000037252903f)));
    var _S104 : f32 = dot(_S97, _S96);
    var _S105 : vec2<f32> = vec2<f32>(_S104, dot(_S97, _S95)) / _S103;
    var _S106 : f32 = max(0.0010000000474974513f, dot(_S105, _S105) + _S101 * _S101);
    var _S107 : f32 = 0.045000001788139343f + 0.95499998331069946f * pow(1.0f - saturate(dot(_S97, v_0)), 5.0f);
    var _S108 : vec3<f32> = s_1.paint_1.xyz;
    var _S109 : f32 = 1.0f - _S100;
    return vec3<f32>(shadow_0) * vec3<f32>(1.6499999761581421f, 1.3200000524520874f, 1.1499999761581421f) * (vec3<f32>((1.0f - _S107)) * _S108 * vec3<f32>(mix(_S99, max(0.0f, _S98 + 0.55000001192092896f) / 2.4024999141693115f, 0.74000000953674316f * _S92)) + vec3<f32>((_S99 * min(5.0f, 3.1400001049041748f * (1.0f / (3.1415929794311523f * _S103.x * _S103.y * _S106 * _S106) * _S107 * 0.5f / max(9.9999997473787516e-05f, _S100 * length(vec3<f32>(_S103 * vec2<f32>(dot(l_0, _S96), dot(l_0, _S95)), _S99)) + _S99 * length(vec3<f32>(_S103 * vec2<f32>(dot(v_0, _S96), dot(v_0, _S95)), _S100)))))))) + environment_0(reflect(- v_0, n_4), _S93, pixelHeight_3) * vec3<f32>((0.039999999105930328f + 0.95999997854232788f * pow(_S109, 5.0f))) * vec3<f32>((0.2199999988079071f + 0.77999997138977051f * _S91)) + sqrt(_S108) * vec3<f32>((0.059999998658895493f + 0.34000000357627869f * _S89 + 0.47999998927116394f * (max(_S89, _S90) * _S109 * _S109 * (1.0f - abs(_S104))) + 0.15999999642372131f * _S92 * (1.0f - _S99))) * vec3<f32>((0.44999998807907104f + 0.55000001192092896f * shadow_0)) + _S108 * vec3<f32>((0.15999999642372131f + 0.23999999463558197f * saturate(n_4.y)));
}

fn panelContact_0( handle_0 : f32,  p_8 : vec2<f32>) -> f32
{
    var base_0 : u32 = u32(round(frame_0.equipmentFinish_0.w)) * u32(12) + u32(round(- handle_0)) - u32(1);
    var _S110 : u32 = u32(contactWords_0[base_0].x);
    var shade_0 : f32 = 0.0f;
    var i_4 : u32 = u32(0);
    loop
    {
        if((i_4 < _S110))
        {
        }
        else
        {
            break;
        }
        var _S111 : u32 = u32(2) * i_4;
        var _S112 : vec4<f32> = contactWords_0[base_0 + u32(1) + _S111];
        var _S113 : vec2<f32> = max(abs(p_8 - _S112.xy) - _S112.zw, vec2<f32>(0.0f));
        var _S114 : f32 = contactWords_0[base_0 + u32(2) + _S111].x;
        var _S115 : f32 = max(shade_0, 0.61000001430511475f * exp2(- dot(_S113, _S113) / max(1.0f, _S114 * _S114 * 0.34999999403953552f)));
        var _S116 : u32 = i_4 + u32(1);
        shade_0 = _S115;
        i_4 = _S116;
    }
    return 1.0f - shade_0;
}

fn deckContact_0( receiver_0 : u32,  p_9 : vec2<f32>,  r_1 : vec3<f32>) -> f32
{
    var _S117 : vec2<f32> = r_1.xz / vec2<f32>(max(0.25f, r_1.y));
    var _S118 : f32 = 1.0f / max(9.9999997473787516e-05f, dot(_S117, _S117));
    var shade_1 : f32 = 0.0f;
    var i_5 : i32 = i32(0);
    loop
    {
        if((i_5 < i32(5)))
        {
        }
        else
        {
            break;
        }
        var _S119 : vec4<f32> = contactWords_0[receiver_0 * u32(12) + u32(i_5)];
        var _S120 : vec2<f32> = p_9 - _S119.xy;
        var _S121 : bool;
        if(((_S119.z) > 0.0f))
        {
            _S121 = (all((((abs(_S120)) < (_S119.zw + vec2<f32>(50.0f))))));
        }
        else
        {
            _S121 = false;
        }
        if(_S121)
        {
            var _S122 : vec2<f32> = _S119.zw;
            var _S123 : vec2<f32> = vec2<f32>(0.0f);
            var _S124 : vec2<f32> = max(abs(_S120) - _S122, _S123);
            var _S125 : vec2<f32> = max(abs(_S120 + vec2<f32>(clamp(- dot(_S120, _S117) * _S118, 4.25f, 10.350000381469727f)) * _S117) - _S122, _S123);
            shade_1 = max(shade_1, 0.20000000298023224f * exp2(- dot(_S124, _S124) / 8.0f) + 0.76999998092651367f * exp2(- dot(_S125, _S125) / 6.0f));
        }
        i_5 = i_5 + i32(1);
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
        var _S126 : vec4<f32> = contactWords_0[receiver_0 * u32(12) + u32(i32(5) + j_1)];
        var _S127 : f32 = max(0.0f, length(p_9 - _S126.xy) - _S126.z);
        var _S128 : f32 = _S126.w;
        if((_S128 > 0.0f))
        {
            shade_1 = max(shade_1, 0.34999999403953552f * exp2(- _S127 * 8.0f / _S128));
        }
        j_1 = j_1 + i32(1);
    }
    return 1.0f - shade_1;
}

fn bankContact_0( receiver_1 : u32,  p_10 : vec2<f32>) -> f32
{
    var shade_2 : f32 = 0.0f;
    var i_6 : i32 = i32(0);
    loop
    {
        if((i_6 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S129 : u32 = receiver_1 * u32(12);
        var _S130 : vec4<f32> = contactWords_0[_S129 + u32(i32(9) + i_6)];
        var _S131 : vec2<f32> = _S130.zw;
        if((all((((abs(_S131)) > vec2<f32>(0.0f))))))
        {
            var _S132 : vec2<f32>;
            if(i_6 == i32(0))
            {
                _S132 = contactWords_0[_S129 + u32(11)].xy;
            }
            else
            {
                _S132 = contactWords_0[_S129 + u32(11)].zw;
            }
            var _S133 : vec2<f32> = p_10 - _S130.xy;
            var _S134 : vec2<f32> = vec2<f32>(0.0f);
            var _S135 : vec2<f32> = max(abs(_S133 - clamp(round(_S133 / _S131), _S134, vec2<f32>(3.0f)) * _S131) - _S132, _S134);
            shade_2 = max(shade_2, 0.4699999988079071f * exp2(- dot(_S135, _S135) / 26.0f));
        }
        i_6 = i_6 + i32(1);
    }
    return 1.0f - shade_2;
}

struct LightPlane_0
{
     centre_0 : vec3<f32>,
     axis_0 : vec3<f32>,
     right_0 : vec3<f32>,
     up_1 : vec3<f32>,
};

fn LightPlane_x24init_0( centre_1 : vec3<f32>,  axis_1 : vec3<f32>,  right_1 : vec3<f32>,  up_2 : vec3<f32>) -> LightPlane_0
{
    var _S136 : LightPlane_0;
    _S136.centre_0 = centre_1;
    _S136.axis_0 = axis_1;
    _S136.right_0 = right_1;
    _S136.up_1 = up_2;
    return _S136;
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
    var _S137 : vec3<f32> = light_1.centre_2 * vec3<f32>(1.0f, 1.0f, zSign_0);
    var _S138 : vec3<f32> = normalize(_S137 - vec3<f32>(0.0f, 99.0f, 8.0f * zSign_0));
    var _S139 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S138));
    return LightPlane_x24init_0(_S137, _S138, _S139, cross(_S138, _S139));
}

fn panelFlux_0( light_2 : Panel_0,  club_1 : f32) -> vec3<f32>
{
    return mix(light_2.studio_0, light_2.club_0, vec3<f32>(club_1));
}

fn fittedPanel_0( p_11 : vec3<f32>,  r_2 : vec3<f32>,  light_3 : Panel_0,  blur_1 : f32,  club_2 : f32) -> vec3<f32>
{
    var _S140 : LightPlane_0 = panelPlane_0(light_3, -1.0f);
    var _S141 : f32 = dot(_S140.centre_0 - p_11, _S140.axis_0) / max(0.0099999997764825821f, dot(r_2, _S140.axis_0));
    var _S142 : vec3<f32> = p_11 + r_2 * vec3<f32>(_S141) - _S140.centre_0;
    var _S143 : f32 = max(1.0f, blur_1 * _S141);
    var _S144 : vec2<f32> = vec2<f32>(1.0f) - smoothstep(vec2<f32>(- _S143), vec2<f32>(_S143), abs(vec2<f32>(dot(_S142, _S140.right_0), dot(_S142, _S140.up_1))) - vec2<f32>(0.5f) * light_3.size_0);
    var _S145 : f32 = _S144.x * _S144.y * saturate(_S141 * 0.0099999997764825821f);
    if(club_2 == 0.0f)
    {
        return vec3<f32>(_S145);
    }
    return vec3<f32>(_S145) * (panelFlux_0(light_3, club_2) / light_3.studio_0);
}

fn cellHash_0( cell_0 : vec2<i32>) -> u32
{
    var h_4 : u32 = ((u32(cell_0.x) * u32(2654435769)) ^ ((u32(cell_0.y) * u32(2246822507))));
    var h_5 : u32 = ((h_4 ^ (((h_4 >> (u32(16))))))) * u32(2146121005);
    var h_6 : u32 = ((h_5 ^ (((h_5 >> (u32(15))))))) * u32(2221713035);
    return (h_6 ^ (((h_6 >> (u32(16))))));
}

fn hash2_0( p_12 : vec2<f32>) -> f32
{
    var q_4 : vec3<f32> = fract(p_12.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_5 : vec3<f32> = q_4 + vec3<f32>(dot(q_4, q_4.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_5.x + q_5.y) * q_5.z);
}

fn noise2_0( p_13 : vec2<f32>) -> f32
{
    var i_7 : vec2<f32> = floor(p_13);
    var f_0 : vec2<f32> = fract(p_13);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S146 : f32 = f_1.x;
    return mix(mix(hash2_0(i_7), hash2_0(i_7 + vec2<f32>(1.0f, 0.0f)), _S146), mix(hash2_0(i_7 + vec2<f32>(0.0f, 1.0f)), hash2_0(i_7 + vec2<f32>(1.0f)), _S146), f_1.y);
}

fn walnut_0( p_14 : vec3<f32>) -> vec4<f32>
{
    var _S147 : f32 = p_14.y;
    var x_1 : f32 = p_14.x + _S147 * 0.34999999403953552f;
    var z_1 : f32 = p_14.z + _S147 * 0.75999999046325684f;
    var r_3 : f32 = length(vec2<f32>(x_1 * 0.065999999642372131f, z_1 - 119.0f + (noise2_0(vec2<f32>(x_1 * 0.0080000003799796104f, z_1 * 0.017999999225139618f)) * 15.0f + noise2_0(vec2<f32>(x_1 * 0.024000000208616257f, z_1 * 0.05000000074505806f)) * 2.4000000953674316f)));
    var phase_0 : f32 = r_3 * 3.25f + noise2_0(vec2<f32>(x_1 * 0.05000000074505806f, z_1 * 0.25f)) * 1.2999999523162842f;
    var ring_0 : f32 = 0.5f + 0.5f * cos(phase_0) * (1.0f - smoothstep(1.2000000476837158f, 4.5f, (fwidth((phase_0)))));
    var t_1 : f32 = saturate(0.23000000417232513f + 0.4699999988079071f * noise2_0(vec2<f32>(x_1 * 0.013000000268220901f, r_3 * 0.27500000596046448f)) + 0.2199999988079071f * ring_0 - 0.18000000715255737f * pow(ring_0, 9.0f) + 0.20000000298023224f * (noise2_0(vec2<f32>(x_1 * 0.079999998211860657f, r_3 * 3.0999999046325684f)) - 0.5f));
    return vec4<f32>(mix(vec3<f32>(0.048999998718500137f, 0.012000000104308128f, 0.0060000000521540642f), vec3<f32>(0.54000002145767212f, 0.21600000560283661f, 0.061000000685453415f), vec3<f32>((t_1 * t_1))), 0.49000000953674316f - 0.2199999988079071f * t_1);
}

fn surface_1( localMM_0 : vec3<f32>,  base_1 : vec3<f32>,  weights_0 : vec2<f32>) -> vec4<f32>
{
    var grain_1 : vec4<f32> = walnut_0(localMM_0);
    var _S148 : f32 = max(base_1.x, max(base_1.y, base_1.z));
    var wood_0 : vec4<f32>;
    if((_S148 < 0.0060000000521540642f))
    {
        wood_0 = vec4<f32>(0.008999999612569809f, 0.0030000000260770321f, 0.0010000000474974513f, 0.60000002384185791f);
    }
    else
    {
        if((_S148 < 0.013000000268220901f))
        {
            wood_0 = grain_1 * vec4<f32>(0.25f, 0.2800000011920929f, 0.31000000238418579f, 1.0f);
        }
        else
        {
            if((_S148 < 0.05000000074505806f))
            {
                wood_0 = grain_1;
            }
            else
            {
                if((_S148 < 0.56000000238418579f))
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
    var _S149 : vec3<f32>;
    if((_S148 > 0.56000000238418579f))
    {
        _S149 = vec3<f32>(0.039999999105930328f, 0.72000002861022949f, 0.93999999761581421f);
    }
    else
    {
        _S149 = vec3<f32>(0.0020000000949949026f, 0.004999999888241291f, 0.017999999225139618f);
    }
    return mix(vec4<f32>(base_1, 0.5f), mix(wood_0, vec4<f32>(_S149, 0.41999998688697815f), vec4<f32>(weights_0.y)), vec4<f32>(weights_0.x));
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
    var _S150 : Reflectance_0;
    _S150.f0_0 = f0_1;
    _S150.diffuse_0 = diffuse_1;
    return _S150;
}

fn metallicWorkflow_0( base_2 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_2, vec3<f32>(metal_0)), base_2 * vec3<f32>((1.0f - metal_0)));
}

fn equipment_0( s_2 : Surface_0,  r_4 : vec3<f32>,  shadow_1 : f32,  response_0 : ptr<function, vec4<f32>>,  pixelHeight_4 : f32) -> vec3<f32>
{
    (*response_0) = vec4<f32>(0.0f, 0.0f, 0.0f, 0.11999999731779099f);
    var _S151 : f32 = s_2.point_1.w;
    var _S152 : f32 = 0.80000001192092896f + 0.20000000298023224f * shadow_1;
    var layer_0 : vec4<f32>;
    var occlusion_0 : f32;
    if((_S151 > 14.5f))
    {
        var _S153 : vec3<f32> = s_2.paint_1.xyz;
        var _S154 : f32 = s_2.paint_1.w;
        var _S155 : u32 = u32(round(s_2.station_0.x));
        if((_S154 < -0.5f))
        {
            occlusion_0 = panelContact_0(_S154, _S153.xz);
        }
        else
        {
            if((_S154 < 0.5f))
            {
                occlusion_0 = deckContact_0(_S155, _S153.xz, r_4);
            }
            else
            {
                if((_S154 < 1.5f))
                {
                    occlusion_0 = bankContact_0(_S155, _S153.xz);
                }
                else
                {
                    occlusion_0 = 1.0f;
                }
            }
        }
        var _S156 : vec3<f32>;
        if((_S154 > 1.5f))
        {
            var _S157 : f32 = saturate(s_2.normal_0.y);
            if((_S154 > 3.5f))
            {
                _S156 = vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.43999999761581421f);
            }
            else
            {
                if((_S154 > 2.5f))
                {
                    _S156 = vec3<f32>(0.020999999716877937f, 0.02199999988079071f, 0.024000000208616257f);
                }
                else
                {
                    _S156 = vec3<f32>(0.15000000596046448f, 0.15000000596046448f, 0.16300000250339508f);
                }
            }
            (*response_0) = vec4<f32>(_S156 * vec3<f32>(occlusion_0), 0.12999999523162842f);
            var _S158 : f32 = frame_0.equipmentFinish_0.z;
            var _S159 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
            var _S160 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
            var _S161 : Panel_0 = Panel_0( _S159, _S160, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
            return vec3<f32>((_S152 * occlusion_0 * (0.2800000011920929f + 0.72000002861022949f * _S157))) * (_S156 + vec3<f32>(0.14000000059604645f) * fittedPanel_0(_S153, r_4, _S161, 0.54000002145767212f, _S158));
        }
        var _S162 : f32 = f32(((cellHash_0(vec2<i32>(i32(floor(_S153.z * 4.0f)), i32(0)))) >> (u32(8)))) / 1.6777216e+07f;
        var _S163 : f32 = smoothstep(0.079999998211860657f, 0.34999999403953552f, s_2.clip_1.w * 0.0010000000474974513f / pixelHeight_4);
        var _S164 : vec2<f32> = frame_0.equipmentFinish_0.xy;
        var _S165 : f32 = _S164.x;
        var _S166 : f32 = _S164.y;
        var _S167 : f32 = max(_S165, _S166);
        var _S168 : bool = (_S154 > 0.5f);
        if(_S168)
        {
            _S156 = vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f);
        }
        else
        {
            _S156 = vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f);
        }
        var _S169 : vec4<f32> = vec4<f32>(_S156, 0.5f);
        var _S170 : bool = (_S167 > 0.0f);
        if(_S170)
        {
            layer_0 = surface_1(_S153, _S156, vec2<f32>(_S167, _S166));
        }
        else
        {
            layer_0 = _S169;
        }
        var _S171 : f32 = mix(0.8399999737739563f * s_2.normal_0.w + 0.054999999701976776f * (_S162 - 0.5f) * _S163, layer_0.w, _S165);
        var _S172 : vec3<f32> = layer_0.xyz;
        (*response_0) = vec4<f32>(_S172 * vec3<f32>(occlusion_0), max(0.035000000149011612f, _S171 * 0.20000000298023224f));
        var _S173 : f32 = frame_0.equipmentFinish_0.z;
        var _S174 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S175 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S176 : Panel_0 = Panel_0( _S174, _S175, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S177 : vec3<f32> = fittedPanel_0(_S153, r_4, _S176, _S171, _S173);
        var _S178 : f32 = frame_0.equipmentFinish_0.z;
        var _S179 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S180 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S181 : Panel_0 = Panel_0( _S179, _S180, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S182 : vec3<f32> = fittedPanel_0(_S153, r_4, _S181, _S171, _S178);
        var _S183 : f32 = frame_0.equipmentFinish_0.z;
        var _S184 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S185 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S186 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S187 : Panel_0 = Panel_0( _S184, _S185, _S186, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S188 : vec3<f32> = fittedPanel_0(_S153, r_4, _S187, _S171, _S183);
        var _S189 : f32 = frame_0.equipmentFinish_0.z;
        var _S190 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S191 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S192 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S193 : Panel_0 = Panel_0( _S190, _S191, _S192, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S194 : vec3<f32> = fittedPanel_0(_S153, r_4, _S193, _S171, _S189);
        if(_S170)
        {
            if(_S168)
            {
                _S156 = vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S177 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S182 + vec3<f32>(0.47999998927116394f) * _S188 + vec3<f32>(0.090000003576278687f) * _S194;
            }
            else
            {
                _S156 = vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S177 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S182 + vec3<f32>(0.9100000262260437f) * _S188 + vec3<f32>(0.10999999940395355f) * _S194;
            }
            var _S195 : vec3<f32> = vec3<f32>(1.0f);
            return vec3<f32>((_S152 * occlusion_0)) * (_S172 + _S156 * mix(_S195, vec3<f32>(0.37000000476837158f, 0.27000001072883606f, 0.18000000715255737f), vec3<f32>(_S165)) * mix(_S195, vec3<f32>(0.11999999731779099f, 0.75f, 1.0f), vec3<f32>(_S166)));
        }
        if(_S168)
        {
            return vec3<f32>((_S152 * occlusion_0)) * (vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f) + vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S177 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S182 + vec3<f32>(0.47999998927116394f) * _S188 + vec3<f32>(0.090000003576278687f) * _S194);
        }
        return vec3<f32>((_S152 * occlusion_0)) * (vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f) + vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S177 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S182 + vec3<f32>(0.9100000262260437f) * _S188 + vec3<f32>(0.10999999940395355f) * _S194);
    }
    var _S196 : bool = (_S151 > 13.5f);
    var _S197 : bool;
    if(_S196)
    {
        _S197 = true;
    }
    else
    {
        if((_S151 > 11.5f))
        {
            _S197 = (_S151 < 12.5f);
        }
        else
        {
            _S197 = false;
        }
    }
    if(_S197)
    {
        var _S198 : vec2<f32> = abs(s_2.paint_1.xy * vec2<f32>(2.0f) - vec2<f32>(1.0f));
        var _S199 : f32 = 1.0f - diffuserEdge_0(_S198, 0.60000002384185791f, 1.0f);
        var _S200 : f32 = saturate(s_2.normal_0.y);
        if(_S196)
        {
            var _S201 : f32 = exp(-2.0f * dot(_S198, _S198));
            var _S202 : vec3<f32> = vec3<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S200));
            (*response_0) = vec4<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f, 0.14000000059604645f);
            return _S202 + vec3<f32>(0.054000001400709152f, 0.075000002980232239f, 0.2800000011920929f) * vec3<f32>(s_2.paint_1.w) * vec3<f32>((0.5f + 0.20999999344348907f * _S199 + 0.28999999165534973f * _S201));
        }
        var _S203 : vec3<f32> = vec3<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S200));
        (*response_0) = vec4<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f, 0.15999999642372131f);
        return _S203 + vec3<f32>(0.55000001192092896f, 0.15999999642372131f, 0.070000000298023224f) * vec3<f32>(s_2.paint_1.w) * vec3<f32>((0.51999998092651367f + 0.47999998927116394f * _S199));
    }
    if((_S151 > 12.5f))
    {
        var _S204 : vec3<f32> = s_2.paint_1.xyz * vec3<f32>(0.56999999284744263f) + vec3<f32>(0.045000001788139343f);
        (*response_0) = vec4<f32>(_S204, 0.11999999731779099f);
        return vec3<f32>(_S152) * _S204 + vec3<f32>(0.85000002384185791f, 0.46000000834465027f, 0.052000001072883606f) * vec3<f32>(s_2.paint_1.w);
    }
    var _S205 : f32 = saturate(_S151 - 10.0f);
    if((_S151 > 11.0f))
    {
        var _S206 : f32 = s_2.paint_1.x;
        var _S207 : f32 = r_4.y;
        if((_S207 < 0.0f))
        {
            occlusion_0 = 177.80000305175781f - s_2.paint_1.y;
        }
        else
        {
            occlusion_0 = s_2.paint_1.y;
        }
        var _S208 : vec3<f32> = vec3<f32>(_S206, occlusion_0, s_2.paint_1.z);
        var _S209 : vec3<f32> = vec3<f32>(r_4.x, abs(_S207), r_4.z);
        var _S210 : f32 = frame_0.equipmentFinish_0.z;
        var _S211 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S212 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S213 : Panel_0 = Panel_0( _S211, _S212, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S214 : vec3<f32> = fittedPanel_0(_S208, _S209, _S213, 0.23999999463558197f, _S210);
        var _S215 : f32 = frame_0.equipmentFinish_0.z;
        var _S216 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S217 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S218 : Panel_0 = Panel_0( _S216, _S217, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S219 : vec3<f32> = fittedPanel_0(_S208, _S209, _S218, 0.2199999988079071f, _S215);
        var _S220 : f32 = frame_0.equipmentFinish_0.z;
        var _S221 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S222 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S223 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S224 : Panel_0 = Panel_0( _S221, _S222, _S223, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S225 : vec3<f32> = fittedPanel_0(_S208, _S209, _S224, 0.18999999761581421f, _S220);
        var _S226 : f32 = frame_0.equipmentFinish_0.z;
        var _S227 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S228 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S229 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S230 : Panel_0 = Panel_0( _S227, _S228, _S229, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S231 : f32 = mix(0.34000000357627869f, 1.0f, smoothstep(-0.11999999731779099f, 0.11999999731779099f, _S207));
        var _S232 : vec3<f32> = vec3<f32>(1.7999999523162842f, 1.6399999856948853f, 1.3600000143051147f) * _S214 + vec3<f32>(2.2999999523162842f, 2.7000000476837158f, 3.0999999046325684f) * _S219 + vec3<f32>(1.6499999761581421f) * _S225 + vec3<f32>(0.80000001192092896f) * fittedPanel_0(_S208, _S209, _S230, 0.25999999046325684f, _S226);
        (*response_0) = vec4<f32>(0.059999998658895493f, 0.061000000685453415f, 0.063000001013278961f, 0.045000001788139343f);
        return vec3<f32>(_S152) * vec3<f32>(0.57099997997283936f, 0.58399999141693115f, 0.59700000286102295f) * (vec3<f32>(0.10499999672174454f) + vec3<f32>(_S231) * _S232);
    }
    var _S233 : f32 = s_2.normal_0.w;
    var _S234 : f32 = 0.10499999672174454f + pow(saturate(dot(r_4, normalize(vec3<f32>(-0.60000002384185791f, 0.80000001192092896f, -0.30000001192092896f)))), 10.0f) + 1.3999999761581421f * pow(saturate(dot(r_4, normalize(vec3<f32>(0.64999997615814209f, 0.5f, 0.89999997615814209f)))), 18.0f) + 0.60000002384185791f * pow(saturate(dot(r_4, normalize(vec3<f32>(0.60000002384185791f, 0.60000002384185791f, -0.89999997615814209f)))), 14.0f) + 1.7999999523162842f * pow(abs(dot(r_4, normalize(vec3<f32>(0.87000000476837158f, 0.0f, 0.5f)))), 10.0f / _S233);
    if((all((((s_2.paint_1.xyz) < vec3<f32>(-0.5f))))))
    {
        layer_0 = contactWords_0[u32(round(frame_0.equipmentFinish_0.w)) * u32(12) + u32(round(s_2.paint_1.w))];
    }
    else
    {
        layer_0 = s_2.paint_1;
    }
    var _S235 : vec3<f32> = layer_0.xyz;
    var _S236 : Reflectance_0 = metallicWorkflow_0(_S235, _S205);
    var _S237 : vec3<f32> = _S236.diffuse_0 * vec3<f32>((0.31999999284744263f + 0.62000000476837158f * saturate(s_2.normal_0.y)));
    (*response_0) = vec4<f32>(_S236.diffuse_0, max(0.039999999105930328f, _S233 * 0.23000000417232513f));
    return vec3<f32>(_S152) * (_S237 + _S236.f0_0 * vec3<f32>(_S234)) + _S235 * vec3<f32>(layer_0.w);
}

fn localLighting_0( p_15 : vec3<f32>,  n_5 : vec3<f32>,  r_5 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_2 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S238 : vec3<f32> = vec3<f32>(0.0f);
    var i_8 : u32 = u32(0);
    var sum_2 : vec3<f32> = _S238;
    loop
    {
        if((i_8 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S239 : StripLight_std430_0 = strips_1[i_8];
        var _S240 : bool;
        if(generalOnly_0)
        {
            _S240 = (_S239.radiance_0.w) == 0.0f;
        }
        else
        {
            _S240 = false;
        }
        if(_S240)
        {
            i_8 = i_8 + u32(1);
            continue;
        }
        var _S241 : vec3<f32> = _S239.center_1.xyz - p_15;
        var _S242 : f32 = dot(_S241, _S241);
        var _S243 : f32 = max(_S242, 0.0099999997764825821f);
        var _S244 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S243);
        if((_S244 <= 0.0f))
        {
            i_8 = i_8 + u32(1);
            continue;
        }
        if((_S239.radiance_0.w) == 2.0f)
        {
            var _S245 : vec3<f32> = _S241 * vec3<f32>(inverseSqrt(max(_S242, 1.00000001335143196e-10f)));
            var _S246 : f32 = _S239.across_0.w;
            var _S247 : f32 = _S246 * _S246;
            var _S248 : f32 = max(max(_S242, _S247), 9.99999993922529029e-09f);
            var _S249 : f32 = blur_2 * blur_2 + _S247 / _S248;
            var _S250 : f32 = _S249 + (1.0f - saturate(dot(r_5, _S245)));
            sum_2 = sum_2 + _S239.radiance_0.xyz * vec3<f32>((_S244 * saturate(dot(n_5, _S245)) * 0.31830999255180359f / _S248)) * (albedo_0 + vec3<f32>((0.5f * fresnel_0 * (_S249 / (_S250 * _S250)))));
            i_8 = i_8 + u32(1);
            continue;
        }
        var _S251 : f32 = _S241.y;
        if((_S251 <= 0.0f))
        {
            i_8 = i_8 + u32(1);
            continue;
        }
        var _S252 : f32 = _S239.center_1.w;
        var _S253 : f32 = _S239.across_0.w;
        var _S254 : vec2<f32> = vec2<f32>(_S252, _S253);
        var light_4 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_5, _S241) * _S251 / _S243) * (4.0f * _S252 * _S253 / _S243) * 0.31830999255180359f));
        var _S255 : f32 = r_5.y;
        var light_5 : vec3<f32>;
        if((_S255 > 0.10000000149011612f))
        {
            var _S256 : f32 = _S251 / _S255;
            var _S257 : vec3<f32> = r_5 * vec3<f32>(_S256) - _S241;
            var _S258 : vec3<f32> = _S239.across_0.xyz;
            var _S259 : vec2<f32> = vec2<f32>(dot(_S257, _S258), dot(_S257, cross(_S258, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S260 : f32 = max(0.035000000149011612f, _S256 * blur_2);
            var _S261 : vec2<f32> = vec2<f32>(- _S260);
            var _S262 : vec2<f32> = vec2<f32>(_S260);
            var _S263 : vec2<f32> = smoothstep(_S261, _S262, _S259 + _S254) - smoothstep(_S261, _S262, _S259 - _S254);
            light_5 = light_4 + vec3<f32>((fresnel_0 * _S263.x * _S263.y));
        }
        else
        {
            light_5 = light_4;
        }
        sum_2 = sum_2 + light_5 * _S239.radiance_0.xyz * vec3<f32>(_S244);
        i_8 = i_8 + u32(1);
    }
    return sum_2;
}

fn ringLight_0( p_16 : vec3<f32>,  n_6 : vec3<f32>) -> vec3<f32>
{
    var i_9 : i32 = i32(0);
    var energy_0 : f32 = 0.0f;
    loop
    {
        if((i_9 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S264 : vec4<f32> = frame_0.rings_0[i_9];
        var _S265 : f32 = frame_0.rings_0[i_9].w;
        if((_S265 <= 0.0f))
        {
            break;
        }
        var _S266 : f32 = length(p_16.xz - _S264.xy) - _S264.z;
        var energy_1 : f32 = energy_0 + _S265 * (1.7000000476837158f * exp2(-900.0f * _S266 * _S266) + 0.23999999463558197f * exp2(-42.0f * _S266 * _S266));
        i_9 = i_9 + i32(1);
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

fn shadeMaterial_0( s_3 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>,  pixelHeight_5 : f32) -> vec3<f32>
{
    var _S267 : vec3<f32> = s_3.point_1.xyz;
    var _S268 : vec3<f32> = eye_1 - _S267;
    var _S269 : vec3<f32> = normalize(_S268);
    var _S270 : vec3<f32> = frame_0.sun_0.xyz;
    var _S271 : vec3<f32> = normalize(s_3.normal_0.xyz);
    var n_7 : vec3<f32> = _S271;
    if(((dot(_S271, _S269)) < 0.0f))
    {
        n_7 = - n_7;
    }
    var _S272 : f32 = s_3.point_1.w;
    var _S273 : f32 = s_3.normal_0.w;
    var rough_4 : f32 = clamp(_S273, 0.11999999731779099f, 1.0f);
    var paint_2 : vec3<f32> = s_3.paint_1.xyz;
    var _S274 : f32 = 1.0f - s_3.transfer_0.w;
    if(((abs(_S272 - 24.5f)) < 0.75f))
    {
        mineralSurface_0(_S267, pixelHeight_5 / max(9.9999997473787516e-06f, s_3.clip_1.w * max(0.15000000596046448f, dot(n_7, _S269))), (_S272 > 24.5f), &(paint_2), &(n_7), &(rough_4));
    }
    var _S275 : bool;
    if(((abs(_S272 + 4.5f)) < 0.75f))
    {
        _S275 = ((abs(s_3.station_0.x)) < 4.5f);
    }
    else
    {
        _S275 = false;
    }
    var _S276 : vec2<f32>;
    var access_0 : f32;
    var grit_1 : f32;
    if(_S275)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S276 = _S267.xz;
            }
            else
            {
                _S276 = s_3.station_0;
            }
            access_0 = roadSky_0(_S276);
        }
        else
        {
            access_0 = _S274;
        }
        var _S277 : f32 = s_3.station_0.x;
        var _S278 : vec2<f32> = vec2<f32>(_S277, s_3.station_0.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S279 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S279 < 0.02199999988079071f))
        {
            grit_1 = aggregateNoise_0(_S278 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S279));
        }
        else
        {
            grit_1 = 0.0f;
        }
        var _S280 : f32 = abs(_S277);
        var _S281 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S280 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S282 : f32 = grit_1 + 0.62000000476837158f * aggregateNoise_0(_S278 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S278 * vec2<f32>(5.0f, 2.0f));
        var _S283 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_4) * (1.0f - smoothstep(4.0f, 4.5f, _S280));
        paint_2 = paint_2 * vec3<f32>((1.0f + _S283 * (0.47999998927116394f * _S282 - 0.14000000059604645f * _S281)));
        rough_4 = clamp(rough_4 + _S283 * (0.25f * _S282 - 0.20999999344348907f * _S281), 0.11999999731779099f, 1.0f);
    }
    else
    {
        access_0 = _S274;
    }
    if(((abs(_S272 + 4.0f)) < 0.5f))
    {
        _S275 = ((abs(s_3.station_0.x)) > 4.5f);
    }
    else
    {
        _S275 = false;
    }
    if(_S275)
    {
        var z_2 : f32 = s_3.station_0.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_3.station_0.x);
        var _S284 : f32 = _S267.y;
        var layer_1 : f32 = _S284 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_2 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_2 - 2.0f * across_1);
        var uv_4 : vec2<f32> = vec2<f32>(z_2 + 0.40000000596046448f * across_1, _S284 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_4 * vec2<f32>(4.3000001907348633f));
        var phase_1 : f32 = layer_1 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S268));
        var shelf_0 : f32 = sin(phase_1 + 0.34000000357627869f * sin(phase_1 * 2.0f));
        var seam_1 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_4 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_1 * 3.7000000476837158f + sin(5.0f * z_2)) * detail_1;
        var exposed_0 : f32 = smoothstep(4.5f, 6.1875f, across_1) * (1.0f - saturate(s_3.paint_1.w * 2.0f));
        var _S285 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S286 : f32 = _S285 * _S273;
        var _S287 : f32 = 1.0f - 0.88999998569488525f * _S286;
        var _S288 : f32 = aggregateNoise_0(uv_4 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S289 : f32 = 0.37999999523162842f * _S288;
        var _S290 : vec3<f32> = vec3<f32>(exposed_0);
        paint_2 = mix(paint_2, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_1 * 5.0f + _S288 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * n_7.y + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S289))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, n_7.y + _S289 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S286) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S284 + 1.6000000238418579f * _S288)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_1)), _S290);
        rough_4 = mix(mix(rough_4, 0.72000002861022949f, _S285), 0.62000000476837158f + 0.20000000298023224f * seam_1 + 0.2800000011920929f * chip_0, exposed_0);
        n_7 = normalize(n_7 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_7 * vec3<f32>(n_7.y)) * _S290 * vec3<f32>((0.12999999523162842f * cos(phase_1) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        access_0 = _S287;
    }
    var _S291 : f32 = visibility_0(_S267, n_7);
    if((_S272 > 5.5f))
    {
        _S275 = (_S272 < 9.5f);
    }
    else
    {
        _S275 = false;
    }
    if(_S275)
    {
        return matter_0(s_3, n_7, _S269, _S270, _S291, pixelHeight_5);
    }
    if((_S272 > 9.5f))
    {
        _S275 = (_S272 < 15.5f);
    }
    else
    {
        _S275 = false;
    }
    var base_3 : vec3<f32>;
    if(_S275)
    {
        var _S292 : vec3<f32> = - _S269;
        var response_1 : vec4<f32>;
        var base_4 : vec3<f32> = equipment_0(s_3, reflect(_S292, n_7), _S291, &(response_1), pixelHeight_5);
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_3 = base_4 + localLighting_0(_S267, n_7, reflect(_S292, n_7), response_1.xyz, 0.039999999105930328f, response_1.w, true);
        }
        else
        {
            base_3 = base_4;
        }
        if(((frame_0.rings_0[i32(0)].w) > 0.0f))
        {
            return base_3 + ringLight_0(_S267, n_7);
        }
        return base_3;
    }
    if(((abs(_S272 - 23.0f)) < 0.5f))
    {
        return paint_2 * (vec3<f32>(s_3.paint_1.w) * frame_0.skyLight_0.xyz + vec3<f32>((_S291 * saturate(dot(n_7, _S270)))) * frame_0.directLight_0.xyz);
    }
    var _S293 : bool = ((abs(_S272 - 20.0f)) < 0.5f);
    var _S294 : bool = ((abs(_S272 - 21.0f)) < 0.5f);
    if(_S293)
    {
        _S275 = ((s_3.paint_1.w) < -0.5f);
    }
    else
    {
        _S275 = false;
    }
    var _S295 : f32 = s_3.paint_1.w;
    var _S296 : i32;
    if((_S295 < -1.5f))
    {
        _S296 = i32(1);
    }
    else
    {
        _S296 = i32(0);
    }
    var _S297 : vec4<f32>;
    if(_S275)
    {
        _S297 = frame_0.surface_0[_S296];
    }
    else
    {
        _S297 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S275)
    {
        _S276 = frame_0.detail_0[_S296].xy;
    }
    else
    {
        _S276 = vec2<f32>(0.0f, 1.0f);
    }
    if(((abs(_S272 - 3.0f)) < 0.5f))
    {
        grit_1 = 0.81999999284744263f;
    }
    else
    {
        if(_S293)
        {
            grit_1 = _S297.y;
        }
        else
        {
            grit_1 = 0.0f;
        }
    }
    var _S298 : bool = ((abs(_S272 - 2.0f)) < 0.5f);
    var _S299 : bool = ((abs(_S272 - 28.0f)) < 0.5f);
    var _S300 : bool;
    if(((abs(_S272 - 26.0f)) < 0.5f))
    {
        _S300 = true;
    }
    else
    {
        _S300 = _S299;
    }
    var _S301 : f32;
    if(_S300)
    {
        _S301 = 0.5f + 0.5f * n_7.y;
    }
    else
    {
        _S301 = saturate(n_7.y * 0.68999999761581421f + 0.31000000238418579f);
    }
    var _S302 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S291)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(_S301));
    var _S303 : f32 = saturate(dot(n_7, _S270));
    var _S304 : f32 = saturate(dot(n_7, _S269));
    var _S305 : vec3<f32> = normalize(_S269 + _S270);
    var _S306 : bool;
    if(_S293)
    {
        var _S307 : f32 = _S304 * _S304;
        paint_2 = paint_2 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S307)) + vec3<f32>((0.041999999433755875f * (1.0f - _S307))) * sqrt(paint_2);
        rough_4 = max(rough_4, 0.31999999284744263f);
        var _S308 : f32 = smoothstep(470.0f, 1800.0f, _S304 * s_3.clip_1.w / max(pixelHeight_5, 9.9999997473787516e-06f));
        if(_S275)
        {
            rough_4 = _S297.x;
        }
        var _S309 : f32 = _S297.w;
        if((_S309 > 0.0f))
        {
            var _S310 : f32 = s_3.station_0.x;
            var _S311 : f32 = _S310 + 0.023000000044703484f * sin(s_3.station_0.y * 5.0f + _S310 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_3.station_0 * vec2<f32>(6.0f));
            paint_2 = paint_2 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S311 + 2.0f * sin(37.0f * _S311))) + _S308 * 0.47999998927116394f * aggregateNoise_0(s_3.station_0 * vec2<f32>(390.0f, 14.0f)), _S309));
        }
        var _S312 : f32 = _S276.x;
        if((_S312 > 0.0f))
        {
            paint_2 = mix(paint_2, paint_2.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S304) * 0.86000001430511475f * _S312)));
        }
        if((_S308 > 0.0f))
        {
            _S306 = ((_S276.y) > 0.0f);
        }
        else
        {
            _S306 = false;
        }
        if(_S306)
        {
            var _S313 : f32 = aggregateNoise_0(s_3.station_0 * vec2<f32>(485.0f));
            var _S314 : f32 = aggregateNoise_0(s_3.station_0 * vec2<f32>(-297.0f, 321.0f));
            var _S315 : f32 = _S308 * _S276.y;
            paint_2 = paint_2 * vec3<f32>((1.0f + _S315 * (0.41999998688697815f * _S313 + 0.18999999761581421f * _S314)));
            rough_4 = clamp(rough_4 + _S315 * (0.11999999731779099f * _S314 - 0.079999998211860657f * _S313), 0.11999999731779099f, 1.0f);
        }
    }
    var _S316 : f32 = saturate(dot(n_7, _S305));
    var _S317 : f32 = rough_4 * rough_4;
    var _S318 : f32 = _S317 * _S317;
    var _S319 : f32 = _S316 * _S316;
    var _S320 : f32 = 1.0f - _S319 * (1.0f - _S318);
    var _S321 : f32 = (rough_4 + 1.0f) * (rough_4 + 1.0f) * 0.125f;
    var _S322 : f32 = _S318 / (_S320 * _S320 * 4.0f * mix(_S303, 1.0f, _S321) * mix(_S304, 1.0f, _S321));
    var _S323 : Reflectance_0 = metallicWorkflow_0(paint_2, grit_1);
    var _S324 : vec3<f32> = reflectedRay_0(_S323, saturate(dot(_S305, _S269)));
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S306 = ((abs(_S272 - 24.0f)) < 0.5f);
    }
    else
    {
        _S306 = false;
    }
    var _S325 : vec3<f32> = _S323.diffuse_0 * _S302 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_3.transfer_0.xyz);
    var _S326 : vec3<f32> = paint_2;
    if(_S275)
    {
        _S275 = true;
    }
    else
    {
        _S275 = _S306;
    }
    if(_S275)
    {
        _S275 = true;
    }
    else
    {
        _S275 = _S299;
    }
    if(_S275)
    {
        grit_1 = 0.0f;
    }
    else
    {
        grit_1 = _S295;
    }
    var color_1 : vec3<f32> = _S325 + _S326 * vec3<f32>(grit_1);
    if(_S306)
    {
        grit_1 = clamp(1.0f + 4.0f * _S295, 0.15000000596046448f, 4.0f);
    }
    else
    {
        grit_1 = 1.0f;
    }
    var _S327 : vec3<f32> = vec3<f32>(_S291);
    var _S328 : vec3<f32> = vec3<f32>(1.0f) - _S324;
    var color_2 : vec3<f32> = color_1 + frame_0.directLight_0.xyz * _S327 * vec3<f32>(_S303) * vec3<f32>(grit_1) * (_S328 * _S323.diffuse_0 + _S324 * vec3<f32>(min(_S322, 80.0f)));
    if(_S300)
    {
        base_3 = color_2 + frame_0.directLight_0.xyz * _S327 * vec3<f32>((max(0.0f, dot(n_7, _S270) + 0.34999999403953552f) / 1.8225001096725464f - _S303)) * _S328 * _S323.diffuse_0;
    }
    else
    {
        base_3 = color_2;
    }
    if(_S299)
    {
        base_3 = base_3 + paint_2 * vec3<f32>(0.31999999284744263f, 0.40999999642372131f, 0.15999999642372131f) * (vec3<f32>((0.34000000357627869f * access_0)) * frame_0.skyLight_0.xyz * vec3<f32>((1.0f - _S301)) + _S327 * frame_0.directLight_0.xyz * vec3<f32>(saturate(- dot(n_7, _S270))));
    }
    var _S329 : vec3<f32> = reflect(- _S269, n_7);
    var _S330 : vec3<f32> = normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f));
    var _S331 : f32 = saturate(dot(_S329, _S330));
    var _S332 : vec3<f32> = bounce_0.xyz;
    var _S333 : vec3<f32> = vec3<f32>(bounce_0.w);
    var _S334 : vec3<f32> = vec3<f32>(access_0) * mix(environment_0(_S329, rough_4, pixelHeight_5) + frame_0.rimLight_0.xyz * vec3<f32>(pow(_S331, 10.0f)), _S332, _S333) * reflectedRay_0(_S323, _S304) * vec3<f32>((1.0f - 0.87999999523162842f * rough_4));
    if(_S299)
    {
        grit_1 = 0.11999999731779099f;
    }
    else
    {
        grit_1 = 1.0f;
    }
    var color_3 : vec3<f32> = base_3 + _S334 * vec3<f32>(grit_1);
    if(_S293)
    {
        _S275 = ((_S297.z) > 0.0f);
    }
    else
    {
        _S275 = false;
    }
    if(_S275)
    {
        _S275 = true;
    }
    else
    {
        _S275 = _S294;
    }
    if(_S275)
    {
        var _S335 : f32 = pow(1.0f - _S304, 5.0f);
        var _S336 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S335;
        var _S337 : vec3<f32> = mix(skyline_0(_S329, 0.11999999731779099f, pixelHeight_5), _S332, _S333);
        if(_S294)
        {
            grit_1 = 0.18999999761581421f + 0.81000000238418579f * _S335;
        }
        else
        {
            grit_1 = _S336;
        }
        var _S338 : vec3<f32> = n_7;
        if(_S294)
        {
            base_3 = vec3<f32>(0.0f);
        }
        else
        {
            base_3 = _S323.diffuse_0;
        }
        if(_S294)
        {
            _S301 = 0.023000000044703484f;
        }
        else
        {
            _S301 = 0.046999998390674591f;
        }
        var _S339 : vec3<f32> = localLighting_0(_S267, _S338, _S329, base_3, grit_1, _S301, false);
        var _S340 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S319 * 0.99984002113342285f, 2.0f));
        if(_S294)
        {
            base_3 = paint_2 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            base_3 = color_3;
        }
        var _S341 : vec3<f32> = base_3 * vec3<f32>((1.0f - _S336)) + _S337 * vec3<f32>(grit_1) * vec3<f32>(access_0) + _S339 + vec3<f32>((_S291 * _S303 * min(_S340, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S342 : f32 = _S297.z;
        if(_S342 == 1.0f)
        {
            base_3 = _S341;
        }
        else
        {
            base_3 = mix(base_3, _S341, vec3<f32>(_S342));
        }
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_3 = color_3 + localLighting_0(_S267, n_7, _S329, _S323.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_4 * 0.23000000417232513f), true);
        }
        else
        {
            base_3 = color_3;
        }
    }
    if(((abs(_S272 - 27.0f)) < 0.5f))
    {
        var _S343 : vec3<f32> = normalize(cross(_S330, vec3<f32>(0.0f, 1.0f, 0.0f)));
        var _S344 : vec2<f32> = vec2<f32>(dot(_S329, _S343), dot(_S329, cross(_S343, _S330))) / (vec2<f32>(0.097999997437000275f, 0.061000000685453415f) + vec2<f32>((rough_4 * rough_4 * 0.31000000238418579f)));
        base_3 = base_3 + vec3<f32>((access_0 * (_S331 * exp(- dot(_S344, _S344))))) * (frame_0.skyLight_0.xyz + vec3<f32>(0.25f) * frame_0.rimLight_0.xyz) * vec3<f32>((1.0f - rough_4));
    }
    if(_S298)
    {
        base_3 = vec3<f32>(0.37999999523162842f) * base_3 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S304, 3.0f)));
    }
    return base_3;
}

fn solid_0( s_4 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S345 : f32 = s_4.point_1.w;
    if(((abs(_S345 - 30.0f)) < 0.5f))
    {
        return (textureSampleLevel((displayMap_0), (facingFilter_0), (s_4.paint_1.xy), (0.0f))).xyz;
    }
    var _S346 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        if(((abs(_S345 - 3.0f)) < 0.5f))
        {
            _S346 = true;
        }
        else
        {
            if((_S345 > 19.5f))
            {
                _S346 = (_S345 < 21.5f);
            }
            else
            {
                _S346 = false;
            }
        }
    }
    else
    {
        _S346 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S346)
    {
        var _S347 : vec3<f32> = s_4.point_1.xyz;
        var _S348 : vec3<f32> = reflect(normalize(_S347 - eye_2), normalize(s_4.normal_0.xyz));
        var _S349 : f32 = s_4.normal_0.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S347, _S348, _S349);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S347, _S348, _S349);
            var coverage_0 : f32 = hull_0.w * frame_0.centers_0[i32(0)].w;
            var remaining_0 : f32 = bounce_2.w * (1.0f - coverage_0);
            var opacity_0 : f32 = coverage_0 + remaining_0;
            bounce_1 = vec4<f32>((hull_0.xyz * vec3<f32>(coverage_0) + bounce_2.xyz * vec3<f32>(remaining_0)) / vec3<f32>(max(opacity_0, 9.9999997473787516e-06f)), opacity_0);
        }
        else
        {
            bounce_1 = bounce_2;
        }
        return shadeMaterial_0(s_4, eye_2, bounce_1, frame_0.motion_0.w);
    }
    var _S350 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S346 = (_S345 > 19.5f);
    }
    else
    {
        _S346 = false;
    }
    if(_S346)
    {
        _S346 = (_S345 < 21.5f);
    }
    else
    {
        _S346 = false;
    }
    if(_S346)
    {
        var _S351 : vec3<f32> = s_4.point_1.xyz;
        bounce_1 = otherVehicle_0(_S351, reflect(normalize(_S351 - eye_2), normalize(s_4.normal_0.xyz)), s_4.normal_0.w);
    }
    else
    {
        bounce_1 = _S350;
    }
    return shadeMaterial_0(s_4, eye_2, bounce_1, frame_0.motion_0.w);
}

fn downwelling_1( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn atmosphere_0( ray_7 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_7, 0.0f, frame_0.motion_0.w);
}

fn mist_0( color_4 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return color_4 * downwelling_1(frame_0.eye_0.y - delta_0.y, frame_0.downwelling_0);
    }
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        var _S352 : f32 = length(delta_0);
        return mix(atmosphere_0(- normalize(delta_0)), color_4, exp(vec3<f32>(- _S352) * vec3<f32>(0.012000000104308128f, 0.008999999612569809f, 0.0060000000521540642f) * vec3<f32>((1.0f - exp(-0.045000001788139343f * _S352)))));
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_4, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
}

fn beam_0( ray_8 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S353 : vec3<f32> = frame_0.sun_0.xyz;
    var _S354 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S355 : vec3<f32> = _S354 - _S353 * vec3<f32>(dot(_S354, _S353));
    var _S356 : vec3<f32> = ray_8 - _S353 * vec3<f32>(dot(ray_8, _S353));
    var _S357 : f32 = max(dot(_S356, _S356), 9.9999997473787516e-06f);
    var _S358 : f32 = - dot(_S355, _S356) / _S357;
    var _S359 : vec3<f32> = _S355 + vec3<f32>(_S358) * _S356;
    var _S360 : f32 = frame_0.shaft_0.w;
    var _S361 : f32 = _S360 * _S360;
    var _S362 : f32 = sqrt(max(0.0f, _S361 - dot(_S359, _S359)) / _S357);
    var _S363 : f32 = max(0.0f, _S358 - _S362);
    var _S364 : f32 = (min(end_0, _S358 + _S362) - _S363) / 12.0f;
    if((_S364 <= 0.0f))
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
        var _S365 : vec3<f32> = _S354 + vec3<f32>((_S363 + (f32(j_2) + 0.5f) * _S364)) * ray_8;
        var _S366 : f32 = dot(_S365, _S353);
        var _S367 : vec3<f32> = _S365 - _S353 * vec3<f32>(_S366);
        var _S368 : Transform_std140_0 = frame_0.light_0;
        var _S369 : vec4<f32> = Transform_apply_0(&(_S368), vec4<f32>(_S365 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S369.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S369.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S367, _S367) / _S361) * smoothstep(-1.0f, 1.0f, _S366) * (1.0f - smoothstep(7.0f, 10.0f, _S366));
        j_2 = j_2 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S364) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_0 : vec3<f32>,  p_17 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_0;
    }
    var _S370 : vec3<f32> = p_17 - frame_0.eye_0.xyz;
    return c_0 + beam_0(normalize(_S370), length(_S370));
}

struct DiscOutput_0
{
    @location(0) color_5 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

struct pixelInput_0
{
    @location(0) ndc_1 : vec2<f32>,
};

@fragment
fn developDisc( _S371 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> DiscOutput_0
{
    var hit_1 : DiscHit_std430_0 = resolvedDiscs_0[u32(clip_2.y) * u32(round(1.0f / frame_0.motion_0.z)) + u32(clip_2.x)];
    var _S372 : f32 = hit_1.normalValid_0.w;
    if(_S372 == 0.0f)
    {
        discard;
    }
    var depth_1 : f32 = hit_1.paintDepth_0.w;
    var _S373 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S374 : vec4<f32> = Transform_apply_0(&(_S373), vec4<f32>(_S371.ndc_1, depth_1, 1.0f));
    var _S375 : f32 = _S374.w;
    var p_18 : vec3<f32> = _S374.xyz / vec3<f32>(_S375);
    var s_5 : Surface_0;
    s_5.clip_1 = vec4<f32>(clip_2.xy, depth_1, _S375);
    var soil_0 : bool = _S372 == 24.0f;
    var _S376 : f32;
    if(soil_0)
    {
        _S376 = 24.0f;
    }
    else
    {
        _S376 = 25.0f;
    }
    s_5.point_1 = vec4<f32>(p_18, _S376);
    var _S377 : vec3<f32> = hit_1.normalValid_0.xyz;
    if(soil_0)
    {
        _S376 = 0.88999998569488525f;
    }
    else
    {
        _S376 = 0.81999999284744263f;
    }
    s_5.normal_0 = vec4<f32>(_S377, _S376);
    s_5.paint_1 = vec4<f32>(hit_1.paintDepth_0.xyz, 0.0f);
    s_5.station_0 = p_18.xz;
    s_5.transfer_0 = vec4<f32>(0.0f);
    var o_0 : DiscOutput_0;
    o_0.color_5 = vec4<f32>(aerial_0(mist_0(solid_0(s_5, frame_0.eye_0.xyz), frame_0.eye_0.xyz - p_18), p_18), 0.0f);
    o_0.depth_0 = depth_1;
    return o_0;
}
