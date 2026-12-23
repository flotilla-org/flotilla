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
struct StripLight_std430_0
{
    @align(16) center_0 : vec4<f32>,
    @align(16) across_0 : vec4<f32>,
    @align(16) radiance_0 : vec4<f32>,
};

@binding(6) @group(0) var<storage, read> strips_1 : array<StripLight_std430_0>;

struct RoadVehicle_std430_0
{
    @align(16) center_1 : vec4<f32>,
    @align(16) axle_0 : vec4<f32>,
};

@binding(7) @group(0) var<storage, read> vehicles_1 : array<RoadVehicle_std430_0>;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

fn place_0( point_0 : ptr<function, vec4<f32>>,  normal_0 : ptr<function, vec4<f32>>)
{
    if((((*point_0).w) >= 32.0f))
    {
        (*point_0)[i32(3)] = (*point_0)[i32(3)] - 32.0f;
        return;
    }
    if(((frame_0.course_0.z) < 0.0f))
    {
        if((((*point_0).w) >= 9.5f))
        {
            return;
        }
        var station_0 : f32 = clamp((*point_0).z + 16.0f, 0.0f, 63.0f);
        var _S1 : u32 = min(u32(station_0), u32(62));
        var samplePoint_0 : vec4<f32> = mix(frame_0.route_0[_S1], frame_0.route_0[_S1 + u32(1)], vec4<f32>((station_0 - f32(_S1))));
        var t_0 : vec2<f32> = normalize(samplePoint_0.zw);
        var right_0 : vec2<f32> = vec2<f32>(t_0.y, - t_0.x);
        var scale_0 : f32 = 1.0f - (*point_0).x * dot(right_0, frame_0.route_0[_S1 + u32(1)].zw - frame_0.route_0[_S1].zw);
        var _S2 : vec2<f32> = samplePoint_0.xy + right_0 * vec2<f32>((*point_0).x);
        (*point_0).x = _S2.x;
        (*point_0).z = _S2.y;
        var _S3 : vec2<f32> = right_0 * vec2<f32>((*normal_0).x) + t_0 * vec2<f32>(((*normal_0).z / scale_0));
        (*normal_0).x = _S3.x;
        (*normal_0).z = _S3.y;
        return;
    }
    var k_0 : f32 = frame_0.course_0.x;
    var start_0 : f32 = frame_0.course_0.y;
    var _S4 : bool;
    if(k_0 == 0.0f)
    {
        _S4 = true;
    }
    else
    {
        _S4 = (((*point_0).z) <= start_0);
    }
    if(_S4)
    {
        return;
    }
    var d_0 : f32 = min((*point_0).z, frame_0.course_0.z) - start_0;
    var x_1 : f32 = clamp((*point_0).x, - frame_0.course_0.w, frame_0.course_0.w);
    var _S5 : f32 = k_0 * d_0;
    var s_0 : f32 = sin(_S5);
    var c_0 : f32 = cos(_S5);
    var _S6 : vec2<f32> = (*point_0).xz + vec2<f32>(s_0 * s_0 / (k_0 * (1.0f + c_0)) + x_1 * (c_0 - 1.0f), s_0 / k_0 - x_1 * s_0 - d_0);
    (*point_0).x = _S6.x;
    (*point_0).z = _S6.y;
    var nz_0 : f32 = (*normal_0).z / (1.0f - k_0 * x_1);
    var _S7 : vec2<f32> = vec2<f32>(c_0 * (*normal_0).x + s_0 * nz_0, c_0 * nz_0 - s_0 * (*normal_0).x);
    (*normal_0).x = _S7.x;
    (*normal_0).z = _S7.y;
    return;
}

