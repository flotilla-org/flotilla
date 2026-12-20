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
struct RoadVehicle_std430_0
{
    @align(16) center_0 : vec4<f32>,
    @align(16) axle_0 : vec4<f32>,
};

@binding(7) @group(0) var<storage, read> vehicles_1 : array<RoadVehicle_std430_0>;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

struct StripLight_std430_0
{
    @align(16) center_1 : vec4<f32>,
    @align(16) across_0 : vec4<f32>,
    @align(16) radiance_0 : vec4<f32>,
};

@binding(6) @group(0) var<storage, read> strips_1 : array<StripLight_std430_0>;

@binding(3) @group(0) var facingMap_0 : texture_2d<f32>;

@binding(4) @group(0) var facingFilter_0 : sampler;

@binding(1) @group(1) var image_0 : texture_2d<f32>;

@binding(0) @group(1) var linearClamp_0 : sampler;

@binding(2) @group(1) var bottom_0 : texture_2d<f32>;

struct Placement_0
{
     translation_0 : vec4<f32>,
     right_0 : vec3<f32>,
     up_0 : vec3<f32>,
     forward_0 : vec3<f32>,
};

fn rotatePart_0( pose_0 : Placement_0,  p_0 : vec3<f32>) -> vec3<f32>
{
    return pose_0.right_0 * vec3<f32>(p_0.x) + pose_0.up_0 * vec3<f32>(p_0.y) + pose_0.forward_0 * vec3<f32>(p_0.z);
}

fn posePart_0( p_1 : ptr<function, vec4<f32>>,  n_0 : ptr<function, vec4<f32>>,  pose_1 : Placement_0)
{
    var _S1 : f32 = pose_1.translation_0.w;
    if(_S1 != 0.0f)
    {
        var _S2 : f32 = (*p_1).x;
        var _S3 : vec3<f32> = rotatePart_0(pose_1, (*p_1).xyz);
        (*p_1).x = _S3.x;
        (*p_1).y = _S3.y;
        (*p_1).z = _S3.z;
        var _S4 : vec3<f32> = rotatePart_0(pose_1, (*n_0).xyz);
        (*n_0).x = _S4.x;
        (*n_0).y = _S4.y;
        (*n_0).z = _S4.z;
        var _S5 : bool;
        if(((*p_1).w) == 22.0f)
        {
            _S5 = (((*p_1).y) < -0.27000001072883606f);
        }
        else
        {
            _S5 = false;
        }
        if(_S5)
        {
            var _S6 : vec3<f32> = (*p_1).xyz - pose_1.right_0 * vec3<f32>(_S2);
            var _S7 : f32 = length(_S6);
            var _S8 : f32 = - _S6.y / _S7;
            var _S9 : f32 = max(0.35499998927116394f * _S8 - 0.34200000762939453f, 0.0f);
            var _S10 : f32 = saturate((_S7 - 0.26899999380111694f) / 0.059999998658895493f);
            (*p_1)[i32(1)] = (*p_1)[i32(1)] + _S9 * _S10;
            var _S11 : vec3<f32> = (*p_1).xyz + pose_1.right_0 * vec3<f32>((_S2 * 2.5f * _S9 * _S10));
            (*p_1).x = _S11.x;
            (*p_1).y = _S11.y;
            (*p_1).z = _S11.z;
            var _S12 : vec3<f32> = vec3<f32>(0.0f, 1.0f, 0.0f) + _S6 * vec3<f32>((_S8 / _S7));
            if((_S9 > 0.0f))
            {
                var _S13 : vec3<f32> = normalize((*n_0).xyz + _S12 * vec3<f32>(((*n_0).y * _S10 * 0.35499998927116394f / _S7)));
                (*n_0).x = _S13.x;
                (*n_0).y = _S13.y;
                (*n_0).z = _S13.z;
            }
        }
        if((_S1 > 1.0f))
        {
            (*p_1)[i32(3)] = (*p_1)[i32(3)] + 32.0f;
        }
    }
    var _S14 : vec3<f32> = (*p_1).xyz + pose_1.translation_0.xyz;
    (*p_1).x = _S14.x;
    (*p_1).y = _S14.y;
    (*p_1).z = _S14.z;
    return;
}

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
        var _S15 : u32 = min(u32(station_0), u32(62));
        var samplePoint_0 : vec4<f32> = mix(frame_0.route_0[_S15], frame_0.route_0[_S15 + u32(1)], vec4<f32>((station_0 - f32(_S15))));
        var t_0 : vec2<f32> = normalize(samplePoint_0.zw);
        var right_1 : vec2<f32> = vec2<f32>(t_0.y, - t_0.x);
        var scale_0 : f32 = 1.0f - (*point_0).x * dot(right_1, frame_0.route_0[_S15 + u32(1)].zw - frame_0.route_0[_S15].zw);
        var _S16 : vec2<f32> = samplePoint_0.xy + right_1 * vec2<f32>((*point_0).x);
        (*point_0).x = _S16.x;
        (*point_0).z = _S16.y;
        var _S17 : vec2<f32> = right_1 * vec2<f32>((*normal_0).x) + t_0 * vec2<f32>(((*normal_0).z / scale_0));
        (*normal_0).x = _S17.x;
        (*normal_0).z = _S17.y;
        return;
    }
    var k_0 : f32 = frame_0.course_0.x;
    var start_0 : f32 = frame_0.course_0.y;
    var _S18 : bool;
    if(k_0 == 0.0f)
    {
        _S18 = true;
    }
    else
    {
        _S18 = (((*point_0).z) <= start_0);
    }
    if(_S18)
    {
        return;
    }
    var d_0 : f32 = min((*point_0).z, frame_0.course_0.z) - start_0;
    var x_1 : f32 = clamp((*point_0).x, - frame_0.course_0.w, frame_0.course_0.w);
    var _S19 : f32 = k_0 * d_0;
    var s_0 : f32 = sin(_S19);
    var c_0 : f32 = cos(_S19);
    var _S20 : vec2<f32> = (*point_0).xz + vec2<f32>(s_0 * s_0 / (k_0 * (1.0f + c_0)) + x_1 * (c_0 - 1.0f), s_0 / k_0 - x_1 * s_0 - d_0);
    (*point_0).x = _S20.x;
    (*point_0).z = _S20.y;
    var nz_0 : f32 = (*normal_0).z / (1.0f - k_0 * x_1);
    var _S21 : vec2<f32> = vec2<f32>(c_0 * (*normal_0).x + s_0 * nz_0, c_0 * nz_0 - s_0 * (*normal_0).x);
    (*normal_0).x = _S21.x;
    (*normal_0).z = _S21.y;
    return;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_2 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_2.x) + (*this_0).y_0 * vec4<f32>(p_2.y) + (*this_0).z_0 * vec4<f32>(p_2.z) + (*this_0).w_0 * vec4<f32>(p_2.w);
}

struct Surface_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) point_1 : vec4<f32>,
    @location(1) normal_1 : vec4<f32>,
    @location(2) paint_0 : vec4<f32>,
    @location(3) station_1 : vec2<f32>,
    @location(4) transfer_0 : vec4<f32>,
};

fn projectWorld_0( point_2 : ptr<function, vec4<f32>>,  normal_2 : ptr<function, vec4<f32>>,  paint_1 : ptr<function, vec4<f32>>,  pose_2 : ptr<function, Placement_0>) -> Surface_0
{
    var _S22 : vec4<f32> = (*point_2);
    var _S23 : vec4<f32> = (*normal_2);
    var _S24 : vec4<f32> = (*paint_1);
    posePart_0(&(_S22), &(_S23), (*pose_2));
    var s_1 : Surface_0;
    s_1.station_1 = _S22.xz;
    s_1.transfer_0 = vec4<f32>(0.0f);
    if(((_S23.w) <= -128.0f))
    {
        var code_0 : u32 = u32(- _S23.w - 128.0f);
        _S23[i32(3)] = f32((code_0 & (u32(255)))) * 0.0099999997764825821f;
        var light_1 : vec3<f32> = vec3<f32>(f32((((code_0 >> (u32(14)))) & (u32(7)))), f32((((code_0 >> (u32(11)))) & (u32(7)))), f32((((code_0 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_1.transfer_0 = vec4<f32>(light_1 * light_1, f32((code_0 >> (u32(17)))) / 127.0f);
    }
    var _S25 : bool;
    if((_S22.w) == 20.0f)
    {
        _S25 = true;
    }
    else
    {
        _S25 = (_S22.w) == 52.0f;
    }
    if(_S25)
    {
        s_1.station_1 = _S24.xy;
        var rgb_0 : u32 = u32(_S24.z);
        var _S26 : vec3<f32> = vec3<f32>(f32((rgb_0 & (u32(255)))), f32((((rgb_0 >> (u32(8)))) & (u32(255)))), f32((rgb_0 >> (u32(16))))) / vec3<f32>(255.0f);
        _S24.x = _S26.x;
        _S24.y = _S26.y;
        _S24.z = _S26.z;
        if(((_S24.w) < 0.5f))
        {
            if(rgb_0 == u32(16433668))
            {
                _S25 = true;
            }
            else
            {
                _S25 = rgb_0 == u32(219647);
            }
            if(_S25)
            {
                _S25 = true;
            }
            else
            {
                _S25 = rgb_0 == u32(5375999);
            }
        }
        else
        {
            _S25 = false;
        }
        if(_S25)
        {
            var _S27 : bool = rgb_0 == u32(5375999);
            var _S28 : i32;
            if(_S27)
            {
                _S28 = i32(1);
            }
            else
            {
                _S28 = i32(0);
            }
            var _S29 : vec4<f32> = frame_0.livery_0[_S28];
            if(((frame_0.livery_0[_S28].w) > 0.0f))
            {
                var _S30 : vec3<f32> = _S29.xyz;
                var _S31 : f32;
                if(_S27)
                {
                    _S31 = -2.0f;
                }
                else
                {
                    _S31 = -1.0f;
                }
                _S24 = vec4<f32>(_S30, _S31);
            }
        }
    }
    place_0(&(_S22), &(_S23));
    var _S32 : Transform_std140_0 = frame_0.camera_0;
    var _S33 : vec4<f32> = Transform_apply_0(&(_S32), vec4<f32>(_S22.xyz, 1.0f));
    s_1.clip_0 = _S33;
    s_1.point_1 = _S22;
    s_1.normal_1 = _S23;
    s_1.paint_0 = _S24;
    return s_1;
}

struct vertexInput_0
{
    @location(0) point_3 : vec4<f32>,
    @location(1) normal_3 : vec4<f32>,
    @location(2) paint_2 : vec4<f32>,
    @location(3) translation_1 : vec4<f32>,
    @location(4) right_2 : vec3<f32>,
    @location(5) up_1 : vec3<f32>,
    @location(6) forward_1 : vec3<f32>,
};

@vertex
fn projectWorld( _S34 : vertexInput_0) -> Surface_0
{
    var _S35 : Placement_0 = Placement_0( _S34.translation_1, _S34.right_2, _S34.up_1, _S34.forward_1 );
    var _S36 : vec4<f32> = _S34.point_3;
    var _S37 : vec4<f32> = _S34.normal_3;
    var _S38 : vec4<f32> = _S34.paint_2;
    posePart_0(&(_S36), &(_S37), _S35);
    var s_2 : Surface_0;
    s_2.station_1 = _S36.xz;
    s_2.transfer_0 = vec4<f32>(0.0f);
    if(((_S37.w) <= -128.0f))
    {
        var code_1 : u32 = u32(- _S37.w - 128.0f);
        _S37[i32(3)] = f32((code_1 & (u32(255)))) * 0.0099999997764825821f;
        var light_2 : vec3<f32> = vec3<f32>(f32((((code_1 >> (u32(14)))) & (u32(7)))), f32((((code_1 >> (u32(11)))) & (u32(7)))), f32((((code_1 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_2.transfer_0 = vec4<f32>(light_2 * light_2, f32((code_1 >> (u32(17)))) / 127.0f);
    }
    var _S39 : bool;
    if((_S36.w) == 20.0f)
    {
        _S39 = true;
    }
    else
    {
        _S39 = (_S36.w) == 52.0f;
    }
    if(_S39)
    {
        s_2.station_1 = _S38.xy;
        var rgb_1 : u32 = u32(_S38.z);
        var _S40 : vec3<f32> = vec3<f32>(f32((rgb_1 & (u32(255)))), f32((((rgb_1 >> (u32(8)))) & (u32(255)))), f32((rgb_1 >> (u32(16))))) / vec3<f32>(255.0f);
        _S38.x = _S40.x;
        _S38.y = _S40.y;
        _S38.z = _S40.z;
        if(((_S38.w) < 0.5f))
        {
            if(rgb_1 == u32(16433668))
            {
                _S39 = true;
            }
            else
            {
                _S39 = rgb_1 == u32(219647);
            }
            if(_S39)
            {
                _S39 = true;
            }
            else
            {
                _S39 = rgb_1 == u32(5375999);
            }
        }
        else
        {
            _S39 = false;
        }
        if(_S39)
        {
            var _S41 : bool = rgb_1 == u32(5375999);
            var _S42 : i32;
            if(_S41)
            {
                _S42 = i32(1);
            }
            else
            {
                _S42 = i32(0);
            }
            var _S43 : vec4<f32> = frame_0.livery_0[_S42];
            if(((frame_0.livery_0[_S42].w) > 0.0f))
            {
                var _S44 : vec3<f32> = _S43.xyz;
                var _S45 : f32;
                if(_S41)
                {
                    _S45 = -2.0f;
                }
                else
                {
                    _S45 = -1.0f;
                }
                _S38 = vec4<f32>(_S44, _S45);
            }
        }
    }
    place_0(&(_S36), &(_S37));
    var _S46 : Transform_std140_0 = frame_0.camera_0;
    var _S47 : vec4<f32> = Transform_apply_0(&(_S46), vec4<f32>(_S36.xyz, 1.0f));
    s_2.clip_0 = _S47;
    s_2.point_1 = _S36;
    s_2.normal_1 = _S37;
    s_2.paint_0 = _S38;
    return s_2;
}

fn water_0( kind_0 : f32) -> bool
{
    return ((abs(kind_0 - 1.0f)) < 0.5f);
}

fn laneAt_0( p_3 : vec3<f32>) -> u32
{
    var _S48 : u32;
    if(((dot(frame_0.lateral_0.xyz, p_3 - vec3<f32>(0.5f) * (frame_0.centers_0[i32(0)].xyz + frame_0.centers_0[i32(1)].xyz))) > 0.0f))
    {
        _S48 = u32(1);
    }
    else
    {
        _S48 = u32(0);
    }
    return _S48;
}

fn longitudinal_0() -> vec3<f32>
{
    return cross(frame_0.lateral_0.xyz, vec3<f32>(0.0f, 1.0f, 0.0f));
}

fn flankUV_0( local_0 : vec3<f32>,  lane_0 : u32) -> vec2<f32>
{
    return vec2<f32>(0.5f, 0.25f + 0.5f * f32(lane_0)) + vec2<f32>(0.20000000298023224f) * vec2<f32>(dot(local_0, longitudinal_0()), - local_0.y);
}

struct vertexInput_1
{
    @location(0) point_4 : vec4<f32>,
    @location(1) normal_4 : vec4<f32>,
    @location(2) paint_3 : vec4<f32>,
    @location(3) translation_2 : vec4<f32>,
    @location(4) right_3 : vec3<f32>,
    @location(5) up_2 : vec3<f32>,
    @location(6) forward_2 : vec3<f32>,
};

@vertex
fn projectFacing( _S49 : vertexInput_1) -> Surface_0
{
    var _S50 : Placement_0;
    _S50.translation_0 = _S49.translation_2;
    _S50.right_0 = _S49.right_3;
    _S50.up_0 = _S49.up_2;
    _S50.forward_0 = _S49.forward_2;
    var _S51 : vec4<f32> = _S49.paint_3;
    var _S52 : vec4<f32> = _S49.normal_4;
    var _S53 : vec4<f32> = _S49.point_4;
    var _S54 : Surface_0 = projectWorld_0(&(_S53), &(_S52), &(_S51), &(_S50));
    var s_3 : Surface_0 = _S54;
    var _S55 : vec3<f32> = s_3.point_1.xyz;
    var _S56 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S56 = water_0(s_3.point_1.w);
    }
    else
    {
        _S56 = false;
    }
    if(_S56)
    {
        s_3.clip_0 = vec4<f32>(_S55.x / 8.0f, - _S55.z / 8.0f, 0.5f - _S55.y * 0.125f, 1.0f);
        return s_3;
    }
    var lane_1 : u32 = laneAt_0(_S55);
    var local_1 : vec3<f32> = _S55 - frame_0.centers_0[lane_1].xyz;
    var _S57 : vec2<f32> = flankUV_0(local_1, lane_1);
    var _S58 : f32 = dot(local_1, frame_0.lateral_0.xyz);
    var _S59 : f32;
    if(lane_1 == u32(0))
    {
        _S59 = 1.0f;
    }
    else
    {
        _S59 = -1.0f;
    }
    s_3.clip_0 = vec4<f32>(2.0f * _S57.x - 1.0f, 1.0f - 2.0f * _S57.y, 0.5f - _S58 * _S59 * 0.25f, 1.0f);
    return s_3;
}

fn roadSky_0( position_0 : vec2<f32>) -> f32
{
    var i_0 : u32 = u32(0);
    var sky_1 : f32 = 1.0f;
    loop
    {
        if((i_0 < (frame_0.lighting_0.vehicles_0)))
        {
        }
        else
        {
            break;
        }
        var _S60 : vec2<f32> = position_0 - vehicles_1[i_0].center_0.xz;
        var _S61 : RoadVehicle_std430_0 = vehicles_1[i_0];
        var _S62 : vec2<f32> = abs(vec2<f32>(dot(_S60, _S61.axle_0.xy), dot(_S60, vec2<f32>(- _S61.axle_0.y, _S61.axle_0.x)))) - _S61.axle_0.zw;
        var _S63 : vec2<f32> = max(_S62 - vec2<f32>(0.0f, 0.31999999284744263f), vec2<f32>(0.0f));
        var _S64 : vec2<f32> = _S62 * vec2<f32>(5.5f, 4.4000000953674316f);
        var sky_2 : f32 = sky_1 * (1.0f - 0.76999998092651367f * exp2(-7.0f * dot(_S63, _S63))) * (1.0f - 0.92000001668930054f * exp2(- dot(_S64, _S64)));
        i_0 = i_0 + u32(1);
        sky_1 = sky_2;
    }
    return sky_1;
}

fn aggregateNoise_0( q_0 : vec2<f32>) -> f32
{
    var _S65 : vec2<i32> = vec2<i32>(floor(q_0));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S65.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S65.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var value_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var _S66 : vec2<f32> = smoothstep(vec2<f32>(0.0f), vec2<f32>(1.0f), fract(q_0));
    var _S67 : f32 = _S66.x;
    return mix(mix(value_0.x, value_0.y, _S67), mix(value_0.z, value_0.w, _S67), _S66.y) - 0.5f;
}

fn grain_0( q_1 : vec2<f32>) -> f32
{
    var u_0 : vec2<f32> = fract(q_1);
    var u_1 : vec2<f32> = u_0 * u_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * u_0);
    var h_2 : vec4<f32> = fract(vec4<f32>(dot(floor(q_1), vec2<f32>(0.067110002040863037f, 0.0058400002308189869f))) + vec4<f32>(0.0f, 0.067110002040863037f, 0.0058400002308189869f, 0.072949998080730438f));
    var h_3 : vec4<f32> = fract(h_2 * (h_2 + vec4<f32>(19.190000534057617f)) * vec4<f32>(52.981998443603516f));
    var _S68 : f32 = u_1.x;
    return mix(mix(h_3.x, h_3.y, _S68), mix(h_3.z, h_3.w, _S68), u_1.y) - 0.5f;
}

fn visibility_0( p_4 : vec3<f32>,  n_1 : vec3<f32>) -> f32
{
    var _S69 : Transform_std140_0 = frame_0.light_0;
    var _S70 : vec4<f32> = Transform_apply_0(&(_S69), vec4<f32>(p_4 + vec3<f32>(0.018999999389052391f) * n_1, 1.0f));
    var _S71 : vec2<f32> = _S70.xy;
    var _S72 : vec2<f32> = _S71 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S73 : bool;
    if((any((((abs(_S71)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S73 = true;
    }
    else
    {
        _S73 = ((_S70.z) <= 0.0f);
    }
    if(_S73)
    {
        _S73 = true;
    }
    else
    {
        _S73 = ((_S70.z) >= 1.0f);
    }
    if(_S73)
    {
        return 1.0f;
    }
    var _S74 : f32 = _S70.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S72), (_S74), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn normalVariance_0( n_2 : vec3<f32>,  scale_1 : f32,  limit_0 : f32) -> f32
{
    var _S75 : vec3<f32> = dpdx(n_2);
    var _S76 : vec3<f32> = dpdy(n_2);
    return min(limit_0, scale_1 * (dot(_S75, _S75) + dot(_S76, _S76)));
}

fn environmentClear_0( ray_0 : vec3<f32>,  roughness_0 : f32) -> vec3<f32>
{
    var _S77 : f32 = - abs(ray_0.y);
    var _S78 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S77 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S77 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S78 * _S78 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S78)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn seaSky_0( ray_1 : vec3<f32>,  rough_0 : f32,  clear_0 : vec3<f32>) -> vec3<f32>
{
    var _S79 : f32 = ray_1.y;
    if((_S79 <= 0.0099999997764825821f))
    {
        return clear_0;
    }
    var _S80 : f32 = _S79 + 0.14000000059604645f;
    var p_5 : vec2<f32> = ray_1.xz * vec2<f32>(2.7000000476837158f, 6.0f) / vec2<f32>(_S80);
    var _S81 : f32 = max(rough_0 * 0.02199999988079071f, frame_0.motion_0.w) / _S80;
    var p_6 : vec2<f32> = p_5 + vec2<f32>(1.2999999523162842f) * vec2<f32>(aggregateNoise_0(p_5 * vec2<f32>(0.36000001430511475f)), aggregateNoise_0(p_5 * vec2<f32>(0.40999999642372131f) + vec2<f32>(39.0f)));
    if((rough_0 >= 0.47999998927116394f))
    {
        return mix(clear_0, vec3<f32>(0.18999999761581421f, 0.10199999809265137f, 0.15399999916553497f) + vec3<f32>(0.75999999046325684f, 0.31000000238418579f, 0.14000000059604645f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)), vec3<f32>((0.46000000834465027f * smoothstep(0.035000000149011612f, 0.31999999284744263f, _S79) * smoothstep(-0.36000001430511475f, 0.4699999988079071f, aggregateNoise_0(p_6)))));
    }
    var _S82 : vec2<f32> = vec2<f32>(2.2300000190734863f);
    var _S83 : vec2<f32> = vec2<f32>(31.0f);
    var density_0 : f32 = aggregateNoise_0(p_6) + 0.56999999284744263f * aggregateNoise_0(p_6 * _S82 + _S83);
    var _S84 : vec2<f32> = p_6 + frame_0.sun_0.xz * vec2<f32>(0.15999999642372131f);
    var edge_0 : f32 = aggregateNoise_0(_S84) + 0.56999999284744263f * aggregateNoise_0(_S84 * _S82 + _S83) - density_0;
    var q_2 : vec2<f32> = p_6 * vec2<f32>(4.4499998092651367f);
    var i_1 : i32 = i32(0);
    var weight_0 : f32 = 0.31000000238418579f;
    var footprint_0 : f32 = _S81;
    var density_1 : f32 = density_0;
    loop
    {
        if((i_1 < i32(3)))
        {
        }
        else
        {
            break;
        }
        var density_2 : f32 = density_1 + weight_0 * aggregateNoise_0(q_2) * (1.0f - smoothstep(0.004999999888241291f, 0.029999999329447746f, footprint_0));
        var _S85 : f32 = q_2.x;
        var _S86 : f32 = q_2.y;
        var _S87 : vec2<f32> = vec2<f32>(_S85 * 0.80000001192092896f - _S86 * 0.60000002384185791f, _S86 * 0.80000001192092896f + _S85 * 0.60000002384185791f) * vec2<f32>(2.119999885559082f);
        var footprint_1 : f32 = footprint_0 * 2.0f;
        var weight_1 : f32 = weight_0 * 0.51999998092651367f;
        var _S88 : i32 = i_1 + i32(1);
        q_2 = _S87;
        i_1 = _S88;
        weight_0 = weight_1;
        footprint_0 = footprint_1;
        density_1 = density_2;
    }
    var _S89 : f32 = rough_0 * 0.40000000596046448f;
    var _S90 : vec3<f32> = vec3<f32>(saturate(0.41999998688697815f - 1.7000000476837158f * edge_0 - 0.51999998092651367f * density_1));
    return mix(clear_0, mix(vec3<f32>(0.064999997615814209f, 0.048999998718500137f, 0.13400000333786011f), vec3<f32>(0.52999997138977051f, 0.2199999988079071f, 0.18000000715255737f), _S90) + vec3<f32>(1.7999999523162842f, 0.68000000715255737f, 0.25999999046325684f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)) * _S90, vec3<f32>((smoothstep(0.004999999888241291f, 0.18999999761581421f, _S79) * smoothstep(0.004999999888241291f - _S89, 0.36000001430511475f + _S89, density_1) * 0.82999998331069946f)));
}

fn environment_0( ray_2 : vec3<f32>,  roughness_1 : f32) -> vec3<f32>
{
    var _S91 : vec3<f32> = environmentClear_0(ray_2, roughness_1);
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        return seaSky_0(ray_2, roughness_1, _S91);
    }
    return _S91;
}

fn matter_0( s_4 : Surface_0,  n_3 : vec3<f32>,  v_0 : vec3<f32>,  l_0 : vec3<f32>,  shadow_0 : f32) -> vec3<f32>
{
    var _S92 : f32 = s_4.point_1.w;
    var _S93 : bool = (_S92 > 7.5f);
    var _S94 : f32;
    if(_S93)
    {
        _S94 = saturate(_S92 - 8.0f);
    }
    else
    {
        _S94 = 0.0f;
    }
    var _S95 : f32;
    if(_S93)
    {
        _S95 = 0.0f;
    }
    else
    {
        _S95 = saturate(_S92 - 6.0f);
    }
    var _S96 : f32 = saturate(s_4.paint_0.w);
    var _S97 : f32 = saturate(1.0f - _S95 - _S96 - _S94);
    var _S98 : f32 = s_4.normal_1.w;
    var _S99 : vec3<f32>;
    if(((abs(n_3.z)) < 0.99900001287460327f))
    {
        _S99 = vec3<f32>(0.0f, 0.0f, 1.0f);
    }
    else
    {
        _S99 = vec3<f32>(0.0f, 1.0f, 0.0f);
    }
    var _S100 : vec3<f32> = normalize(cross(n_3, _S99));
    var _S101 : vec3<f32> = cross(_S100, n_3);
    var _S102 : vec3<f32> = normalize(v_0 + l_0);
    var _S103 : f32 = dot(n_3, l_0);
    var _S104 : f32 = saturate(_S103);
    var _S105 : f32 = max(0.0010000000474974513f, dot(n_3, v_0));
    var _S106 : f32 = saturate(dot(n_3, _S102));
    var _S107 : vec2<f32> = mix(vec2<f32>((_S98 * _S98)) * mix(vec2<f32>(1.0f), vec2<f32>(0.51999998092651367f, 1.8500000238418579f), vec2<f32>(_S95)), vec2<f32>(0.054999999701976776f, 0.23000000417232513f) + vec2<f32>(_S98) * vec2<f32>(0.10000000149011612f, 0.31000000238418579f), vec2<f32>(_S94));
    var _S108 : vec2<f32> = sqrt(_S107 * _S107 + vec2<f32>(normalVariance_0(n_3, 0.079999998211860657f, 0.02500000037252903f)));
    var _S109 : f32 = dot(_S102, _S101);
    var _S110 : vec2<f32> = vec2<f32>(_S109, dot(_S102, _S100)) / _S108;
    var _S111 : f32 = max(0.0010000000474974513f, dot(_S110, _S110) + _S106 * _S106);
    var _S112 : f32 = 0.045000001788139343f + 0.95499998331069946f * pow(1.0f - saturate(dot(_S102, v_0)), 5.0f);
    var _S113 : vec3<f32> = s_4.paint_0.xyz;
    var _S114 : f32 = 1.0f - _S105;
    return vec3<f32>(shadow_0) * vec3<f32>(1.6499999761581421f, 1.3200000524520874f, 1.1499999761581421f) * (vec3<f32>((1.0f - _S112)) * _S113 * vec3<f32>(mix(_S104, max(0.0f, _S103 + 0.55000001192092896f) / 2.4024999141693115f, 0.74000000953674316f * _S97)) + vec3<f32>((_S104 * min(5.0f, 3.1400001049041748f * (1.0f / (3.1415929794311523f * _S108.x * _S108.y * _S111 * _S111) * _S112 * 0.5f / max(9.9999997473787516e-05f, _S105 * length(vec3<f32>(_S108 * vec2<f32>(dot(l_0, _S101), dot(l_0, _S100)), _S104)) + _S104 * length(vec3<f32>(_S108 * vec2<f32>(dot(v_0, _S101), dot(v_0, _S100)), _S105)))))))) + environment_0(reflect(- v_0, n_3), _S98) * vec3<f32>((0.039999999105930328f + 0.95999997854232788f * pow(_S114, 5.0f))) * vec3<f32>((0.2199999988079071f + 0.77999997138977051f * _S96)) + sqrt(_S113) * vec3<f32>((0.059999998658895493f + 0.34000000357627869f * _S94 + 0.47999998927116394f * (max(_S94, _S95) * _S114 * _S114 * (1.0f - abs(_S109))) + 0.15999999642372131f * _S97 * (1.0f - _S104))) * vec3<f32>((0.44999998807907104f + 0.55000001192092896f * shadow_0)) + _S113 * vec3<f32>((0.15999999642372131f + 0.23999999463558197f * saturate(n_3.y)));
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S115 : Reflectance_0;
    _S115.f0_0 = f0_1;
    _S115.diffuse_0 = diffuse_1;
    return _S115;
}

fn metallicWorkflow_0( base_0 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_0, vec3<f32>(metal_0)), base_0 * vec3<f32>((1.0f - metal_0)));
}

fn fresnelResponse_0( material_0 : Reflectance_0,  weights_0 : vec2<f32>) -> vec3<f32>
{
    return material_0.f0_0 * vec3<f32>(weights_0.x) + (vec3<f32>(1.0f) - material_0.f0_0) * vec3<f32>(weights_0.y);
}

fn reflectedRay_0( material_1 : Reflectance_0,  cosine_0 : f32) -> vec3<f32>
{
    return fresnelResponse_0(material_1, vec2<f32>(1.0f, pow(1.0f - cosine_0, 5.0f)));
}

fn skyline_0( ray_3 : vec3<f32>,  blur_0 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_3, blur_0);
    var _S116 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S116 = true;
    }
    else
    {
        _S116 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S116)
    {
        _S116 = true;
    }
    else
    {
        _S116 = ((ray_3.y) > 0.31999999284744263f);
    }
    if(_S116)
    {
        _S116 = true;
    }
    else
    {
        _S116 = ((ray_3.y) < -0.090000003576278687f);
    }
    if(_S116)
    {
        return color_0;
    }
    var _S117 : f32 = atan2(ray_3.x, ray_3.z);
    var _S118 : f32 = exp(-4.0f * length(ray_3 - frame_0.sun_0.xyz));
    var _S119 : f32 = frame_0.motion_0.w + 0.18000000715255737f * blur_0;
    var _S120 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S117 + 0.64999997615814209f * sin(8.0f * _S117))) + 0.028000000864267349f * abs(sin(17.0f * _S117))) - 0.017999999225139618f * abs(sin(69.0f * _S117 + 0.89999997615814209f * sin(31.0f * _S117))) - 0.008999999612569809f * abs(sin(180.0f * _S117 + 1.3999999761581421f * sin(113.0f * _S117)));
    var _S121 : f32 = ray_3.y;
    var _S122 : f32 = max(0.0f, _S120 - _S121);
    var _S123 : f32 = 31.0f * _S121;
    var _S124 : f32 = _S117 + _S122 * (0.37999999523162842f * sin(9.0f * _S117) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S117 + _S123);
    const _S125 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S126 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S127 : f32 = 0.31999999284744263f * _S118;
    var _S128 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S121);
    var _S129 : f32 = _S117 + 1.7359999418258667f;
    var _S130 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S129 + 0.64999997615814209f * sin(8.0f * _S129))) + 0.028000000864267349f * abs(sin(17.0f * _S129))) - 0.017999999225139618f * abs(sin(69.0f * _S129 + 0.89999997615814209f * sin(31.0f * _S129))) - 0.008999999612569809f * abs(sin(180.0f * _S129 + 1.3999999761581421f * sin(113.0f * _S129)));
    var _S131 : f32 = max(0.0f, _S130 - _S121);
    var _S132 : f32 = _S129 + _S131 * (0.37999999523162842f * sin(9.0f * _S129) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S129 + _S123);
    return mix(mix(color_0, mix(_S125, _S126, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S124 + 0.64999997615814209f * sin(83.0f * _S124)) + 0.49000000953674316f * sin(138.0f * _S124 - 62.0f * _S122) + 0.20999999344348907f * sin(351.0f * _S124 + 93.0f * _S122)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S127 + 1.9500000476837158f * _S122)) * (1.0f - smoothstep(_S120 - _S119, _S120 + _S119, _S121)) * _S128))), mix(_S125, _S126, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S132 + 0.64999997615814209f * sin(83.0f * _S132)) + 0.49000000953674316f * sin(138.0f * _S132 - 62.0f * _S131) + 0.20999999344348907f * sin(351.0f * _S132 + 93.0f * _S131)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S127 + 1.9500000476837158f * _S131)) * (1.0f - smoothstep(_S130 - _S119, _S130 + _S119, _S121)) * _S128)));
}