fn sprayLighting_0( center_2 : vec3<f32>,  light_1 : vec3<f32>,  tail_0 : f32) -> vec3<f32>
{
    var i_0 : u32 = u32(0);
    var _S8 : vec3<f32> = light_1;
    loop
    {
        if((i_0 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S9 : StripLight_std430_0 = strips_1[i_0];
        var _S10 : vec3<f32> = _S9.center_0.xyz - center_2;
        var _S11 : f32 = max(dot(_S10, _S10), 1.0f);
        var _S12 : vec3<f32> = _S8 + _S9.radiance_0.xyz * vec3<f32>((4.0f * _S9.center_0.w * _S9.across_0.w * max(0.0f, _S10.y) * inverseSqrt(_S11) / _S11)) * vec3<f32>((1.0f - smoothstep(64.0f, 144.0f, _S11)));
        i_0 = i_0 + u32(1);
        _S8 = _S12;
    }
    i_0 = u32(0);
    loop
    {
        if((i_0 < (frame_0.lighting_0.vehicles_0)))
        {
        }
        else
        {
            break;
        }
        var _S13 : vec3<f32> = center_2 - vehicles_1[i_0].center_1.xyz;
        var _S14 : vec2<f32> = vehicles_1[i_0].axle_0.xy;
        var _S15 : vec2<f32> = _S13.xz;
        var _S16 : f32 = dot(_S15, vec2<f32>(- _S14.y, _S14.x)) + 2.059999942779541f;
        var _S17 : f32 = abs(dot(_S15, _S14)) - 0.56000000238418579f;
        var _S18 : f32 = _S13.y;
        var _S19 : vec3<f32> = _S8 + vec3<f32>(3.2000000476837158f, 0.035000000149011612f, 0.090000003576278687f) * vec3<f32>((saturate(- _S16 * 5.0f) / (1.0f + 9.0f * (_S17 * _S17 + _S18 * _S18) + 1.7999999523162842f * _S16 * _S16))) * vec3<f32>(tail_0);
        i_0 = i_0 + u32(1);
        _S8 = _S19;
    }
    return _S8;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

struct SheetVertex_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) point_1 : vec3<f32>,
    @location(1) film_0 : vec4<f32>,
    @location(2) light_2 : vec3<f32>,
};

fn liftSheet_0( id_0 : u32,  a_0 : vec4<f32>,  b_0 : vec4<f32>,  c_1 : vec4<f32>,  d_1 : vec4<f32>,  mirror_0 : bool) -> SheetVertex_0
{
    var k_1 : u32 = id_0 % u32(6);
    var newer_0 : bool;
    if(k_1 == u32(1))
    {
        newer_0 = true;
    }
    else
    {
        newer_0 = k_1 == u32(4);
    }
    if(newer_0)
    {
        newer_0 = true;
    }
    else
    {
        newer_0 = k_1 == u32(5);
    }
    var _S20 : f32 = f32(id_0 / u32(36));
    var _S21 : f32;
    if(newer_0)
    {
        _S21 = 1.0f;
    }
    else
    {
        _S21 = 0.0f;
    }
    var _S22 : f32 = _S20 + _S21;
    var _S23 : vec4<f32> = mix(a_0, c_1, vec4<f32>((_S22 / 3.0f)));
    var _S24 : vec4<f32> = mix(b_0, d_1, vec4<f32>((_S22 / 3.0f)));
    var _S25 : f32 = f32(id_0 / u32(6) % u32(6));
    if(k_1 == u32(2))
    {
        newer_0 = true;
    }
    else
    {
        newer_0 = k_1 == u32(3);
    }
    if(newer_0)
    {
        newer_0 = true;
    }
    else
    {
        newer_0 = k_1 == u32(5);
    }
    var _S26 : f32 = (_S25 + f32(newer_0)) / 6.0f;
    var _S27 : f32 = _S23.w;
    var _S28 : f32 = (frame_0.motion_0.x - _S27) * 72.0f + _S23.x * 14.0f;
    var _S29 : vec3<f32> = _S24.xyz;
    var _S30 : vec3<f32> = _S23.xyz;
    var _S31 : vec3<f32> = _S29 - _S30;
    var p_1 : vec3<f32> = mix(_S30, _S29, vec3<f32>(_S26));
    var _S32 : vec2<f32> = _S31.xz;
    var _S33 : f32 = 1.0f - _S26;
    var _S34 : f32 = _S31.y;
    p_1[i32(1)] = p_1[i32(1)] + length(_S32) * 0.57999998331069946f * _S26 * _S33 + _S34 * _S26 * (0.11999999731779099f * sin(_S28 + _S26 * 6.0f) + 0.094999998807907104f * _S26 * sin(_S28 * 3.369999885559082f + _S26 * 4.0f));
    p_1[i32(2)] = p_1[i32(2)] + _S34 * 0.061999998986721039f * _S26 * sin(_S28 * 2.2999999523162842f + _S26 * 5.0f);
    var _S35 : vec2<f32> = p_1.xz - _S32 * vec2<f32>((0.75999999046325684f * _S26 * _S33 + 0.090000003576278687f * _S26 * sin(_S28 + _S26 * 8.0f)));
    p_1.x = _S35.x;
    p_1.z = _S35.y;
    var world_0 : vec4<f32> = vec4<f32>(p_1, 0.0f);
    var normal_1 : vec4<f32> = vec4<f32>(0.0f, 1.0f, 0.0f, 0.0f);
    place_0(&(world_0), &(normal_1));
    var o_0 : SheetVertex_0;
    o_0.point_1 = world_0.xyz;
    var _S36 : f32 = _S24.w;
    if(mirror_0)
    {
        _S21 = -1.0f;
    }
    else
    {
        _S21 = 1.0f;
    }
    o_0.film_0 = vec4<f32>(_S26, _S27, _S36, _S21);
    o_0.light_2 = sprayLighting_0(world_0.xyz, vec3<f32>(0.2199999988079071f, 0.40000000596046448f, 0.55000001192092896f), 0.37999999523162842f);
    if(mirror_0)
    {
        world_0[i32(1)] = - world_0.y;
    }
    var _S37 : Transform_std140_0 = frame_0.camera_0;
    var _S38 : vec4<f32> = Transform_apply_0(&(_S37), vec4<f32>(world_0.xyz, 1.0f));
    o_0.clip_0 = _S38;
    return o_0;
}

struct vertexInput_0
{
    @location(0) a_1 : vec4<f32>,
    @location(1) b_1 : vec4<f32>,
    @location(2) c_2 : vec4<f32>,
    @location(3) d_2 : vec4<f32>,
};

@vertex
fn sheetView( _S39 : vertexInput_0, @builtin(vertex_index) id_1 : u32) -> SheetVertex_0
{
    return liftSheet_0(id_1, _S39.a_1, _S39.b_1, _S39.c_2, _S39.d_2, false);
}

struct vertexInput_1
{
    @location(0) a_2 : vec4<f32>,
    @location(1) b_2 : vec4<f32>,
    @location(2) c_3 : vec4<f32>,
    @location(3) d_3 : vec4<f32>,
};

@vertex
fn sheetMirror( _S40 : vertexInput_1, @builtin(vertex_index) id_2 : u32) -> SheetVertex_0
{
    return liftSheet_0(id_2, _S40.a_2, _S40.b_2, _S40.c_3, _S40.d_3, true);
}

fn aggregateNoise_0( q_0 : vec2<f32>) -> f32
{
    var _S41 : vec2<i32> = vec2<i32>(floor(q_0));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S41.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S41.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var value_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var _S42 : vec2<f32> = smoothstep(vec2<f32>(0.0f), vec2<f32>(1.0f), fract(q_0));
    var _S43 : f32 = _S42.x;
    return mix(mix(value_0.x, value_0.y, _S43), mix(value_0.z, value_0.w, _S43), _S42.y) - 0.5f;
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) point_2 : vec3<f32>,
    @location(1) film_1 : vec4<f32>,
    @location(2) light_3 : vec3<f32>,
};

@fragment
fn scatterSheet( _S44 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S45 : f32 = _S44.film_1.x;
    var _S46 : f32 = _S44.film_1.y;
    var _S47 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, _S44.film_1.w, 1.0f) - _S44.point_2;
    var _S48 : vec3<f32> = normalize(_S47);
    var _S49 : vec3<f32> = cross(dpdx(_S44.point_2), dpdy(_S44.point_2));
    var _S50 : vec3<f32> = _S49 * vec3<f32>(inverseSqrt(max(1.00000004581370497e-18f, dot(_S49, _S49))));
    var _S51 : Transform_std140_0 = frame_0.light_0;
    var _S52 : vec4<f32> = Transform_apply_0(&(_S51), vec4<f32>(_S44.point_2, 1.0f));
    var _S53 : f32 = (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S52.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S52.z - 0.00023000000510364771f)));
    var _S54 : vec2<f32> = vec2<f32>(_S45 * 9.0f + _S46 * 8.0f, (frame_0.motion_0.x - _S46) * 195.0f + _S44.point_2.x * 4.0f);
    var _S55 : f32 = aggregateNoise_0(_S54 * vec2<f32>(4.3000001907348633f));
    var _S56 : f32 = 0.72000002861022949f * aggregateNoise_0(_S54) + 0.57999998331069946f * aggregateNoise_0(_S54 * vec2<f32>(0.36000001430511475f, 3.5f) + vec2<f32>((0.69999998807907104f * _S55))) + 0.52999997138977051f * _S55;
    var _S57 : f32 = (1.0f - smoothstep(0.15999999642372131f, 0.5f, max(length(dpdx(_S54)), length(dpdy(_S54))))) * aggregateNoise_0(_S54 * vec2<f32>(11.0f, 14.0f));
    var _S58 : f32 = smoothstep(0.68999999761581421f, 0.94999998807907104f, _S45);
    var _S59 : f32 = 1.0f - exp(- (_S44.film_1.z * (saturate(1.2899999618530273f + 2.5499999523162842f * _S56 + _S57 - _S45 * _S45 * 0.92000001668930054f - _S46 * 2.4000000953674316f) * (1.0f - smoothstep(0.75f, 1.0f, _S45 + 0.17000000178813934f * min(_S56, 0.0f) * (1.0f - _S45)))) * (0.76999998092651367f + 0.81999999284744263f * _S58 + 0.46000000834465027f * pow(1.0f - saturate(abs(dot(_S50, _S48))), 3.0f)) * smoothstep(0.30000001192092896f, 1.25f, length(_S47)) * smoothstep(0.0f, 0.074000000953674316f, _S45) * smoothstep(0.0f, 0.035000000149011612f, _S44.point_2.y)));
    var _S60 : pixelOutput_0 = pixelOutput_0( vec4<f32>((_S44.light_3 * vec3<f32>((0.55000001192092896f + 0.75f * _S53)) * vec3<f32>((1.2400000095367432f + _S58 * 0.62000000476837158f + _S56 * 0.86000001430511475f + 0.63999998569488525f * _S57)) + vec3<f32>(_S53) * vec3<f32>(2.0f, 1.3999999761581421f, 0.69999998807907104f) * vec3<f32>(pow(saturate(dot(reflect(- _S48, _S50), frame_0.sun_0.xyz)), 42.0f))) * vec3<f32>(_S59), _S59) );
    return _S60;
}