fn lightStrips_0( p_7 : vec3<f32>,  n_4 : vec3<f32>,  r_0 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_1 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S133 : vec3<f32> = vec3<f32>(0.0f);
    var i_2 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S133;
    loop
    {
        if((i_2 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S134 : StripLight_std430_0 = strips_1[i_2];
        var _S135 : bool;
        if(generalOnly_0)
        {
            _S135 = (_S134.radiance_0.w) == 0.0f;
        }
        else
        {
            _S135 = false;
        }
        if(_S135)
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S136 : vec3<f32> = _S134.center_1.xyz - p_7;
        var _S137 : f32 = max(dot(_S136, _S136), 0.0099999997764825821f);
        var _S138 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S137);
        var _S139 : bool;
        if((_S138 <= 0.0f))
        {
            _S139 = true;
        }
        else
        {
            _S139 = ((_S136.y) <= 0.0f);
        }
        if(_S139)
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S140 : f32 = _S134.center_1.w;
        var _S141 : f32 = _S134.across_0.w;
        var _S142 : vec2<f32> = vec2<f32>(_S140, _S141);
        var _S143 : f32 = _S136.y;
        var light_3 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_4, _S136) * _S143 / _S137) * (4.0f * _S140 * _S141 / _S137) * 0.31830999255180359f));
        var _S144 : f32 = r_0.y;
        var light_4 : vec3<f32>;
        if((_S144 > 0.10000000149011612f))
        {
            var _S145 : f32 = _S143 / _S144;
            var _S146 : vec3<f32> = r_0 * vec3<f32>(_S145) - _S136;
            var _S147 : vec3<f32> = _S134.across_0.xyz;
            var _S148 : vec2<f32> = vec2<f32>(dot(_S146, _S147), dot(_S146, cross(_S147, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S149 : f32 = max(0.035000000149011612f, _S145 * blur_1);
            var _S150 : vec2<f32> = vec2<f32>(- _S149);
            var _S151 : vec2<f32> = vec2<f32>(_S149);
            var _S152 : vec2<f32> = smoothstep(_S150, _S151, _S148 + _S142) - smoothstep(_S150, _S151, _S148 - _S142);
            light_4 = light_3 + vec3<f32>((fresnel_0 * _S152.x * _S152.y));
        }
        else
        {
            light_4 = light_3;
        }
        sum_0 = sum_0 + light_4 * _S134.radiance_0.xyz * vec3<f32>(_S138);
        i_2 = i_2 + u32(1);
    }
    return sum_0;
}

fn shadeMaterial_0( s_5 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>) -> vec3<f32>
{
    var _S153 : vec3<f32> = s_5.point_1.xyz;
    var _S154 : vec3<f32> = eye_1 - _S153;
    var _S155 : vec3<f32> = normalize(_S154);
    var _S156 : vec3<f32> = frame_0.sun_0.xyz;
    var n_5 : vec3<f32> = normalize(s_5.normal_1.xyz);
    var n_6 : vec3<f32>;
    if(((dot(n_5, _S155)) < 0.0f))
    {
        n_6 = - n_5;
    }
    else
    {
        n_6 = n_5;
    }
    var _S157 : f32 = s_5.point_1.w;
    var _S158 : f32 = s_5.normal_1.w;
    var rough_1 : f32 = clamp(_S158, 0.11999999731779099f, 1.0f);
    var paint_4 : vec3<f32> = s_5.paint_0.xyz;
    var _S159 : f32 = 1.0f - s_5.transfer_0.w;
    var _S160 : bool;
    if(((abs(_S157 + 4.5f)) < 0.75f))
    {
        _S160 = ((abs(s_5.station_1.x)) < 4.5f);
    }
    else
    {
        _S160 = false;
    }
    var paint_5 : vec3<f32>;
    var _S161 : vec2<f32>;
    var rough_2 : f32;
    var access_0 : f32;
    if(_S160)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S161 = _S153.xz;
            }
            else
            {
                _S161 = s_5.station_1;
            }
            rough_2 = roadSky_0(_S161);
        }
        else
        {
            rough_2 = _S159;
        }
        var _S162 : f32 = s_5.station_1.x;
        var _S163 : vec2<f32> = vec2<f32>(_S162, s_5.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S164 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S164 < 0.02199999988079071f))
        {
            access_0 = aggregateNoise_0(_S163 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S164));
        }
        else
        {
            access_0 = 0.0f;
        }
        var _S165 : f32 = abs(_S162);
        var _S166 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S165 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S167 : f32 = access_0 + 0.62000000476837158f * aggregateNoise_0(_S163 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S163 * vec2<f32>(5.0f, 2.0f));
        var _S168 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_1) * (1.0f - smoothstep(4.0f, 4.5f, _S165));
        var paint_6 : vec3<f32> = paint_4 * vec3<f32>((1.0f + _S168 * (0.47999998927116394f * _S167 - 0.14000000059604645f * _S166)));
        var _S169 : f32 = rough_2;
        rough_2 = clamp(rough_1 + _S168 * (0.25f * _S167 - 0.20999999344348907f * _S166), 0.11999999731779099f, 1.0f);
        access_0 = _S169;
        paint_5 = paint_6;
    }
    else
    {
        rough_2 = rough_1;
        access_0 = _S159;
        paint_5 = paint_4;
    }
    if(((abs(_S157 + 4.0f)) < 0.5f))
    {
        _S160 = ((abs(s_5.station_1.x)) > 5.625f);
    }
    else
    {
        _S160 = false;
    }
    if(_S160)
    {
        var z_1 : f32 = s_5.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_5.station_1.x);
        var _S170 : f32 = _S153.y;
        var layer_0 : f32 = _S170 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_1 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_1 - 2.0f * across_1);
        var uv_0 : vec2<f32> = vec2<f32>(z_1 + 0.40000000596046448f * across_1, _S170 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_0 * vec2<f32>(4.3000001907348633f));
        var phase_0 : f32 = layer_0 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S154));
        var shelf_0 : f32 = sin(phase_0 + 0.34000000357627869f * sin(phase_0 * 2.0f));
        var seam_0 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_0 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_0 * 3.7000000476837158f + sin(5.0f * z_1)) * detail_1;
        var exposed_0 : f32 = smoothstep(5.625f, 6.375f, across_1) * (1.0f - saturate(s_5.paint_0.w * 2.0f));
        var _S171 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S172 : f32 = _S171 * _S158;
        var _S173 : f32 = 1.0f - 0.88999998569488525f * _S172;
        var _S174 : f32 = aggregateNoise_0(uv_0 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S175 : f32 = n_6.y;
        var _S176 : f32 = 0.37999999523162842f * _S174;
        var _S177 : vec3<f32> = vec3<f32>(exposed_0);
        var _S178 : vec3<f32> = mix(paint_5, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_0 * 5.0f + _S174 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * _S175 + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S176))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, _S175 + _S176 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S172) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S170 + 1.6000000238418579f * _S174)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_0)), _S177);
        var _S179 : f32 = mix(mix(rough_2, 0.72000002861022949f, _S171), 0.62000000476837158f + 0.20000000298023224f * seam_0 + 0.2800000011920929f * chip_0, exposed_0);
        n_6 = normalize(n_6 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_6 * vec3<f32>(_S175)) * _S177 * vec3<f32>((0.12999999523162842f * cos(phase_0) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        rough_2 = _S179;
        access_0 = _S173;
        paint_5 = _S178;
    }
    var _S180 : f32 = visibility_0(_S153, n_6);
    if((_S157 > 5.5f))
    {
        _S160 = (_S157 < 9.5f);
    }
    else
    {
        _S160 = false;
    }
    if(_S160)
    {
        return matter_0(s_5, n_6, _S155, _S156, _S180);
    }
    if(((abs(_S157 - 23.0f)) < 0.5f))
    {
        return paint_5 * (vec3<f32>(s_5.paint_0.w) * vec3<f32>(0.5f, 0.62000000476837158f, 0.89999997615814209f) + vec3<f32>((_S180 * saturate(dot(n_6, _S156)))) * vec3<f32>(2.2999999523162842f, 1.3200000524520874f, 0.75f));
    }
    var _S181 : bool = ((abs(_S157 - 20.0f)) < 0.5f);
    var _S182 : bool = ((abs(_S157 - 21.0f)) < 0.5f);
    if(_S181)
    {
        _S160 = ((s_5.paint_0.w) < -0.5f);
    }
    else
    {
        _S160 = false;
    }
    var _S183 : f32 = s_5.paint_0.w;
    var _S184 : i32;
    if((_S183 < -1.5f))
    {
        _S184 = i32(1);
    }
    else
    {
        _S184 = i32(0);
    }
    var _S185 : vec4<f32>;
    if(_S160)
    {
        _S185 = frame_0.surface_0[_S184];
    }
    else
    {
        _S185 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S160)
    {
        _S161 = frame_0.detail_0[_S184].xy;
    }
    else
    {
        _S161 = vec2<f32>(0.0f, 1.0f);
    }
    var _S186 : f32;
    if(((abs(_S157 - 3.0f)) < 0.5f))
    {
        _S186 = 0.81999999284744263f;
    }
    else
    {
        if(_S181)
        {
            _S186 = _S185.y;
        }
        else
        {
            _S186 = 0.0f;
        }
    }
    var _S187 : bool = ((abs(_S157 - 2.0f)) < 0.5f);
    var _S188 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S180)) * mix(vec3<f32>(0.10499999672174454f, 0.064999997615814209f, 0.14000000059604645f), vec3<f32>(0.5f, 0.62000000476837158f, 0.89999997615814209f), vec3<f32>(saturate(n_6.y * 0.68999999761581421f + 0.31000000238418579f)));
    var _S189 : f32 = saturate(dot(n_6, _S156));
    var _S190 : f32 = saturate(dot(n_6, _S155));
    var _S191 : vec3<f32> = normalize(_S155 + _S156);
    if(_S181)
    {
        var _S192 : f32 = _S190 * _S190;
        var paint_7 : vec3<f32> = paint_5 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S192)) + vec3<f32>((0.041999999433755875f * (1.0f - _S192))) * sqrt(paint_5);
        var _S193 : f32 = max(rough_2, 0.31999999284744263f);
        var _S194 : f32 = smoothstep(470.0f, 1800.0f, _S190 * s_5.clip_0.w / max(frame_0.motion_0.w, 9.9999997473787516e-06f));
        if(_S160)
        {
            rough_2 = _S185.x;
        }
        else
        {
            rough_2 = _S193;
        }
        var _S195 : f32 = _S185.w;
        if((_S195 > 0.0f))
        {
            var _S196 : f32 = s_5.station_1.x;
            var _S197 : f32 = _S196 + 0.023000000044703484f * sin(s_5.station_1.y * 5.0f + _S196 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_5.station_1 * vec2<f32>(6.0f));
            paint_5 = paint_7 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S197 + 2.0f * sin(37.0f * _S197))) + _S194 * 0.47999998927116394f * aggregateNoise_0(s_5.station_1 * vec2<f32>(390.0f, 14.0f)), _S195));
        }
        else
        {
            paint_5 = paint_7;
        }
        var _S198 : f32 = _S161.x;
        if((_S198 > 0.0f))
        {
            paint_5 = mix(paint_5, paint_5.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S190) * 0.86000001430511475f * _S198)));
        }
        var _S199 : bool;
        if((_S194 > 0.0f))
        {
            _S199 = ((_S161.y) > 0.0f);
        }
        else
        {
            _S199 = false;
        }
        if(_S199)
        {
            var _S200 : f32 = aggregateNoise_0(s_5.station_1 * vec2<f32>(485.0f));
            var _S201 : f32 = aggregateNoise_0(s_5.station_1 * vec2<f32>(-297.0f, 321.0f));
            var _S202 : f32 = _S194 * _S161.y;
            var paint_8 : vec3<f32> = paint_5 * vec3<f32>((1.0f + _S202 * (0.41999998688697815f * _S200 + 0.18999999761581421f * _S201)));
            rough_2 = clamp(rough_2 + _S202 * (0.11999999731779099f * _S201 - 0.079999998211860657f * _S200), 0.11999999731779099f, 1.0f);
            paint_5 = paint_8;
        }
    }
    var _S203 : f32 = saturate(dot(n_6, _S191));
    var _S204 : f32 = rough_2 * rough_2;
    var _S205 : f32 = _S204 * _S204;
    var _S206 : f32 = _S203 * _S203;
    var _S207 : f32 = 1.0f - _S206 * (1.0f - _S205);
    var _S208 : f32 = rough_2 + 1.0f;
    var _S209 : f32 = _S208 * _S208 * 0.125f;
    var _S210 : f32 = _S205 / (_S207 * _S207 * 4.0f * mix(_S189, 1.0f, _S209) * mix(_S190, 1.0f, _S209));
    var _S211 : Reflectance_0 = metallicWorkflow_0(paint_5, _S186);
    var _S212 : vec3<f32> = reflectedRay_0(_S211, saturate(dot(_S191, _S155)));
    var _S213 : vec3<f32> = _S211.diffuse_0 * _S188 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_5.transfer_0.xyz);
    if(_S160)
    {
        _S186 = 0.0f;
    }
    else
    {
        _S186 = _S183;
    }
    var _S214 : vec3<f32> = reflect(- _S155, n_6);
    var _S215 : vec3<f32> = bounce_0.xyz;
    var _S216 : vec3<f32> = vec3<f32>(bounce_0.w);
    var color_1 : vec3<f32> = _S213 + paint_5 * vec3<f32>(_S186) + vec3<f32>(2.2999999523162842f, 1.3200000524520874f, 0.75f) * vec3<f32>(_S180) * vec3<f32>(_S189) * ((vec3<f32>(1.0f) - _S212) * _S211.diffuse_0 + _S212 * vec3<f32>(min(_S210, 80.0f))) + vec3<f32>(access_0) * mix(environment_0(_S214, rough_2) + vec3<f32>(0.15999999642372131f, 0.75f, 1.2999999523162842f) * vec3<f32>(pow(saturate(dot(_S214, normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f)))), 10.0f)), _S215, _S216) * reflectedRay_0(_S211, _S190) * vec3<f32>((1.0f - 0.87999999523162842f * rough_2));
    if(_S181)
    {
        _S160 = ((_S185.z) > 0.0f);
    }
    else
    {
        _S160 = false;
    }
    if(_S160)
    {
        _S160 = true;
    }
    else
    {
        _S160 = _S182;
    }
    var color_2 : vec3<f32>;
    if(_S160)
    {
        var _S217 : f32 = pow(1.0f - _S190, 5.0f);
        var _S218 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S217;
        var _S219 : vec3<f32> = mix(skyline_0(_S214, 0.11999999731779099f), _S215, _S216);
        if(_S182)
        {
            rough_2 = 0.18999999761581421f + 0.81000000238418579f * _S217;
        }
        else
        {
            rough_2 = _S218;
        }
        if(_S182)
        {
            color_2 = vec3<f32>(0.0f);
        }
        else
        {
            color_2 = _S211.diffuse_0;
        }
        if(_S182)
        {
            _S186 = 0.023000000044703484f;
        }
        else
        {
            _S186 = 0.046999998390674591f;
        }
        var _S220 : vec3<f32> = lightStrips_0(_S153, n_6, _S214, color_2, rough_2, _S186, false);
        var _S221 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S206 * 0.99984002113342285f, 2.0f));
        if(_S182)
        {
            color_2 = paint_5 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            color_2 = color_1;
        }
        var _S222 : vec3<f32> = color_2 * vec3<f32>((1.0f - _S218)) + _S219 * vec3<f32>(rough_2) * vec3<f32>(access_0) + _S220 + vec3<f32>((_S180 * _S189 * min(_S221, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S223 : f32 = _S185.z;
        if(_S223 == 1.0f)
        {
            n_6 = _S222;
        }
        else
        {
            n_6 = mix(color_2, _S222, vec3<f32>(_S223));
        }
        color_2 = n_6;
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            color_2 = color_1 + lightStrips_0(_S153, n_6, _S214, _S211.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_2 * 0.23000000417232513f), true);
        }
        else
        {
            color_2 = color_1;
        }
    }
    if(_S187)
    {
        color_2 = vec3<f32>(0.37999999523162842f) * color_2 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S190, 3.0f)));
    }
    return color_2;
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) point_5 : vec4<f32>,
    @location(1) normal_5 : vec4<f32>,
    @location(2) paint_9 : vec4<f32>,
    @location(3) station_2 : vec2<f32>,
    @location(4) transfer_1 : vec4<f32>,
};