struct Plume_0
{
    @builtin(position) clip_2 : vec4<f32>,
    @location(0) footprint_0 : vec2<f32>,
    @location(1) radiance_1 : vec4<f32>,
    @location(2) center_3 : vec3<f32>,
};

fn plume_0( id_3 : u32,  parcel_0 : vec4<f32>,  motion_1 : vec4<f32>,  mirror_1 : bool) -> Plume_0
{
    var _S61 : vec3<f32> = parcel_0.xyz;
    var p_2 : vec4<f32> = vec4<f32>(_S61, 0.0f);
    var q_1 : vec4<f32> = vec4<f32>(_S61 + (motion_1.xyz - vec3<f32>(0.0f, 0.0f, frame_0.motion_0.y)) / vec3<f32>(240.0f), 0.0f);
    var n_0 : vec4<f32> = vec4<f32>(0.0f, 1.0f, 0.0f, 0.0f);
    place_0(&(p_2), &(n_0));
    place_0(&(q_1), &(n_0));
    var _S62 : vec3<f32> = p_2.xyz;
    if(mirror_1)
    {
        p_2[i32(1)] = - p_2.y;
        q_1[i32(1)] = - q_1.y;
    }
    var o_1 : Plume_0;
    var _S63 : Transform_std140_0 = frame_0.camera_0;
    var _S64 : vec4<f32> = Transform_apply_0(&(_S63), vec4<f32>(p_2.xyz, 1.0f));
    o_1.clip_2 = _S64;
    var _S65 : bool;
    if(id_3 == u32(1))
    {
        _S65 = true;
    }
    else
    {
        _S65 = id_3 == u32(4);
    }
    if(_S65)
    {
        _S65 = true;
    }
    else
    {
        _S65 = id_3 == u32(5);
    }
    var _S66 : f32;
    if(_S65)
    {
        _S66 = 1.0f;
    }
    else
    {
        _S66 = -1.0f;
    }
    if(id_3 == u32(2))
    {
        _S65 = true;
    }
    else
    {
        _S65 = id_3 == u32(3);
    }
    if(_S65)
    {
        _S65 = true;
    }
    else
    {
        _S65 = id_3 == u32(5);
    }
    var _S67 : f32;
    if(_S65)
    {
        _S67 = 1.0f;
    }
    else
    {
        _S67 = -1.0f;
    }
    var _S68 : vec2<f32> = vec2<f32>(_S66, _S67);
    var _S69 : f32 = max(o_1.clip_2.w, 0.039999999105930328f);
    var _S70 : f32 = length(vec3<f32>(frame_0.camera_0.x_0.y, frame_0.camera_0.y_0.y, frame_0.camera_0.z_0.y));
    var _S71 : vec2<f32> = vec2<f32>(length(vec3<f32>(frame_0.camera_0.x_0.x, frame_0.camera_0.y_0.x, frame_0.camera_0.z_0.x)), _S70);
    var _S72 : Transform_std140_0 = frame_0.camera_0;
    var _S73 : vec4<f32> = Transform_apply_0(&(_S72), vec4<f32>(q_1.xyz - p_2.xyz, 0.0f));
    var _S74 : vec2<f32> = (_S73.xy - o_1.clip_2.xy * vec2<f32>((_S73.w / _S69))) / _S71;
    var _S75 : f32 = length(_S74);
    var _S76 : vec2<f32>;
    if((_S75 > 9.9999997473787516e-06f))
    {
        _S76 = _S74 / vec2<f32>(_S75);
    }
    else
    {
        _S76 = vec2<f32>(1.0f, 0.0f);
    }
    var _S77 : f32 = parcel_0.w;
    var _S78 : f32 = max(_S77, 1.7999999523162842f * frame_0.motion_0.w * _S69 / _S70);
    var _S79 : f32 = sqrt(_S78 * _S78 + _S75 * _S75);
    var _S80 : vec2<f32> = o_1.clip_2.xy + _S71 * (_S76 * vec2<f32>((_S79 * _S66)) + vec2<f32>(- _S76.y, _S76.x) * vec2<f32>((_S78 * _S67)));
    o_1.clip_2.x = _S80.x;
    o_1.clip_2.y = _S80.y;
    o_1.footprint_0 = _S68;
    o_1.center_3 = _S62;
    var _S81 : f32 = motion_1.w * _S77 * _S77 / (_S78 * _S79) * smoothstep(0.34999999403953552f, 1.4800000190734863f, _S69) * smoothstep(0.0f, _S77, _S62.y);
    var _S82 : vec3<f32> = normalize(frame_0.eye_0.xyz - p_2.xyz);
    var _S83 : vec3<f32>;
    if(mirror_1)
    {
        _S83 = frame_0.sun_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f);
    }
    else
    {
        _S83 = frame_0.sun_0.xyz;
    }
    var light_4 : vec3<f32> = sprayLighting_0(_S62, vec3<f32>(0.18000000715255737f, 0.31000000238418579f, 0.47999998927116394f) + vec3<f32>(0.95999997854232788f, 0.64999997615814209f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(- _S82, _S83)), 6.0f)), 1.0f);
    if((_S77 < 0.029999999329447746f))
    {
        _S66 = 1.8500000238418579f;
    }
    else
    {
        _S66 = 1.0f;
    }
    o_1.radiance_1 = vec4<f32>(light_4 * vec3<f32>(_S66), _S81);
    return o_1;
}