@fragment
fn captureFacing( _S224 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S225 : Surface_0 = Surface_0( clip_1, _S224.point_5, _S224.normal_5, _S224.paint_9, _S224.station_2, _S224.transfer_1 );
    var _S226 : vec3<f32> = _S224.point_5.xyz;
    var lane_2 : u32 = laneAt_0(_S226);
    var _S227 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S227 = water_0(_S224.point_5.w);
    }
    else
    {
        _S227 = false;
    }
    if(_S227)
    {
        var _S228 : pixelOutput_0 = pixelOutput_0( vec4<f32>(normalize(_S224.normal_5.xyz).xz, _S226.y, _S224.paint_9.w) );
        return _S228;
    }
    var _S229 : vec3<f32> = frame_0.lateral_0.xyz;
    var _S230 : f32;
    if(lane_2 == u32(0))
    {
        _S230 = 1.0f;
    }
    else
    {
        _S230 = -1.0f;
    }
    var toward_0 : vec3<f32> = _S229 * vec3<f32>(_S230);
    var _S231 : pixelOutput_0 = pixelOutput_0( vec4<f32>(shadeMaterial_0(_S225, _S226 + toward_0 * vec3<f32>(4.0f), vec4<f32>(0.0f)), 2.0f + dot(toward_0, _S226 - frame_0.centers_0[lane_2].xyz)) );
    return _S231;
}

struct vertexInput_2
{
    @location(0) point_6 : vec4<f32>,
    @location(1) normal_6 : vec4<f32>,
    @location(2) paint_10 : vec4<f32>,
    @location(3) translation_3 : vec4<f32>,
    @location(4) right_4 : vec3<f32>,
    @location(5) up_3 : vec3<f32>,
    @location(6) forward_3 : vec3<f32>,
};

@vertex
fn projectMirror( _S232 : vertexInput_2) -> Surface_0
{
    var _S233 : Placement_0;
    _S233.translation_0 = _S232.translation_3;
    _S233.right_0 = _S232.right_4;
    _S233.up_0 = _S232.up_3;
    _S233.forward_0 = _S232.forward_3;
    var _S234 : vec4<f32> = _S232.paint_10;
    var _S235 : vec4<f32> = _S232.normal_6;
    var _S236 : vec4<f32> = _S232.point_6;
    var _S237 : Surface_0 = projectWorld_0(&(_S236), &(_S235), &(_S234), &(_S233));
    var s_6 : Surface_0 = _S237;
    var _S238 : Transform_std140_0 = frame_0.camera_0;
    var _S239 : vec4<f32> = Transform_apply_0(&(_S238), vec4<f32>(s_6.point_1.x, - s_6.point_1.y, s_6.point_1.z, 1.0f));
    s_6.clip_0 = _S239;
    if(water_0(s_6.point_1.w))
    {
        s_6.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_6;
}

fn captured_0( uv_1 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S240 : vec2<f32> = uv_1;
    _S240[i32(1)] = clamp(uv_1.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S240), (0.0f)));
}

fn wakeBounce_0( p_8 : vec3<f32>,  ray_4 : vec3<f32>,  rough_3 : f32) -> vec4<f32>
{
    var _S241 : f32 = ray_4.y;
    if((_S241 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S242 : f32 = - _S241;
    var _S243 : f32 = max(0.035000000149011612f, _S242);
    var _S244 : f32 = p_8.y;
    var t_1 : f32 = max(0.0f, _S244) / _S243;
    var i_3 : i32 = i32(0);
    loop
    {
        if((i_3 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S245 : f32 = mix(t_1, max(0.0f, _S244 - captured_0(vec2<f32>(0.5f) + (p_8.xz + ray_4.xz * vec2<f32>(t_1)) / vec2<f32>(16.0f), 0.5f).z) / _S243, 0.67000001668930054f);
        var _S246 : i32 = i_3 + i32(1);
        t_1 = _S245;
        i_3 = _S246;
    }
    var q_3 : vec2<f32> = p_8.xz + ray_4.xz * vec2<f32>(t_1);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S242) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_3.x), abs(q_3.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_2 : vec2<f32> = vec2<f32>(0.5f) + q_3 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_1 * rough_3 * rough_3 * 0.017999999225139618f), 0.0f);
    var _S247 : vec2<f32> = w_1.yx;
    var water_1 : vec4<f32> = (captured_0(uv_2, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_2 + w_1, 0.5f) + captured_0(uv_2 - w_1, 0.5f)) + (captured_0(uv_2 + _S247, 0.5f) + captured_0(uv_2 - _S247, 0.5f))) * vec4<f32>(0.125f);
    var _S248 : vec2<f32> = water_1.xy;
    var n_7 : vec3<f32> = vec3<f32>(water_1.x, sqrt(saturate(1.0f - dot(_S248, _S248))), water_1.y);
    var r_1 : vec3<f32> = reflect(ray_4, n_7);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_1, rough_3), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_7, ray_4)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_1, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_1.w * 1.4199999570846558f))), mask_0);
}

fn otherVehicle_0( p_9 : vec3<f32>,  ray_5 : vec3<f32>,  rough_4 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_9);
    var _S249 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S249 * vec3<f32>(farDepth_0);
    var cosine_1 : f32 = - dot(inward_0, ray_5);
    if((cosine_1 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_9 - frame_0.centers_0[target_0].xyz;
    var distance_0 : f32 = dot(offset_1, inward_0);
    var step_0 : vec3<f32> = ray_5 / vec3<f32>(cosine_1);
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
    var i_4 : i32 = i32(0);
    farDepth_0 = 1.6499999761581421f;
    loop
    {
        if((i_4 < i32(12)))
        {
        }
        else
        {
            crossed_0 = false;
            break;
        }
        var farDepth_1 : f32 = farDepth_0 - 0.15000000596046448f;
        var local_2 : vec3<f32> = offset_1 + step_0 * vec3<f32>((distance_0 - farDepth_1));
        if(((abs(local_2.y)) > 1.2400000095367432f))
        {
            crossed_0 = true;
        }
        else
        {
            crossed_0 = ((abs(dot(local_2, longitudinal_0()))) > 2.4900000095367432f);
        }
        if(crossed_0)
        {
            i_4 = i_4 + i32(1);
            farDepth_0 = farDepth_1;
            continue;
        }
        if(((captured_0(flankUV_0(local_2, target_0), 0.0f).w - 2.0f) >= farDepth_1))
        {
            crossed_0 = true;
            farDepth_0 = farDepth_1;
            break;
        }
        i_4 = i_4 + i32(1);
        farDepth_0 = farDepth_1;
    }
    if(!crossed_0)
    {
        return vec4<f32>(0.0f);
    }
    var nearDepth_0 : f32 = farDepth_0 + 0.15000000596046448f;
    i_4 = i32(0);
    loop
    {
        if((i_4 < i32(4)))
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
        i_4 = i_4 + i32(1);
    }
    var _S250 : f32 = distance_0 - farDepth_0;
    var _S251 : vec3<f32> = step_0 * vec3<f32>(_S250);
    var _S252 : vec2<f32> = flankUV_0(offset_1 + _S251, target_0);
    var transmission_0 : f32;
    var j_0 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S253 : vec3<f32> = p_9 + _S251;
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
            var point_7 : vec3<f32> = mix(p_9, _S253, vec3<f32>((f32(j_0) * 0.25f)));
            var _S254 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_7.y - captured_0(vec2<f32>(0.5f) + point_7.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S255 : i32 = j_0 + i32(1);
            transmission_0 = _S254;
            j_0 = _S255;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S256 : f32 = clamp(0.026000000536441803f * rough_4 * rough_4 * _S250 / cosine_1, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S257 : vec4<f32> = vec4<f32>(0.0f);
    j_0 = i32(-1);
    var sum_1 : vec4<f32> = _S257;
    loop
    {
        if((j_0 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var k_1 : i32 = i32(-1);
        loop
        {
            if((k_1 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var tap_0 : vec4<f32> = captured_0(_S252 + vec2<f32>(f32(j_0), f32(k_1)) * vec2<f32>(_S256), 0.0f);
            if(j_0 == i32(0))
            {
                farDepth_0 = 2.0f;
            }
            else
            {
                farDepth_0 = 1.0f;
            }
            if(k_1 == i32(0))
            {
                nearDepth_0 = 2.0f;
            }
            else
            {
                nearDepth_0 = 1.0f;
            }
            var sum_2 : vec4<f32> = sum_1 + vec4<f32>((farDepth_0 * nearDepth_0)) * vec4<f32>(tap_0.xyz, saturate(tap_0.w));
            k_1 = k_1 + i32(1);
            sum_1 = sum_2;
        }
        j_0 = j_0 + i32(1);
    }
    var _S258 : f32 = sum_1.w;
    return vec4<f32>(sum_1.xyz / vec3<f32>(max(1.0f, _S258)), transmission_0 * _S258 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_1));
}

fn solid_0( s_7 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S259 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S260 : f32 = s_7.point_1.w;
        if(((abs(_S260 - 3.0f)) < 0.5f))
        {
            _S259 = true;
        }
        else
        {
            if((_S260 > 19.5f))
            {
                _S259 = (_S260 < 21.5f);
            }
            else
            {
                _S259 = false;
            }
        }
    }
    else
    {
        _S259 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S259)
    {
        var _S261 : vec3<f32> = s_7.point_1.xyz;
        var _S262 : vec3<f32> = reflect(normalize(_S261 - eye_2), normalize(s_7.normal_1.xyz));
        var _S263 : f32 = s_7.normal_1.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S261, _S262, _S263);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S261, _S262, _S263);
            var coverage_0 : f32 = hull_0.w * frame_0.centers_0[i32(0)].w;
            var remaining_0 : f32 = bounce_2.w * (1.0f - coverage_0);
            var opacity_0 : f32 = coverage_0 + remaining_0;
            bounce_1 = vec4<f32>((hull_0.xyz * vec3<f32>(coverage_0) + bounce_2.xyz * vec3<f32>(remaining_0)) / vec3<f32>(max(opacity_0, 9.9999997473787516e-06f)), opacity_0);
        }
        else
        {
            bounce_1 = bounce_2;
        }
        return shadeMaterial_0(s_7, eye_2, bounce_1);
    }
    var _S264 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S259 = ((s_7.point_1.w) > 19.5f);
    }
    else
    {
        _S259 = false;
    }
    if(_S259)
    {
        _S259 = ((s_7.point_1.w) < 21.5f);
    }
    else
    {
        _S259 = false;
    }
    if(_S259)
    {
        var _S265 : vec3<f32> = s_7.point_1.xyz;
        bounce_1 = otherVehicle_0(_S265, reflect(normalize(_S265 - eye_2), normalize(s_7.normal_1.xyz)), s_7.normal_1.w);
    }
    else
    {
        bounce_1 = _S264;
    }
    return shadeMaterial_0(s_7, eye_2, bounce_1);
}

fn atmosphere_0( ray_6 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_6, 0.0f);
}

fn mist_0( color_3 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    return mix(atmosphere_0(- normalize(delta_0)), color_3, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) point_8 : vec4<f32>,
    @location(1) normal_7 : vec4<f32>,
    @location(2) paint_11 : vec4<f32>,
    @location(3) station_3 : vec2<f32>,
    @location(4) transfer_2 : vec4<f32>,
};

@fragment
fn mirrored( _S266 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S267 : Surface_0 = Surface_0( clip_2, _S266.point_8, _S266.normal_7, _S266.paint_11, _S266.station_3, _S266.transfer_2 );
    if(((_S266.point_8.y) < 0.0f))
    {
        discard;
    }
    var _S268 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f);
    var _S269 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mist_0(solid_0(_S267, _S268), _S268 - _S266.point_8.xyz), 1.0f) );
    return _S269;
}

fn beam_0( ray_7 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S270 : vec3<f32> = frame_0.sun_0.xyz;
    var _S271 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S272 : vec3<f32> = _S271 - _S270 * vec3<f32>(dot(_S271, _S270));
    var _S273 : vec3<f32> = ray_7 - _S270 * vec3<f32>(dot(ray_7, _S270));
    var _S274 : f32 = max(dot(_S273, _S273), 9.9999997473787516e-06f);
    var _S275 : f32 = - dot(_S272, _S273) / _S274;
    var _S276 : vec3<f32> = _S272 + vec3<f32>(_S275) * _S273;
    var _S277 : f32 = frame_0.shaft_0.w;
    var _S278 : f32 = _S277 * _S277;
    var _S279 : f32 = sqrt(max(0.0f, _S278 - dot(_S276, _S276)) / _S274);
    var _S280 : f32 = max(0.0f, _S275 - _S279);
    var _S281 : f32 = (min(end_0, _S275 + _S279) - _S280) / 12.0f;
    if((_S281 <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var j_1 : i32 = i32(0);
    var sum_3 : f32 = 0.0f;
    loop
    {
        if((j_1 < i32(12)))
        {
        }
        else
        {
            break;
        }
        var _S282 : vec3<f32> = _S271 + vec3<f32>((_S280 + (f32(j_1) + 0.5f) * _S281)) * ray_7;
        var _S283 : f32 = dot(_S282, _S270);
        var _S284 : vec3<f32> = _S282 - _S270 * vec3<f32>(_S283);
        var _S285 : Transform_std140_0 = frame_0.light_0;
        var _S286 : vec4<f32> = Transform_apply_0(&(_S285), vec4<f32>(_S282 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S286.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S286.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S284, _S284) / _S278) * smoothstep(-1.0f, 1.0f, _S283) * (1.0f - smoothstep(7.0f, 10.0f, _S283));
        j_1 = j_1 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S281) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_1 : vec3<f32>,  p_10 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_1;
    }
    var _S287 : vec3<f32> = p_10 - frame_0.eye_0.xyz;
    return c_1 + beam_0(normalize(_S287), length(_S287));
}

fn transmit_0( s_8 : Surface_0,  inside_0 : bool,  mirror_0 : bool) -> vec4<f32>
{
    var _S288 : bool;
    if(mirror_0)
    {
        _S288 = ((s_8.point_1.y) < 0.0f);
    }
    else
    {
        _S288 = false;
    }
    if(_S288)
    {
        discard;
    }
    var eye_3 : vec3<f32>;
    if(mirror_0)
    {
        eye_3 = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f);
    }
    else
    {
        eye_3 = frame_0.eye_0.xyz;
    }
    var _S289 : vec3<f32> = s_8.point_1.xyz;
    var delta_1 : vec3<f32> = eye_3 - _S289;
    var cosine_2 : f32 = dot(normalize(delta_1), normalize(s_8.normal_1.xyz));
    if((cosine_2 < 0.0f) != inside_0)
    {
        discard;
    }
    var edge_1 : f32 = pow(1.0f - saturate(abs(cosine_2)), 5.0f);
    var _S290 : f32;
    if(inside_0)
    {
        _S290 = 0.57999998331069946f;
    }
    else
    {
        _S290 = 0.31999999284744263f;
    }
    var opacity_1 : f32 = mix(_S290, 0.97000002861022949f, edge_1);
    var light_5 : vec3<f32> = mist_0(solid_0(s_8, eye_3), delta_1);
    var light_6 : vec3<f32>;
    if(!mirror_0)
    {
        light_6 = aerial_0(light_5, _S289);
    }
    else
    {
        light_6 = light_5;
    }
    if(inside_0)
    {
        _S290 = 0.23999999463558197f;
    }
    else
    {
        _S290 = 0.85000002384185791f;
    }
    return vec4<f32>(light_6 * vec3<f32>(_S290), opacity_1);
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) point_9 : vec4<f32>,
    @location(1) normal_8 : vec4<f32>,
    @location(2) paint_12 : vec4<f32>,
    @location(3) station_4 : vec2<f32>,
    @location(4) transfer_3 : vec4<f32>,
};

@fragment
fn innerReflection( _S291 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S292 : Surface_0 = Surface_0( clip_3, _S291.point_9, _S291.normal_8, _S291.paint_12, _S291.station_4, _S291.transfer_3 );
    var _S293 : vec4<f32> = transmit_0(_S292, true, true);
    var _S294 : pixelOutput_2 = pixelOutput_2( _S293 );
    return _S294;
}

struct pixelOutput_3
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) point_10 : vec4<f32>,
    @location(1) normal_9 : vec4<f32>,
    @location(2) paint_13 : vec4<f32>,
    @location(3) station_5 : vec2<f32>,
    @location(4) transfer_4 : vec4<f32>,
};

@fragment
fn outerReflection( _S295 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S296 : Surface_0 = Surface_0( clip_4, _S295.point_10, _S295.normal_9, _S295.paint_13, _S295.station_5, _S295.transfer_4 );
    var _S297 : vec4<f32> = transmit_0(_S296, false, true);
    var _S298 : pixelOutput_3 = pixelOutput_3( _S297 );
    return _S298;
}

struct vertexInput_3
{
    @location(0) point_11 : vec4<f32>,
    @location(1) normal_10 : vec4<f32>,
    @location(2) paint_14 : vec4<f32>,
    @location(3) translation_4 : vec4<f32>,
    @location(4) right_5 : vec3<f32>,
    @location(5) up_4 : vec3<f32>,
    @location(6) forward_4 : vec3<f32>,
};

@vertex
fn projectSolid( _S299 : vertexInput_3) -> Surface_0
{
    var _S300 : Placement_0;
    _S300.translation_0 = _S299.translation_4;
    _S300.right_0 = _S299.right_5;
    _S300.up_0 = _S299.up_4;
    _S300.forward_0 = _S299.forward_4;
    var _S301 : vec4<f32> = _S299.paint_14;
    var _S302 : vec4<f32> = _S299.normal_10;
    var _S303 : vec4<f32> = _S299.point_11;
    var _S304 : Surface_0 = projectWorld_0(&(_S303), &(_S302), &(_S301), &(_S300));
    var s_9 : Surface_0 = _S304;
    if(water_0(s_9.point_1.w))
    {
        s_9.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_9;
}

struct pixelOutput_4
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) point_12 : vec4<f32>,
    @location(1) normal_11 : vec4<f32>,
    @location(2) paint_15 : vec4<f32>,
    @location(3) station_6 : vec2<f32>,
    @location(4) transfer_5 : vec4<f32>,
};

@fragment
fn submerged( _S305 : pixelInput_4, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_4
{
    var _S306 : Surface_0 = Surface_0( clip_5, _S305.point_12, _S305.normal_11, _S305.paint_15, _S305.station_6, _S305.transfer_5 );
    var _S307 : f32 = _S305.point_12.y;
    var _S308 : bool;
    if((_S307 > 0.0f))
    {
        if(((abs(_S305.point_12.w + 4.0f)) < 0.5f))
        {
            _S308 = ((abs(_S305.station_6.x)) < 4.5999999046325684f);
        }
        else
        {
            _S308 = false;
        }
        _S308 = !_S308;
    }
    else
    {
        _S308 = false;
    }
    if(_S308)
    {
        discard;
    }
    var _S309 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S306, frame_0.eye_0.xyz), - _S307) );
    return _S309;
}