struct vertexInput_2
{
    @location(0) parcel_1 : vec4<f32>,
    @location(1) motion_2 : vec4<f32>,
};

@vertex
fn sprayView( _S84 : vertexInput_2, @builtin(vertex_index) id_4 : u32) -> Plume_0
{
    return plume_0(id_4, _S84.parcel_1, _S84.motion_2, false);
}

struct vertexInput_3
{
    @location(0) parcel_2 : vec4<f32>,
    @location(1) motion_3 : vec4<f32>,
};

@vertex
fn sprayMirror( _S85 : vertexInput_3, @builtin(vertex_index) id_5 : u32) -> Plume_0
{
    return plume_0(id_5, _S85.parcel_2, _S85.motion_3, true);
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) footprint_1 : vec2<f32>,
    @location(1) radiance_2 : vec4<f32>,
    @location(2) center_4 : vec3<f32>,
};

@fragment
fn scatterSpray( _S86 : pixelInput_1, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_1
{
    var _S87 : vec2<f32> = _S86.footprint_1;
    var _S88 : f32 = dot(_S87, _S87);
    if((_S88 >= 1.0f))
    {
        discard;
    }
    var _S89 : Transform_std140_0 = frame_0.light_0;
    var _S90 : vec4<f32> = Transform_apply_0(&(_S89), vec4<f32>(_S86.center_4, 1.0f));
    var _S91 : f32 = 1.0f - _S88;
    var _S92 : f32 = 1.0f - exp(- _S86.radiance_2.w * _S91 * _S91);
    var _S93 : pixelOutput_1 = pixelOutput_1( vec4<f32>(_S86.radiance_2.xyz * vec3<f32>((0.4699999988079071f + 0.74000000953674316f * (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S90.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S90.z - 0.00023000000510364771f))))) * vec3<f32>(_S92), _S92) );
    return _S93;
}