fn display_0( color_4 : vec3<f32>) -> vec4<f32>
{
    var _S310 : vec3<f32> = max(color_4, vec3<f32>(0.0f));
    var mapped_0 : vec3<f32> = saturate(_S310 * (vec3<f32>(2.5099999904632568f) * _S310 + vec3<f32>(0.029999999329447746f)) / (_S310 * (vec3<f32>(2.4300000667572021f) * _S310 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
    var mapped_1 : vec3<f32>;
    if(((frame_0.eye_0.w) < 0.5f))
    {
        mapped_1 = pow(mapped_0, vec3<f32>(0.45454543828964233f));
    }
    else
    {
        mapped_1 = mapped_0;
    }
    return vec4<f32>(mapped_1, 1.0f);
}

fn develop_0( ndc_0 : vec2<f32>) -> vec4<f32>
{
    const _S311 : vec2<f32> = vec2<f32>(0.5f, -0.5f);
    var _S312 : vec2<f32> = vec2<f32>(0.5f);
    var _S313 : vec2<f32> = (ndc_0 * _S311 + _S312) * frame_0.crop_0.xy + frame_0.crop_0.zw;
    var _S314 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313), (0.0f)));
    var scene_0 : vec3<f32> = _S314.xyz;
    var encoded_0 : vec3<f32>;
    if(((frame_0.optics_0.y) > 0.5f))
    {
        var encoded_1 : vec3<f32> = sqrt(saturate(vec3<f32>(1.0f) - exp(- scene_0)));
        if(((frame_0.eye_0.w) > 0.5f))
        {
            encoded_0 = mix(encoded_1 / vec3<f32>(12.920000076293945f), pow((encoded_1 + vec3<f32>(0.054999999701976776f)) / vec3<f32>(1.0549999475479126f), vec3<f32>(2.4000000953674316f)), step(vec3<f32>(0.040449999272823334f), encoded_1));
        }
        else
        {
            encoded_0 = encoded_1;
        }
        var _S315 : f32;
        if(((frame_0.optics_0.w) > 0.5f))
        {
            _S315 = _S314.w;
        }
        else
        {
            _S315 = 1.0f;
        }
        return vec4<f32>(encoded_0, _S315);
    }
    var _S316 : f32 = _S314.w;
    var _S317 : bool;
    if((_S316 > 0.0f))
    {
        _S317 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S317 = false;
    }
    if(_S317)
    {
        var _S318 : vec2<f32> = (_S313 - _S312) * vec2<f32>(2.0f, -2.0f);
        var _S319 : vec4<f32> = frame_0.camera_0.z_0;
        var along_0 : vec4<f32>;
        if(((frame_0.course_0.z) < 0.0f))
        {
            along_0 = frame_0.camera_0.x_0 * vec4<f32>(frame_0.route_0[i32(16)].z) + frame_0.camera_0.z_0 * vec4<f32>(frame_0.route_0[i32(16)].w);
        }
        else
        {
            if((frame_0.course_0.x) != 0.0f)
            {
                var _S320 : Transform_std140_0 = frame_0.inverseCamera_0;
                var _S321 : vec4<f32> = Transform_apply_0(&(_S320), vec4<f32>(_S318, 0.0f, 1.0f));
                var _S322 : vec2<f32> = frame_0.eye_0.xz + (_S321.xz - frame_0.eye_0.xz * vec2<f32>(_S321.w)) / vec2<f32>(_S316);
                var _S323 : f32 = _S322.y;
                if((_S323 > (frame_0.course_0.y)))
                {
                    var _S324 : f32 = frame_0.course_0.x;
                    along_0 = frame_0.camera_0.x_0 * vec4<f32>((_S324 * (_S323 - frame_0.course_0.y))) + frame_0.camera_0.z_0 * vec4<f32>((1.0f - _S324 * _S322.x));
                }
                else
                {
                    along_0 = _S319;
                }
            }
            else
            {
                along_0 = _S319;
            }
        }
        var _S325 : vec4<f32> = along_0 * vec4<f32>((- frame_0.motion_0.y / 120.0f));
        var _S326 : vec2<f32> = (_S325.xy - _S318 * vec2<f32>(_S325.w)) * _S311 * vec2<f32>(_S316);
        var _S327 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(-0.5f)), (0.0f)));
        var _S328 : f32 = max(_S316, 9.9999997473787516e-05f);
        var _S329 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S327.w - _S316) / _S328);
        var _S330 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(-0.375f)), (0.0f)));
        var _S331 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S330.w - _S316) / _S328);
        var _S332 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(-0.25f)), (0.0f)));
        var _S333 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S332.w - _S316) / _S328);
        var _S334 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(-0.125f)), (0.0f)));
        var _S335 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S334.w - _S316) / _S328);
        var _S336 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(0.0f) / _S328);
        var _S337 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(0.125f)), (0.0f)));
        var _S338 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S337.w - _S316) / _S328);
        var _S339 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(0.25f)), (0.0f)));
        var _S340 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S339.w - _S316) / _S328);
        var _S341 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * vec2<f32>(0.375f)), (0.0f)));
        var _S342 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S341.w - _S316) / _S328);
        var _S343 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S313 + _S326 * _S312), (0.0f)));
        var _S344 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S343.w - _S316) / _S328);
        encoded_0 = (scene_0 + _S327.xyz * vec3<f32>(_S329) + _S330.xyz * vec3<f32>(_S331) + _S332.xyz * vec3<f32>(_S333) + _S334.xyz * vec3<f32>(_S335) + scene_0 * vec3<f32>(_S336) + _S337.xyz * vec3<f32>(_S338) + _S339.xyz * vec3<f32>(_S340) + _S341.xyz * vec3<f32>(_S342) + _S343.xyz * vec3<f32>(_S344)) / vec3<f32>((1.0f + _S329 + _S331 + _S333 + _S335 + _S336 + _S338 + _S340 + _S342 + _S344));
    }
    else
    {
        encoded_0 = scene_0;
    }
    var _S345 : vec2<f32> = vec2<f32>(2.0f);
    var _S346 : vec3<f32> = vec3<f32>(0.72000002861022949f);
    var _S347 : vec3<f32> = vec3<f32>(0.0f);
    var _S348 : i32 = i32(3) - abs(i32(-2));
    var _S349 : i32 = i32(3) - abs(i32(-1));
    var _S350 : i32 = i32(3) - abs(i32(0));
    var _S351 : i32 = i32(3) - abs(i32(1));
    var _S352 : i32 = i32(3) - abs(i32(2));
    var hdr_0 : vec3<f32> = encoded_0 + (max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-2.0f, -2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S348 * _S348)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-1.0f, -2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S349 * _S348)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(0.0f, -2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S350 * _S348)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(1.0f, -2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S351 * _S348)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(2.0f, -2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S352 * _S348)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-2.0f, -1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S348 * _S349)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-1.0f, -1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S349 * _S349)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(0.0f, -1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S350 * _S349)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(1.0f, -1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S351 * _S349)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(2.0f, -1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S352 * _S349)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-2.0f, 0.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S348 * _S350)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-1.0f, 0.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S349 * _S350)) + max(scene_0 - _S346, _S347) * vec3<f32>(f32(_S350 * _S350)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(1.0f, 0.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S351 * _S350)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(2.0f, 0.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S352 * _S350)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-2.0f, 1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S348 * _S351)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-1.0f, 1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S349 * _S351)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(0.0f, 1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S350 * _S351)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S351 * _S351)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(2.0f, 1.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S352 * _S351)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-2.0f, 2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S348 * _S352)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(-1.0f, 2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S349 * _S352)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(0.0f, 2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S350 * _S352)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(1.0f, 2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S351 * _S352)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S313 + vec2<f32>(2.0f, 2.0f) * frame_0.motion_0.zw * _S345), (0.0f))).xyz - _S346, _S347) * vec3<f32>(f32(_S352 * _S352))) * vec3<f32>(0.0041975309140980244f);
    var hdr_1 : vec3<f32>;
    if(((frame_0.grade_0.w) < 1.0f))
    {
        hdr_1 = frame_0.grade_0.xyz * mix(vec3<f32>(dot(hdr_0, vec3<f32>(0.2125999927520752f, 0.71520000696182251f, 0.072200000286102295f))), hdr_0, vec3<f32>(frame_0.grade_0.w));
    }
    else
    {
        hdr_1 = hdr_0;
    }
    return display_0(hdr_1);
}

struct pixelOutput_5
{
    @location(0) output_5 : vec4<f32>,
};

struct pixelInput_5
{
    @location(0) ndc_1 : vec2<f32>,
};

@fragment
fn finish( _S353 : pixelInput_5) -> pixelOutput_5
{
    var _S354 : pixelOutput_5 = pixelOutput_5( develop_0(_S353.ndc_1) );
    return _S354;
}

struct pixelOutput_6
{
    @location(0) output_6 : vec4<f32>,
};

struct pixelInput_6
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn reveal( _S355 : pixelInput_6) -> pixelOutput_6
{
    var _S356 : f32 = frame_0.optics_0.z;
    var _S357 : vec2<f32> = (_S355.ndc_2 - frame_0.aperture_0.zw) * vec2<f32>(_S356, 1.0f);
    var radius_0 : f32 = length(_S357) * inverseSqrt(1.0f + _S356 * _S356);
    var radius_1 : f32;
    if(((frame_0.aperture_0.y) > 0.5f))
    {
        var _S358 : f32 = atan2(_S357.x, _S357.y + 1.00000001168609742e-07f);
        var _S359 : f32 = abs(_S358 - 1.2566370964050293f * round(_S358 / 1.2566370964050293f));
        radius_1 = radius_0 * (0.41999998688697815f * cos(_S359) + (1.0f - 0.41999998688697815f * cos(0.62831854820251465f)) / sin(0.62831854820251465f) * sin(_S359));
    }
    else
    {
        radius_1 = radius_0;
    }
    var _S360 : f32 = radius_1 - abs(frame_0.aperture_0.x);
    var _S361 : f32 = max((fwidth((_S360))), 9.99999997475242708e-07f);
    if(((frame_0.aperture_0.x) < 0.0f))
    {
        if((_S360 < (-4.0f * _S361)))
        {
            discard;
        }
        var _S362 : pixelOutput_6 = pixelOutput_6( develop_0(_S355.ndc_2) );
        return _S362;
    }
    if((_S360 > _S361))
    {
        discard;
    }
    var _S363 : pixelOutput_6 = pixelOutput_6( vec4<f32>(develop_0(_S355.ndc_2).xyz, 1.0f - smoothstep(- _S361, _S361, _S360)) );
    return _S363;
}

struct vertexOutput_0
{
    @builtin(position) output_7 : vec4<f32>,
};

struct vertexInput_4
{
    @location(0) point_13 : vec4<f32>,
    @location(1) normal_12 : vec4<f32>,
    @location(2) paint_16 : vec4<f32>,
    @location(3) translation_5 : vec4<f32>,
    @location(4) right_6 : vec3<f32>,
    @location(5) up_5 : vec3<f32>,
    @location(6) forward_5 : vec3<f32>,
};

@vertex
fn sunlight( _S364 : vertexInput_4) -> vertexOutput_0
{
    var _S365 : Placement_0 = Placement_0( _S364.translation_5, _S364.right_6, _S364.up_5, _S364.forward_5 );
    var _S366 : vec4<f32> = _S364.point_13;
    var _S367 : vec4<f32> = _S364.normal_12;
    posePart_0(&(_S366), &(_S367), _S365);
    place_0(&(_S366), &(_S367));
    if(water_0(_S366.w))
    {
        var _S368 : vertexOutput_0 = vertexOutput_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f) );
        return _S368;
    }
    var _S369 : Transform_std140_0 = frame_0.light_0;
    var _S370 : vec4<f32> = Transform_apply_0(&(_S369), vec4<f32>(_S366.xyz, 1.0f));
    var _S371 : vertexOutput_0 = vertexOutput_0( _S370 );
    return _S371;
}

struct pixelOutput_7
{
    @location(0) output_8 : vec4<f32>,
};

struct pixelInput_7
{
    @location(0) point_14 : vec4<f32>,
    @location(1) normal_13 : vec4<f32>,
    @location(2) paint_17 : vec4<f32>,
    @location(3) station_7 : vec2<f32>,
    @location(4) transfer_6 : vec4<f32>,
};

@fragment
fn innerPane( _S372 : pixelInput_7, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_7
{
    var _S373 : Surface_0 = Surface_0( clip_6, _S372.point_14, _S372.normal_13, _S372.paint_17, _S372.station_7, _S372.transfer_6 );
    var _S374 : vec4<f32> = transmit_0(_S373, true, false);
    var _S375 : pixelOutput_7 = pixelOutput_7( _S374 );
    return _S375;
}

struct pixelOutput_8
{
    @location(0) output_9 : vec4<f32>,
};

struct pixelInput_8
{
    @location(0) point_15 : vec4<f32>,
    @location(1) normal_14 : vec4<f32>,
    @location(2) paint_18 : vec4<f32>,
    @location(3) station_8 : vec2<f32>,
    @location(4) transfer_7 : vec4<f32>,
};

@fragment
fn outerPane( _S376 : pixelInput_8, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_8
{
    var _S377 : Surface_0 = Surface_0( clip_7, _S376.point_15, _S376.normal_14, _S376.paint_18, _S376.station_8, _S376.transfer_7 );
    var _S378 : vec4<f32> = transmit_0(_S377, false, false);
    var _S379 : pixelOutput_8 = pixelOutput_8( _S378 );
    return _S379;
}

fn seaSlope_0( q_4 : vec2<f32>,  time_0 : f32,  kx_0 : vec3<f32>,  kz_0 : vec3<f32>,  amplitude_0 : vec3<f32>,  warp_0 : vec3<f32>) -> vec2<f32>
{
    var _S380 : vec3<f32> = vec3<f32>(q_4.x) * kx_0 + vec3<f32>(q_4.y) * kz_0 + warp_0;
    var _S381 : vec3<f32> = amplitude_0 * cos(_S380 - vec3<f32>(time_0) * sqrt(vec3<f32>(9.8100004196166992f) * sqrt(kx_0 * kx_0 + kz_0 * kz_0))) * (vec3<f32>(1.0f) - smoothstep(vec3<f32>(0.55000001192092896f), vec3<f32>(2.7999999523162842f), max(abs(dpdx(_S380)), abs(dpdy(_S380)))));
    return vec2<f32>(dot(kx_0, _S381), dot(kz_0, _S381));
}

fn project_0( p_11 : vec3<f32>) -> vec2<f32>
{
    var _S382 : Transform_std140_0 = frame_0.camera_0;
    var _S383 : vec4<f32> = Transform_apply_0(&(_S382), vec4<f32>(p_11, 1.0f));
    return _S383.xy / vec2<f32>(_S383.w) * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
}

fn screenCoverage_0( uv_3 : vec2<f32>) -> f32
{
    var _S384 : vec2<f32> = min(uv_3, vec2<f32>(1.0f) - uv_3);
    return smoothstep(0.0f, 0.045000001788139343f, min(_S384.x, _S384.y));
}

fn area_0( q_5 : vec2<f32>) -> f32
{
    var _S385 : vec2<f32> = dpdx(q_5);
    var _S386 : vec2<f32> = dpdy(q_5);
    return abs(_S385.x * _S386.y - _S385.y * _S386.x);
}

fn film_0( q_6 : vec2<f32>) -> f32
{
    var _S387 : vec2<f32> = floor(q_6);
    var _S388 : vec2<f32> = fract(q_6);
    var near_0 : vec2<f32> = vec2<f32>(4.0f);
    var j_2 : i32 = i32(0);
    loop
    {
        if((j_2 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var i_5 : i32 = i32(0);
        loop
        {
            if((i_5 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var _S389 : vec2<f32> = vec2<f32>(f32(i_5), f32(j_2));
            var h_4 : vec3<f32> = fract((_S387 + _S389).xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
            var h_5 : vec3<f32> = h_4 + vec3<f32>(dot(h_4, h_4.yzx + vec3<f32>(33.330001831054688f)));
            var _S390 : vec2<f32> = _S389 - _S388 + vec2<f32>(0.75f) * (fract((h_5.xx + h_5.yz) * h_5.zy) - vec2<f32>(0.5f));
            var _S391 : f32 = dot(_S390, _S390);
            var _S392 : f32 = near_0.x;
            var _S393 : vec2<f32> = vec2<f32>(min(_S392, _S391), min(near_0.y, max(_S392, _S391)));
            var _S394 : i32 = i_5 + i32(1);
            near_0 = _S393;
            i_5 = _S394;
        }
        j_2 = j_2 + i32(1);
    }
    var _S395 : f32 = near_0.x;
    return 0.55000001192092896f * (1.0f - smoothstep(0.014999999664723873f, 0.18000000715255737f, near_0.y - _S395)) + 0.44999998807907104f * smoothstep(0.02500000037252903f, 0.33000001311302185f, _S395);
}

struct pixelOutput_9
{
    @location(0) output_10 : vec4<f32>,
};

struct pixelInput_9
{
    @location(0) point_16 : vec4<f32>,
    @location(1) normal_15 : vec4<f32>,
    @location(2) paint_19 : vec4<f32>,
    @location(3) station_9 : vec2<f32>,
    @location(4) transfer_8 : vec4<f32>,
};

@fragment
fn shade( _S396 : pixelInput_9, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_9
{
    var _S397 : Surface_0 = Surface_0( clip_8, _S396.point_16, _S396.normal_15, _S396.paint_19, _S396.station_9, _S396.transfer_8 );
    var _S398 : vec3<f32> = _S396.normal_15.xyz;
    if(((dot(_S398, _S398)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S399 : vec3<f32> = _S396.point_16.xyz;
    var _S400 : vec3<f32> = frame_0.eye_0.xyz - _S399;
    var _S401 : f32 = _S396.point_16.w;
    var bubble_0 : f32;
    if(!water_0(_S401))
    {
        var _S402 : vec3<f32> = aerial_0(mist_0(solid_0(_S397, frame_0.eye_0.xyz), _S400), _S399);
        if(((abs(_S401 - 5.0f)) < 0.5f))
        {
            bubble_0 = clip_8.w;
        }
        else
        {
            bubble_0 = 0.0f;
        }
        var _S403 : pixelOutput_9 = pixelOutput_9( vec4<f32>(_S402, bubble_0) );
        return _S403;
    }
    var _S404 : vec3<f32> = normalize(_S400);
    var _S405 : f32 = frame_0.motion_0.x;
    var _S406 : vec2<f32> = _S396.station_9 + vec2<f32>(0.0f, _S405 * frame_0.motion_0.y);
    var _S407 : f32 = max(length(dpdx(_S406)), length(dpdy(_S406)));
    var _S408 : vec2<f32> = _S406.yx;
    var _S409 : vec2<f32> = vec2<f32>(_S405);
    var _S410 : vec2<f32> = vec2<f32>(2.0f);
    var _S411 : vec2<f32> = sin(_S406 * vec2<f32>(15.0f, 23.0f) + sin(_S408 * vec2<f32>(9.0f) + _S409) + _S410 * sin(_S406 * vec2<f32>(5.0f) + _S408 * vec2<f32>(3.0f) - _S409) + vec2<f32>((2.0f * _S405)));
    var _S412 : bool;
    if((frame_0.lighting_0.vehicles_0) != u32(0))
    {
        _S412 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S412 = false;
    }
    var _S413 : bool = (_S401 < 0.93999999761581421f);
    var slope_0 : vec2<f32> = vec2<f32>(0.017999999225139618f) * _S411;
    var slope_1 : vec2<f32>;
    if(_S413)
    {
        var _S414 : vec3<f32> = sin(vec3<f32>(_S406.x) * vec3<f32>(0.62999999523162842f, -0.50999999046325684f, 0.37000000476837158f) + vec3<f32>(_S406.y) * vec3<f32>(-0.41999998688697815f, 0.8399999737739563f, 0.95999997854232788f) - vec3<f32>(_S405) * vec3<f32>(2.0f, 2.2999999523162842f, 2.5f));
        slope_1 = slope_0 * vec2<f32>((1.0f - smoothstep(0.035000000149011612f, 0.14000000059604645f, _S407))) + seaSlope_0(_S406, _S405, vec3<f32>(2.4000000953674316f, -3.0f, 10.0f), vec3<f32>(1.2000000476837158f, 6.0f, -3.0f), vec3<f32>(0.0080000003799796104f, 0.0027000000700354576f, 0.00139999995008111f), vec3<f32>(1.3999999761581421f) * _S414) + seaSlope_0(_S406, _S405, vec3<f32>(-1.3799999952316284f, 3.0799999237060547f, -4.9000000953674316f), vec3<f32>(1.1599999666213989f, -0.81999999284744263f, 2.619999885559082f), vec3<f32>(0.008999999612569809f, 0.0060000000521540642f, 0.0030000000260770321f), vec3<f32>(1.7000000476837158f) * _S414.yzx);
    }
    else
    {
        slope_1 = slope_0;
    }
    if(_S412)
    {
        var _S415 : vec2<f32> = vec2<f32>(saturate(2.0f * length(_S396.normal_15.xz) + _S396.normal_15.w)) * sin(vec2<f32>(dot(_S396.station_9, vec2<f32>(61.0f, 32.0f)), dot(_S396.station_9, vec2<f32>(-97.0f, 55.0f))) - _S409 * vec2<f32>(26.0f, 34.0f) + _S410 * sin(vec2<f32>(8.0f) * _S396.station_9.yx - vec2<f32>((_S405 * 3.0f)))) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.014000000432133675f, 0.0080000003799796104f), vec2<f32>(0.045000001788139343f, 0.028000000864267349f), vec2<f32>(_S407)));
        slope_1 = slope_1 + (vec2<f32>(0.88999998569488525f, 0.46000000834465027f) * vec2<f32>(0.061000000685453415f) * vec2<f32>(_S415.x) + vec2<f32>(-0.87000000476837158f, 0.49000000953674316f) * vec2<f32>(0.037000000476837158f) * vec2<f32>(_S415.y));
    }
    var _S416 : vec3<f32> = normalize(_S398 + vec3<f32>(slope_1.x, 0.0f, slope_1.y));
    var _S417 : vec3<f32> = - _S404;
    var _S418 : vec3<f32> = reflect(_S417, _S416);
    var _S419 : vec2<f32> = project_0(vec3<f32>(_S399.x, 0.0f, _S399.z));
    var _S420 : Transform_std140_0 = frame_0.camera_0;
    var _S421 : vec4<f32> = Transform_apply_0(&(_S420), vec4<f32>(_S416.x, 0.0f, _S416.z, 0.0f));
    var _S422 : vec2<f32> = _S419 + _S421.xy * vec2<f32>(0.028000000864267349f, -0.028000000864267349f);
    var _S423 : bool;
    if(_S412)
    {
        _S423 = true;
    }
    else
    {
        _S423 = _S413;
    }
    var mirrorUV_0 : vec2<f32>;
    if(_S423)
    {
        var _S424 : vec3<f32> = _S399 + _S418 * vec3<f32>(0.51999998092651367f);
        mirrorUV_0 = project_0(vec3<f32>(_S424.x, - _S424.y, _S424.z));
    }
    else
    {
        mirrorUV_0 = _S422;
    }
    var reflected_0 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (mirrorUV_0), (0.0f)));
    if(_S412)
    {
        _S423 = true;
    }
    else
    {
        _S423 = _S413;
    }
    var reflected_1 : vec4<f32>;
    if(_S423)
    {
        reflected_1 = reflected_0 * vec4<f32>(screenCoverage_0(mirrorUV_0));
    }
    else
    {
        reflected_1 = reflected_0;
    }
    var transmission_1 : vec3<f32>;
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        transmission_1 = seaSky_0(_S418, 0.55000001192092896f, environmentClear_0(_S418, 0.0f));
    }
    else
    {
        transmission_1 = skyline_0(_S418, 0.0f);
    }
    var _S425 : f32 = reflected_1.w;
    var _S426 : vec3<f32> = reflected_1.xyz + vec3<f32>((1.0f - _S425)) * transmission_1;
    var _S427 : bool = (_S401 > 1.125f);
    if(_S427)
    {
        slope_1 = project_0(_S399);
    }
    else
    {
        slope_1 = _S419;
    }
    var _S428 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (slope_1), (0.0f)));
    var _S429 : vec3<f32> = refract(_S417, _S416, 0.75f);
    var _S430 : f32 = _S428.w + _S399.y;
    var _S431 : f32 = max(0.0f, _S430) / max(0.34999999403953552f, - _S429.y);
    var _S432 : vec2<f32> = project_0(_S399 + _S429 * vec3<f32>(_S431));
    var _S433 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (_S432), (0.0f)));
    var _S434 : vec3<f32> = refract(- frame_0.sun_0.xyz, _S416, 0.75f);
    var _S435 : vec2<f32> = _S399.xz;
    var _S436 : f32 = clamp(area_0(_S435) / max(9.99999993922529029e-09f, area_0(_S435 + _S434.xz * vec2<f32>(_S430) / vec2<f32>(max(0.30000001192092896f, - _S434.y)))), 0.15000000596046448f, 6.0f);
    var _S437 : f32 = visibility_0(_S399, _S416);
    var _S438 : vec3<f32> = vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f) * vec3<f32>((0.41999998688697815f + 0.57999998331069946f * _S437));
    var transmission_2 : vec3<f32> = mix(_S438, mix(_S428, _S433, vec4<f32>(smoothstep(0.0f, 0.045000001788139343f, _S433.w))).xyz * vec3<f32>((1.0f + 0.55000001192092896f * _S436)) + vec3<f32>((max(0.0f, _S436 - 1.0f) * _S437)) * vec3<f32>(0.054999999701976776f, 0.20999999344348907f, 0.2199999988079071f), exp(vec3<f32>(- _S431) * vec3<f32>(5.0f, 1.940000057220459f, 1.3600000143051147f)));
    if(_S412)
    {
        _S412 = true;
    }
    else
    {
        _S412 = _S413;
    }
    if(_S412)
    {
        transmission_1 = mix(_S438, transmission_2, vec3<f32>(screenCoverage_0(_S432)));
    }
    else
    {
        transmission_1 = transmission_2;
    }
    var _S439 : f32 = 1.0f - saturate(dot(_S404, _S416));
    var color_5 : vec3<f32> = mix(transmission_1, _S426, vec3<f32>(mix(0.020999999716877937f + 0.97899997234344482f * pow(_S439, 5.0f), 1.0f, 0.4699999988079071f * _S425 * _S439))) + vec3<f32>(4.0f, 2.0f, 0.80000001192092896f) * vec3<f32>((pow(saturate(dot(_S418, frame_0.sun_0.xyz)), 460.0f) * _S437));
    var color_6 : vec3<f32>;
    if(_S427)
    {
        color_6 = mix(_S428.xyz, color_5, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, _S430)));
    }
    else
    {
        color_6 = color_5;
    }
    var color_7 : vec3<f32> = mix(color_6, _S396.paint_19.xyz * vec3<f32>((0.80000001192092896f + _S437)), vec3<f32>(saturate(_S396.paint_19.w * 1.4199999570846558f)));
    var _S440 : f32 = _S396.normal_15.w;
    if((_S440 > 0.0010000000474974513f))
    {
        var _S441 : f32 = 1.0f - smoothstep(0.016000000759959221f, 0.11500000208616257f, _S407);
        if((_S441 > 0.0f))
        {
            var _S442 : f32 = frame_0.motion_0.y / 120.0f;
            var i_6 : i32 = i32(0);
            bubble_0 = 0.0f;
            loop
            {
                if((i_6 < i32(4)))
                {
                }
                else
                {
                    break;
                }
                var _S443 : vec2<f32> = _S406 + vec2<f32>(0.0f, (f32(i_6) - 1.5f) * _S442 * 0.25f);
                var filmSum_0 : f32 = bubble_0 + film_0((_S443 + vec2<f32>(0.024000000208616257f) * _S411 + vec2<f32>(0.014000000432133675f) * sin(vec2<f32>(24.0f) * _S443.yx + _S410 * _S411)) * vec2<f32>(15.0f, 8.0f));
                i_6 = i_6 + i32(1);
                bubble_0 = filmSum_0;
            }
            bubble_0 = mix(0.43000000715255737f, bubble_0 * 0.25f, _S441);
        }
        else
        {
            bubble_0 = 0.43000000715255737f;
        }
        var _S444 : f32 = saturate(_S440);
        var _S445 : f32 = smoothstep(0.15999999642372131f, 0.86000001430511475f, _S444 * (0.38999998569488525f + 1.2200000286102295f * bubble_0 + 0.11999999731779099f * _S411.x * _S441));
        color_6 = mix(color_7, mix(vec3<f32>(0.037999998778104782f, 0.34000000357627869f, 0.49000000953674316f), vec3<f32>(0.77999997138977051f, 0.97000002861022949f, 1.0f), vec3<f32>(_S445)) * vec3<f32>((0.61000001430511475f + 0.64999997615814209f * _S437 * (0.41999998688697815f + 0.57999998331069946f * saturate(dot(_S416, frame_0.sun_0.xyz))))), vec3<f32>(saturate(_S444 * 0.11999999731779099f + _S445 * 0.81000000238418579f)));
    }
    else
    {
        color_6 = color_7;
    }
    var _S446 : pixelOutput_9 = pixelOutput_9( vec4<f32>(aerial_0(mist_0(color_6, _S400), _S399), 0.0f) );
    return _S446;
}

struct ScreenPoint_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_3 : vec2<f32>,
};

@vertex
fn screen(@builtin(vertex_index) id_0 : u32) -> ScreenPoint_0
{
    var s_10 : ScreenPoint_0;
    var _S447 : vec2<f32> = vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_10.ndc_3 = _S447;
    s_10.clip_9 = vec4<f32>(_S447, 1.0f, 1.0f);
    return s_10;
}

struct pixelOutput_10
{
    @location(0) output_11 : vec4<f32>,
};

struct pixelInput_10
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn sky( _S448 : pixelInput_10) -> pixelOutput_10
{
    var _S449 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S450 : vec4<f32> = Transform_apply_0(&(_S449), vec4<f32>(_S448.ndc_4, 0.5f, 1.0f));
    var _S451 : vec3<f32> = normalize(_S450.xyz - frame_0.eye_0.xyz * vec3<f32>(_S450.w));
    var _S452 : pixelOutput_10 = pixelOutput_10( vec4<f32>(skyline_0(_S451, 0.0f) + beam_0(_S451, 60.0f), 0.0f) );
    return _S452;
}

struct Patch_0
{
     beat_0 : f32,
     swell_0 : f32,
     glow_0 : f32,
     tension_0 : f32,
};

fn Patch_x24init_0( beat_1 : f32,  swell_1 : f32,  glow_1 : f32,  tension_1 : f32) -> Patch_0
{
    var _S453 : Patch_0;
    _S453.beat_0 = beat_1;
    _S453.swell_0 = swell_1;
    _S453.glow_0 = glow_1;
    _S453.tension_0 = tension_1;
    return _S453;
}

fn rotate_0( p_12 : vec2<f32>,  a_0 : f32) -> vec2<f32>
{
    return p_12 * vec2<f32>(cos(a_0)) + vec2<f32>(- p_12.y, p_12.x) * vec2<f32>(sin(a_0));
}

fn jewels_0( p_13 : vec3<f32>,  c_2 : Patch_0) -> f32
{
    var _S454 : vec3<f32> = p_13;
    var _S455 : vec2<f32> = rotate_0(p_13.xz, 0.31999999284744263f * c_2.beat_0 + p_13.y * (0.72000002861022949f + 0.2800000011920929f * cos(c_2.beat_0 * 0.51999998092651367f) + 0.5f * c_2.tension_0));
    _S454.x = _S455.x;
    _S454.z = _S455.y;
    var _S456 : f32 = (_S454[i32(1)] + 0.090000003576278687f * sin(5.0f * _S454.z + 3.1415901184082031f * c_2.beat_0)) / (1.0f - 0.11999999731779099f * c_2.swell_0);
    _S454[i32(1)] = _S456;
    var bound_0 : f32 = abs(_S454.y) - 1.2899999618530273f;
    var level_0 : f32 = _S454.y / 0.37999999523162842f;
    var row_0 : f32 = round(level_0);
    _S454[i32(1)] = _S456 - row_0 * 0.37999999523162842f;
    var _S457 : vec2<f32> = rotate_0(_S454.xz, -0.6981317400932312f * round(atan2(_S454.z, _S454.x) / 0.6981317400932312f));
    _S454.x = _S457.x;
    _S454.z = _S457.y;
    _S454[i32(0)] = _S454[i32(0)] - (0.4699999988079071f + 0.065999999642372131f * cos(level_0 * 1.6000000238418579f - 1.3500000238418579f * c_2.beat_0) + 0.098999999463558197f * c_2.swell_0);
    var _S458 : vec3<f32> = abs(_S454);
    _S454 = _S458;
    var _S459 : f32 = _S458.x;
    var _S460 : f32 = _S458.y;
    var _S461 : f32 = _S458.z;
    return max(bound_0, min((_S459 + _S460 + _S461 - (0.10599999874830246f + 0.045000001788139343f * c_2.swell_0 + 0.037000000476837158f * cos(2.0f * row_0 + c_2.beat_0))) * 0.57735002040863037f, min(min(length(_S458.xy), length(_S458.xz)), length(vec2<f32>(_S459, (_S460 - _S461) * 0.7070000171661377f))) - 0.008999999612569809f));
}

fn meld_0( a_1 : f32,  b_0 : f32,  k_2 : f32) -> f32
{
    var _S462 : f32 = max(k_2 - abs(a_1 - b_0), 0.0f);
    return min(a_1, b_0) - _S462 * _S462 * 0.25f / k_2;
}

fn porcelain_0( p_14 : vec3<f32>,  c_3 : Patch_0) -> f32
{
    var _S463 : vec3<f32> = p_14;
    var _S464 : vec2<f32> = rotate_0(p_14.xz, c_3.beat_0 * 0.40999999642372131f + p_14.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_3.beat_0) + 0.47999998927116394f * c_3.tension_0));
    _S463.x = _S464.x;
    _S463.z = _S464.y;
    var _S465 : f32 = 0.085000000894069672f * c_3.swell_0;
    _S463[i32(1)] = _S463[i32(1)] * (1.059999942779541f + _S465);
    var _S466 : f32 = 0.31999999284744263f + _S465;
    var d_1 : f32 = 10.0f;
    var i_7 : i32 = i32(-1);
    loop
    {
        if((i_7 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var _S467 : f32 = f32(i_7);
        var phase_1 : f32 = 0.87000000476837158f * c_3.beat_0 + _S467 * 2.0999999046325684f;
        var _S468 : f32 = cos(phase_1);
        var _S469 : vec3<f32> = _S463 - vec3<f32>(0.0f, _S467 * 0.68000000715255737f, 0.12999999523162842f * _S468);
        var q_7 : vec3<f32> = _S469;
        var _S470 : vec2<f32> = rotate_0(_S469.xy, 0.62000000476837158f * sin(phase_1));
        q_7.x = _S470.x;
        q_7.y = _S470.y;
        q_7[i32(0)] = abs(q_7.x) - 0.28999999165534973f - 0.094999998807907104f * _S468;
        q_7[i32(1)] = q_7[i32(1)] * 0.80000001192092896f;
        var _S471 : f32 = meld_0(d_1, length(q_7) - _S466, 0.31000000238418579f);
        var _S472 : i32 = i_7 + i32(1);
        d_1 = _S471;
        i_7 = _S472;
    }
    return d_1 + 0.026000000536441803f * sin(10.0f * _S463.x + 2.0f * _S463.y) * cos(6.0f * _S463.z - c_3.beat_0 * 0.5f);
}

fn field_0( p_15 : vec3<f32>,  c_4 : Patch_0,  crystal_0 : bool) -> f32
{
    var _S473 : f32;
    if(crystal_0)
    {
        _S473 = jewels_0(p_15, c_4);
    }
    else
    {
        _S473 = porcelain_0(p_15, c_4);
    }
    return _S473;
}

fn gradient_0( p_16 : vec3<f32>,  c_5 : Patch_0,  crystal_1 : bool) -> vec3<f32>
{
    const _S474 : vec3<f32> = vec3<f32>(0.0020000000949949026f, 0.0f, 0.0f);
    const _S475 : vec3<f32> = vec3<f32>(0.0f, 0.0020000000949949026f, 0.0f);
    const _S476 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0020000000949949026f);
    return normalize(vec3<f32>(field_0(p_16 + _S474, c_5, crystal_1) - field_0(p_16 - _S474, c_5, crystal_1), field_0(p_16 + _S475, c_5, crystal_1) - field_0(p_16 - _S475, c_5, crystal_1), field_0(p_16 + _S476, c_5, crystal_1) - field_0(p_16 - _S476, c_5, crystal_1)));
}

fn material_2( p_17 : vec3<f32>,  ray_8 : vec3<f32>,  c_6 : Patch_0,  crystal_2 : bool,  mist_1 : vec3<f32>) -> vec3<f32>
{
    var n_8 : vec3<f32> = gradient_0(p_17, c_6, crystal_2);
    var key_0 : vec3<f32> = normalize(vec3<f32>(-0.64999997615814209f, 0.85000002384185791f, 0.54000002145767212f));
    var rim_0 : f32 = pow(saturate(1.0f + dot(n_8, ray_8)), 2.0f);
    var ao_0 : f32 = saturate(field_0(p_17 + n_8 * vec3<f32>(0.14000000059604645f), c_6, crystal_2) / 0.14000000059604645f);
    var n_9 : vec3<f32>;
    var col_0 : vec3<f32>;
    if(crystal_2)
    {
        var _S477 : f32 = p_17.z;
        var col_1 : vec3<f32> = mix(vec3<f32>(0.012000000104308128f, 0.68999999761581421f, 0.8399999737739563f), vec3<f32>(1.6000000238418579f, 0.34000000357627869f, 0.043999999761581421f), vec3<f32>(smoothstep(0.36000001430511475f, 0.8399999737739563f, sin(6.0f * p_17.y - c_6.beat_0 * 1.5700000524520874f + 2.0f * _S477)))) * vec3<f32>((0.054999999701976776f + 0.70999997854232788f * pow(saturate(dot(n_8, key_0) * 0.5f + 0.5f), 3.0f) + rim_0 * 1.7000000476837158f + 0.62999999523162842f * c_6.glow_0 * ao_0)) * vec3<f32>((0.47999998927116394f + 1.4500000476837158f * smoothstep(-0.40000000596046448f, 0.80000001192092896f, _S477))) + mist_1;
        n_9 = n_8;
        col_0 = col_1;
    }
    else
    {
        var n_10 : vec3<f32> = normalize(n_8 + vec3<f32>((0.043000001460313797f * cos((length(p_17.xy + vec2<f32>(0.17000000178813934f, 0.11999999731779099f)) + p_17.z * 0.2199999988079071f + 0.043999999761581421f * sin(6.0f * p_17.y + c_6.beat_0 * 0.51999998092651367f)) * 155.0f))) * vec3<f32>(1.0f, 0.37999999523162842f, 0.11999999731779099f));
        var light_7 : f32 = saturate(0.52999997138977051f + 0.56000000238418579f * dot(n_10, key_0));
        var col_2 : vec3<f32> = mix(vec3<f32>(0.27000001072883606f, 0.0060000000521540642f, 0.13699999451637268f), vec3<f32>(1.6200000047683716f, 0.51999998092651367f, 0.20999999344348907f), vec3<f32>((light_7 * light_7))) * vec3<f32>((0.18999999761581421f + 0.93000000715255737f * light_7)) * vec3<f32>((0.14000000059604645f + 0.92000001668930054f * ao_0)) + vec3<f32>(0.090000003576278687f, 0.63999998569488525f, 1.1499999761581421f) * vec3<f32>(rim_0) * vec3<f32>((0.33000001311302185f + c_6.glow_0));
        n_9 = n_10;
        col_0 = col_2;
    }
    var r_2 : vec3<f32> = reflect(ray_8, n_9);
    var _S478 : f32 = saturate(dot(r_2, key_0));
    var _S479 : f32;
    if(crystal_2)
    {
        _S479 = 16.0f;
    }
    else
    {
        _S479 = 45.0f;
    }
    return col_0 + (vec3<f32>(pow(_S478, _S479)) * vec3<f32>(2.0f, 1.8700000047683716f, 1.3999999761581421f) + vec3<f32>(pow(saturate(dot(r_2, normalize(vec3<f32>(1.0f, 0.20000000298023224f, -0.47999998927116394f)))), 13.0f)) * vec3<f32>(0.38999998569488525f, 1.0f, 1.7999999523162842f)) * vec3<f32>((0.60000002384185791f + 1.6000000238418579f * c_6.glow_0));
}

struct StudySample_0
{
    @location(0) color_8 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

@fragment
fn study(@builtin(position) position_1 : vec4<f32>, @builtin(sample_index) sample_0 : u32) -> StudySample_0
{
    var hit_1 : bool;
    var c_7 : Patch_0 = Patch_x24init_0(frame_0.patchControls_0.x, frame_0.patchControls_0.y, frame_0.patchControls_0.z, frame_0.patchControls_0.w);
    var crystal_3 : bool = ((frame_0.optics_0.x) > 1.5f);
    var _S480 : vec2<f32>;
    if((sample_0 < u32(2)))
    {
        _S480 = vec2<f32>(0.25f, 0.64999997615814209f);
    }
    else
    {
        _S480 = vec2<f32>(0.64999997615814209f, -0.25f);
    }
    var distance_1 : f32;
    if(((sample_0 & (u32(1)))) == u32(0))
    {
        distance_1 = 1.0f;
    }
    else
    {
        distance_1 = -1.0f;
    }
    var ndc_5 : vec2<f32> = (floor(position_1.xy) + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f) + _S480 * vec2<f32>(distance_1) * frame_0.motion_0.zw;
    var uv_4 : vec2<f32> = ndc_5 * vec2<f32>(frame_0.optics_0.z, 1.0f) / vec2<f32>(min(frame_0.optics_0.z, 0.5625f));
    var _S481 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S482 : vec4<f32> = Transform_apply_0(&(_S481), vec4<f32>(ndc_5, 0.5f, 1.0f));
    const center_2 : vec3<f32> = vec3<f32>(0.0f, 1.6499999761581421f, 0.0f);
    const flip_0 : vec3<f32> = vec3<f32>(1.0f, 1.0f, -1.0f);
    var ro_0 : vec3<f32> = (frame_0.eye_0.xyz - center_2) * flip_0;
    var ray_9 : vec3<f32> = normalize(_S482.xyz - frame_0.eye_0.xyz * vec3<f32>(_S482.w)) * flip_0;
    var bg_0 : vec3<f32>;
    if(crystal_3)
    {
        bg_0 = vec3<f32>(0.0010000000474974513f, 0.0040000001899898052f, 0.014000000432133675f);
    }
    else
    {
        bg_0 = vec3<f32>(0.02199999988079071f, 0.0060000000521540642f, 0.032000001519918442f);
    }
    var p_18 : vec3<f32>;
    if(crystal_3)
    {
        p_18 = vec3<f32>(0.0f, 0.071999996900558472f, 0.082000002264976501f);
    }
    else
    {
        p_18 = vec3<f32>(0.18999999761581421f, 0.024000000208616257f, 0.0099999997764825821f);
    }
    var bg_1 : vec3<f32> = bg_0 + p_18 * vec3<f32>(exp(-1.5f * length(uv_4 + vec2<f32>(0.5f, -0.6600000262260437f))));
    var _S483 : f32 = length(ro_0);
    var _S484 : f32 = _S483 - 1.6499999761581421f;
    p_18 = ro_0;
    var i_8 : i32 = i32(0);
    distance_1 = _S484;
    var aura_0 : f32 = 0.0f;
    loop
    {
        var _S485 : i32;
        if(crystal_3)
        {
            _S485 = i32(160);
        }
        else
        {
            _S485 = i32(100);
        }
        if((i_8 < _S485))
        {
        }
        else
        {
            hit_1 = false;
            break;
        }
        var p_19 : vec3<f32> = ro_0 + vec3<f32>(distance_1) * ray_9;
        var d_2 : f32 = field_0(p_19, c_7, crystal_3);
        if((d_2 < 0.0010000000474974513f))
        {
            hit_1 = true;
            p_18 = p_19;
            break;
        }
        var aura_1 : f32;
        if(crystal_3)
        {
            aura_1 = aura_0 + exp(-48.0f * d_2) * d_2;
        }
        else
        {
            aura_1 = aura_0;
        }
        var _S486 : f32;
        if(crystal_3)
        {
            _S486 = 0.46000000834465027f;
        }
        else
        {
            _S486 = 0.57999998331069946f;
        }
        var distance_2 : f32 = distance_1 + d_2 * _S486;
        if((distance_2 > (_S483 + 1.6499999761581421f)))
        {
            hit_1 = false;
            p_18 = p_19;
            aura_0 = aura_1;
            break;
        }
        var _S487 : i32 = i_8 + i32(1);
        p_18 = p_19;
        i_8 = _S487;
        distance_1 = distance_2;
        aura_0 = aura_1;
    }
    var mist_2 : vec3<f32> = vec3<f32>(aura_0) * vec3<f32>(0.019999999552965164f, 0.38999998569488525f, 0.56999999284744263f) * vec3<f32>((0.69999998807907104f + c_7.glow_0));
    var result_0 : StudySample_0;
    result_0.color_8 = vec4<f32>(bg_1 + mist_2, 0.0f);
    result_0.depth_0 = 1.0f;
    if(hit_1)
    {
        var _S488 : Transform_std140_0 = frame_0.camera_0;
        var _S489 : vec4<f32> = Transform_apply_0(&(_S488), vec4<f32>(center_2 + p_18 * flip_0, 1.0f));
        result_0.depth_0 = _S489.z / _S489.w;
        result_0.color_8 = vec4<f32>(material_2(p_18, ray_9, c_7, crystal_3, mist_2), 1.0f);
    }
    return result_0;
}
