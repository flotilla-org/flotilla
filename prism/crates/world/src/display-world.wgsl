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

@binding(8) @group(0) var displayMap_0 : texture_2d<f32>;

@binding(4) @group(0) var facingFilter_0 : sampler;

@binding(3) @group(0) var facingMap_0 : texture_2d<f32>;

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
        var _S5 : bool = (((*p_1).w) >= 64.0f);
        (*p_1)[i32(3)] = select((*p_1).w, (*p_1).w - 64.0f, _S5);
        if((((_S5 | ((((*p_1).w) == 22.0f)))) & ((((*p_1).y) < -0.27000001072883606f))))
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
    var _S25 : bool;
    if(((*pose_2).translation_0.w) == 0.0f)
    {
        if((_S22.w) == 15.0f)
        {
            s_1.station_1[i32(0)] = (*pose_2).right_0.x;
            if(((_S24.w) < -0.5f))
            {
                _S24[i32(3)] = _S24[i32(3)] - (*pose_2).right_0.y;
            }
        }
        else
        {
            if((_S22.w) == 10.0f)
            {
                _S25 = (all((((_S24.xyz) < vec3<f32>(-0.5f)))));
            }
            else
            {
                _S25 = false;
            }
            if(_S25)
            {
                _S24[i32(3)] = _S24[i32(3)] + (*pose_2).right_0.y;
            }
        }
    }
    s_1.transfer_0 = vec4<f32>(0.0f);
    if(((_S23.w) <= -128.0f))
    {
        var code_0 : u32 = u32(- _S23.w - 128.0f);
        _S23[i32(3)] = f32((code_0 & (u32(255)))) * 0.0099999997764825821f;
        var light_1 : vec3<f32> = vec3<f32>(f32((((code_0 >> (u32(14)))) & (u32(7)))), f32((((code_0 >> (u32(11)))) & (u32(7)))), f32((((code_0 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_1.transfer_0 = vec4<f32>(light_1 * light_1, f32((code_0 >> (u32(17)))) / 127.0f);
    }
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
    var _S39 : bool;
    if((_S34.translation_1.w) == 0.0f)
    {
        if((_S36.w) == 15.0f)
        {
            s_2.station_1[i32(0)] = _S34.right_2.x;
            if(((_S38.w) < -0.5f))
            {
                _S38[i32(3)] = _S38[i32(3)] - _S34.right_2.y;
            }
        }
        else
        {
            if((_S36.w) == 10.0f)
            {
                _S39 = (all((((_S38.xyz) < vec3<f32>(-0.5f)))));
            }
            else
            {
                _S39 = false;
            }
            if(_S39)
            {
                _S38[i32(3)] = _S38[i32(3)] + _S34.right_2.y;
            }
        }
    }
    s_2.transfer_0 = vec4<f32>(0.0f);
    if(((_S37.w) <= -128.0f))
    {
        var code_1 : u32 = u32(- _S37.w - 128.0f);
        _S37[i32(3)] = f32((code_1 & (u32(255)))) * 0.0099999997764825821f;
        var light_2 : vec3<f32> = vec3<f32>(f32((((code_1 >> (u32(14)))) & (u32(7)))), f32((((code_1 >> (u32(11)))) & (u32(7)))), f32((((code_1 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_2.transfer_0 = vec4<f32>(light_2 * light_2, f32((code_1 >> (u32(17)))) / 127.0f);
    }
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

fn aggregateNoise_0( q_0 : vec2<f32>) -> f32
{
    var _S60 : vec2<i32> = vec2<i32>(floor(q_0));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S60.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S60.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var value_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var _S61 : vec2<f32> = smoothstep(vec2<f32>(0.0f), vec2<f32>(1.0f), fract(q_0));
    var _S62 : f32 = _S61.x;
    return mix(mix(value_0.x, value_0.y, _S62), mix(value_0.z, value_0.w, _S62), _S61.y) - 0.5f;
}

fn mineralSurface_0( p_4 : vec3<f32>,  footprint_0 : f32,  rock_0 : bool,  paint_4 : ptr<function, vec3<f32>>,  n_1 : ptr<function, vec3<f32>>,  rough_0 : ptr<function, f32>)
{
    var _S63 : f32 = p_4.x;
    var _S64 : f32 = p_4.y;
    var _S65 : f32 = p_4.z;
    var a_0 : vec2<f32> = vec2<f32>(_S63 + 0.37000000476837158f * _S64, _S65 - 0.8399999737739563f * _S64);
    var b_0 : vec2<f32> = vec2<f32>(_S64 - 0.27000001072883606f * _S63, _S63 + 0.67000001668930054f * _S65);
    var strata_0 : f32 = aggregateNoise_0(b_0 * vec2<f32>(3.2000000476837158f)) + 0.55000001192092896f * aggregateNoise_0(a_0 * vec2<f32>(8.0f));
    var uv_0 : vec2<f32> = a_0 * vec2<f32>(1.0f, 1.2300000190734863f) + vec2<f32>((strata_0 * 0.035000000149011612f));
    var grit_0 : vec2<f32> = vec2<f32>(aggregateNoise_0(uv_0 * vec2<f32>(81.0f)), aggregateNoise_0(b_0 * vec2<f32>(103.0f))) * vec2<f32>((1.0f - smoothstep(0.0030000000260770321f, 0.014000000432133675f, footprint_0)));
    var chips_0 : vec2<f32> = vec2<f32>(0.62999999523162842f) * (vec2<f32>(aggregateNoise_0(uv_0 * vec2<f32>(17.0f)), aggregateNoise_0(b_0 * vec2<f32>(23.0f))) * vec2<f32>((1.0f - smoothstep(0.014000000432133675f, 0.064999997615814209f, footprint_0)))) + vec2<f32>(0.75999999046325684f) * grit_0 + vec2<f32>(0.57999998331069946f) * (vec2<f32>(aggregateNoise_0(a_0 * vec2<f32>(326.0f)), aggregateNoise_0(b_0 * vec2<f32>(452.0f))) * vec2<f32>((1.0f - smoothstep(0.000699999975040555f, 0.0035000001080334187f, footprint_0))));
    var _S66 : f32 = chips_0.x;
    var _S67 : f32 = chips_0.y;
    var change_0 : vec3<f32> = vec3<f32>(_S66, _S67 - _S66 * 0.40000000596046448f, _S67);
    var seam_0 : f32 = (1.0f - smoothstep(0.019999999552965164f, 0.23999999463558197f, abs(sin((_S64 - 0.18999999761581421f * _S63 + 0.12999999523162842f * _S65) * 44.0f + strata_0 * 2.7999999523162842f + _S67 * 0.64999997615814209f)))) * (1.0f - smoothstep(0.0060000000521540642f, 0.039999999105930328f, footprint_0));
    if(rock_0)
    {
        change_0[i32(1)] = change_0[i32(1)] + 0.18999999761581421f * seam_0;
        var _S68 : vec3<f32> = (*paint_4) * vec3<f32>((1.0f - 0.37999999523162842f * seam_0));
        (*paint_4) = _S68;
        (*paint_4) = _S68 + vec3<f32>(0.18999999761581421f, 0.15999999642372131f, 0.11999999731779099f) * vec3<f32>(smoothstep(0.27000001072883606f, 0.55000001192092896f, strata_0 + grit_0.y * 0.36000001430511475f)) * vec3<f32>(saturate((*n_1).y + 0.30000001192092896f));
    }
    var _S69 : vec3<f32> = (*n_1);
    var _S70 : vec3<f32> = change_0 - (*n_1) * vec3<f32>(dot((*n_1), change_0));
    var _S71 : f32;
    if(rock_0)
    {
        _S71 = 0.55000001192092896f;
    }
    else
    {
        _S71 = 0.72000002861022949f;
    }
    (*n_1) = normalize(_S69 + _S70 * vec3<f32>(_S71));
    (*paint_4) = (*paint_4) * vec3<f32>(clamp(0.81999999284744263f + 0.38999998569488525f * strata_0 + 0.8399999737739563f * _S66 + 0.55000001192092896f * _S67, 0.18000000715255737f, 1.6799999475479126f));
    (*rough_0) = clamp((*rough_0) + 0.23000000417232513f * _S67, 0.51999998092651367f, 0.99000000953674316f);
    return;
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
        var _S72 : vec2<f32> = position_0 - vehicles_1[i_0].center_0.xz;
        var _S73 : RoadVehicle_std430_0 = vehicles_1[i_0];
        var _S74 : vec2<f32> = abs(vec2<f32>(dot(_S72, _S73.axle_0.xy), dot(_S72, vec2<f32>(- _S73.axle_0.y, _S73.axle_0.x)))) - _S73.axle_0.zw;
        var _S75 : vec2<f32> = max(_S74 - vec2<f32>(0.0f, 0.31999999284744263f), vec2<f32>(0.0f));
        var _S76 : vec2<f32> = _S74 * vec2<f32>(5.5f, 4.4000000953674316f);
        var sky_2 : f32 = sky_1 * (1.0f - 0.76999998092651367f * exp2(-7.0f * dot(_S75, _S75))) * (1.0f - 0.92000001668930054f * exp2(- dot(_S76, _S76)));
        i_0 = i_0 + u32(1);
        sky_1 = sky_2;
    }
    return sky_1;
}

fn grain_0( q_1 : vec2<f32>) -> f32
{
    var u_0 : vec2<f32> = fract(q_1);
    var u_1 : vec2<f32> = u_0 * u_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * u_0);
    var h_2 : vec4<f32> = fract(vec4<f32>(dot(floor(q_1), vec2<f32>(0.067110002040863037f, 0.0058400002308189869f))) + vec4<f32>(0.0f, 0.067110002040863037f, 0.0058400002308189869f, 0.072949998080730438f));
    var h_3 : vec4<f32> = fract(h_2 * (h_2 + vec4<f32>(19.190000534057617f)) * vec4<f32>(52.981998443603516f));
    var _S77 : f32 = u_1.x;
    return mix(mix(h_3.x, h_3.y, _S77), mix(h_3.z, h_3.w, _S77), u_1.y) - 0.5f;
}

fn visibility_0( p_5 : vec3<f32>,  n_2 : vec3<f32>) -> f32
{
    var _S78 : Transform_std140_0 = frame_0.light_0;
    var _S79 : vec4<f32> = Transform_apply_0(&(_S78), vec4<f32>(p_5 + vec3<f32>(0.018999999389052391f) * n_2, 1.0f));
    var _S80 : vec2<f32> = _S79.xy;
    var _S81 : vec2<f32> = _S80 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S82 : bool;
    if((any((((abs(_S80)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S82 = true;
    }
    else
    {
        _S82 = ((_S79.z) <= 0.0f);
    }
    if(_S82)
    {
        _S82 = true;
    }
    else
    {
        _S82 = ((_S79.z) >= 1.0f);
    }
    if(_S82)
    {
        return 1.0f;
    }
    var _S83 : f32 = _S79.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S81), (_S83), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn normalVariance_0( n_3 : vec3<f32>,  scale_1 : f32,  limit_0 : f32) -> f32
{
    var _S84 : vec3<f32> = dpdx(n_3);
    var _S85 : vec3<f32> = dpdy(n_3);
    return min(limit_0, scale_1 * (dot(_S84, _S84) + dot(_S85, _S85)));
}

fn environmentClear_0( ray_0 : vec3<f32>,  roughness_0 : f32) -> vec3<f32>
{
    var _S86 : f32 = - abs(ray_0.y);
    var _S87 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S86 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S86 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S87 * _S87 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S87)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn seaSky_0( ray_1 : vec3<f32>,  rough_1 : f32,  clear_0 : vec3<f32>) -> vec3<f32>
{
    var _S88 : f32 = ray_1.y;
    if((_S88 <= 0.0099999997764825821f))
    {
        return clear_0;
    }
    var _S89 : f32 = _S88 + 0.14000000059604645f;
    var p_6 : vec2<f32> = ray_1.xz * vec2<f32>(2.7000000476837158f, 6.0f) / vec2<f32>(_S89);
    var _S90 : f32 = max(rough_1 * 0.02199999988079071f, frame_0.motion_0.w) / _S89;
    var p_7 : vec2<f32> = p_6 + vec2<f32>(1.2999999523162842f) * vec2<f32>(aggregateNoise_0(p_6 * vec2<f32>(0.36000001430511475f)), aggregateNoise_0(p_6 * vec2<f32>(0.40999999642372131f) + vec2<f32>(39.0f)));
    if((rough_1 >= 0.47999998927116394f))
    {
        return mix(clear_0, vec3<f32>(0.18999999761581421f, 0.10199999809265137f, 0.15399999916553497f) + vec3<f32>(0.75999999046325684f, 0.31000000238418579f, 0.14000000059604645f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)), vec3<f32>((0.46000000834465027f * smoothstep(0.035000000149011612f, 0.31999999284744263f, _S88) * smoothstep(-0.36000001430511475f, 0.4699999988079071f, aggregateNoise_0(p_7)))));
    }
    var _S91 : vec2<f32> = vec2<f32>(2.2300000190734863f);
    var _S92 : vec2<f32> = vec2<f32>(31.0f);
    var density_0 : f32 = aggregateNoise_0(p_7) + 0.56999999284744263f * aggregateNoise_0(p_7 * _S91 + _S92);
    var _S93 : vec2<f32> = p_7 + frame_0.sun_0.xz * vec2<f32>(0.15999999642372131f);
    var edge_0 : f32 = aggregateNoise_0(_S93) + 0.56999999284744263f * aggregateNoise_0(_S93 * _S91 + _S92) - density_0;
    var q_2 : vec2<f32> = p_7 * vec2<f32>(4.4499998092651367f);
    var i_1 : i32 = i32(0);
    var weight_0 : f32 = 0.31000000238418579f;
    var footprint_1 : f32 = _S90;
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
        var density_2 : f32 = density_1 + weight_0 * aggregateNoise_0(q_2) * (1.0f - smoothstep(0.004999999888241291f, 0.029999999329447746f, footprint_1));
        var _S94 : f32 = q_2.x;
        var _S95 : f32 = q_2.y;
        var _S96 : vec2<f32> = vec2<f32>(_S94 * 0.80000001192092896f - _S95 * 0.60000002384185791f, _S95 * 0.80000001192092896f + _S94 * 0.60000002384185791f) * vec2<f32>(2.119999885559082f);
        var footprint_2 : f32 = footprint_1 * 2.0f;
        var weight_1 : f32 = weight_0 * 0.51999998092651367f;
        var _S97 : i32 = i_1 + i32(1);
        q_2 = _S96;
        i_1 = _S97;
        weight_0 = weight_1;
        footprint_1 = footprint_2;
        density_1 = density_2;
    }
    var _S98 : f32 = rough_1 * 0.40000000596046448f;
    var _S99 : vec3<f32> = vec3<f32>(saturate(0.41999998688697815f - 1.7000000476837158f * edge_0 - 0.51999998092651367f * density_1));
    return mix(clear_0, mix(vec3<f32>(0.064999997615814209f, 0.048999998718500137f, 0.13400000333786011f), vec3<f32>(0.52999997138977051f, 0.2199999988079071f, 0.18000000715255737f), _S99) + vec3<f32>(1.7999999523162842f, 0.68000000715255737f, 0.25999999046325684f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)) * _S99, vec3<f32>((smoothstep(0.004999999888241291f, 0.18999999761581421f, _S88) * smoothstep(0.004999999888241291f - _S98, 0.36000001430511475f + _S98, density_1) * 0.82999998331069946f)));
}

fn submergedField_0( ray_2 : vec3<f32>) -> vec3<f32>
{
    var up_3 : f32 = 0.5f + 0.5f * ray_2.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_3 * up_3 * up_3)));
}

fn environment_0( ray_3 : vec3<f32>,  roughness_1 : f32) -> vec3<f32>
{
    var _S100 : vec3<f32> = environmentClear_0(ray_3, roughness_1);
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        return mix(vec3<f32>(0.045000001788139343f, 0.17000000178813934f, 0.43999999761581421f), vec3<f32>(0.68999999761581421f, 0.86000001430511475f, 1.0399999618530273f), vec3<f32>(exp(-4.5999999046325684f * abs(ray_3.y)))) + vec3<f32>(1.3500000238418579f, 1.0199999809265137f, 0.62000000476837158f) * vec3<f32>(pow(saturate(dot(ray_3, frame_0.sun_0.xyz)), 9.0f)) + vec3<f32>(0.14000000059604645f, 0.10000000149011612f, 0.059999998658895493f) * _S100;
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        return seaSky_0(ray_3, roughness_1, _S100);
    }
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return submergedField_0(ray_3);
    }
    return _S100;
}

fn matter_0( s_4 : Surface_0,  n_4 : vec3<f32>,  v_0 : vec3<f32>,  l_0 : vec3<f32>,  shadow_0 : f32) -> vec3<f32>
{
    var _S101 : f32 = s_4.point_1.w;
    var _S102 : bool = (_S101 > 7.5f);
    var _S103 : f32;
    if(_S102)
    {
        _S103 = saturate(_S101 - 8.0f);
    }
    else
    {
        _S103 = 0.0f;
    }
    var _S104 : f32;
    if(_S102)
    {
        _S104 = 0.0f;
    }
    else
    {
        _S104 = saturate(_S101 - 6.0f);
    }
    var _S105 : f32 = saturate(s_4.paint_0.w);
    var _S106 : f32 = saturate(1.0f - _S104 - _S105 - _S103);
    var _S107 : f32 = s_4.normal_1.w;
    var _S108 : vec3<f32>;
    if(((abs(n_4.z)) < 0.99900001287460327f))
    {
        _S108 = vec3<f32>(0.0f, 0.0f, 1.0f);
    }
    else
    {
        _S108 = vec3<f32>(0.0f, 1.0f, 0.0f);
    }
    var _S109 : vec3<f32> = normalize(cross(n_4, _S108));
    var _S110 : vec3<f32> = cross(_S109, n_4);
    var _S111 : vec3<f32> = normalize(v_0 + l_0);
    var _S112 : f32 = dot(n_4, l_0);
    var _S113 : f32 = saturate(_S112);
    var _S114 : f32 = max(0.0010000000474974513f, dot(n_4, v_0));
    var _S115 : f32 = saturate(dot(n_4, _S111));
    var _S116 : vec2<f32> = mix(vec2<f32>((_S107 * _S107)) * mix(vec2<f32>(1.0f), vec2<f32>(0.51999998092651367f, 1.8500000238418579f), vec2<f32>(_S104)), vec2<f32>(0.054999999701976776f, 0.23000000417232513f) + vec2<f32>(_S107) * vec2<f32>(0.10000000149011612f, 0.31000000238418579f), vec2<f32>(_S103));
    var _S117 : vec2<f32> = sqrt(_S116 * _S116 + vec2<f32>(normalVariance_0(n_4, 0.079999998211860657f, 0.02500000037252903f)));
    var _S118 : f32 = dot(_S111, _S110);
    var _S119 : vec2<f32> = vec2<f32>(_S118, dot(_S111, _S109)) / _S117;
    var _S120 : f32 = max(0.0010000000474974513f, dot(_S119, _S119) + _S115 * _S115);
    var _S121 : f32 = 0.045000001788139343f + 0.95499998331069946f * pow(1.0f - saturate(dot(_S111, v_0)), 5.0f);
    var _S122 : vec3<f32> = s_4.paint_0.xyz;
    var _S123 : f32 = 1.0f - _S114;
    return vec3<f32>(shadow_0) * vec3<f32>(1.6499999761581421f, 1.3200000524520874f, 1.1499999761581421f) * (vec3<f32>((1.0f - _S121)) * _S122 * vec3<f32>(mix(_S113, max(0.0f, _S112 + 0.55000001192092896f) / 2.4024999141693115f, 0.74000000953674316f * _S106)) + vec3<f32>((_S113 * min(5.0f, 3.1400001049041748f * (1.0f / (3.1415929794311523f * _S117.x * _S117.y * _S120 * _S120) * _S121 * 0.5f / max(9.9999997473787516e-05f, _S114 * length(vec3<f32>(_S117 * vec2<f32>(dot(l_0, _S110), dot(l_0, _S109)), _S113)) + _S113 * length(vec3<f32>(_S117 * vec2<f32>(dot(v_0, _S110), dot(v_0, _S109)), _S114)))))))) + environment_0(reflect(- v_0, n_4), _S107) * vec3<f32>((0.039999999105930328f + 0.95999997854232788f * pow(_S123, 5.0f))) * vec3<f32>((0.2199999988079071f + 0.77999997138977051f * _S105)) + sqrt(_S122) * vec3<f32>((0.059999998658895493f + 0.34000000357627869f * _S103 + 0.47999998927116394f * (max(_S103, _S104) * _S123 * _S123 * (1.0f - abs(_S118))) + 0.15999999642372131f * _S106 * (1.0f - _S113))) * vec3<f32>((0.44999998807907104f + 0.55000001192092896f * shadow_0)) + _S122 * vec3<f32>((0.15999999642372131f + 0.23999999463558197f * saturate(n_4.y)));
}

fn panelContact_0( handle_0 : f32,  p_8 : vec2<f32>) -> f32
{
    var base_0 : u32 = u32(round(frame_0.equipmentFinish_0.w)) * u32(12) + u32(round(- handle_0)) - u32(1);
    var _S124 : u32 = u32(contactWords_0[base_0].x);
    var shade_0 : f32 = 0.0f;
    var i_2 : u32 = u32(0);
    loop
    {
        if((i_2 < _S124))
        {
        }
        else
        {
            break;
        }
        var _S125 : u32 = u32(2) * i_2;
        var _S126 : vec4<f32> = contactWords_0[base_0 + u32(1) + _S125];
        var _S127 : vec2<f32> = max(abs(p_8 - _S126.xy) - _S126.zw, vec2<f32>(0.0f));
        var _S128 : f32 = contactWords_0[base_0 + u32(2) + _S125].x;
        var _S129 : f32 = max(shade_0, 0.61000001430511475f * exp2(- dot(_S127, _S127) / max(1.0f, _S128 * _S128 * 0.34999999403953552f)));
        var _S130 : u32 = i_2 + u32(1);
        shade_0 = _S129;
        i_2 = _S130;
    }
    return 1.0f - shade_0;
}

fn deckContact_0( receiver_0 : u32,  p_9 : vec2<f32>,  r_0 : vec3<f32>) -> f32
{
    var _S131 : vec2<f32> = r_0.xz / vec2<f32>(max(0.25f, r_0.y));
    var _S132 : f32 = 1.0f / max(9.9999997473787516e-05f, dot(_S131, _S131));
    var shade_1 : f32 = 0.0f;
    var i_3 : i32 = i32(0);
    loop
    {
        if((i_3 < i32(5)))
        {
        }
        else
        {
            break;
        }
        var _S133 : vec4<f32> = contactWords_0[receiver_0 * u32(12) + u32(i_3)];
        var _S134 : vec2<f32> = p_9 - _S133.xy;
        var _S135 : bool;
        if(((_S133.z) > 0.0f))
        {
            _S135 = (all((((abs(_S134)) < (_S133.zw + vec2<f32>(50.0f))))));
        }
        else
        {
            _S135 = false;
        }
        if(_S135)
        {
            var _S136 : vec2<f32> = _S133.zw;
            var _S137 : vec2<f32> = vec2<f32>(0.0f);
            var _S138 : vec2<f32> = max(abs(_S134) - _S136, _S137);
            var _S139 : vec2<f32> = max(abs(_S134 + vec2<f32>(clamp(- dot(_S134, _S131) * _S132, 4.25f, 10.350000381469727f)) * _S131) - _S136, _S137);
            shade_1 = max(shade_1, 0.20000000298023224f * exp2(- dot(_S138, _S138) / 8.0f) + 0.76999998092651367f * exp2(- dot(_S139, _S139) / 6.0f));
        }
        i_3 = i_3 + i32(1);
    }
    var j_0 : i32 = i32(0);
    loop
    {
        if((j_0 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S140 : vec4<f32> = contactWords_0[receiver_0 * u32(12) + u32(i32(5) + j_0)];
        var _S141 : f32 = max(0.0f, length(p_9 - _S140.xy) - _S140.z);
        var _S142 : f32 = _S140.w;
        if((_S142 > 0.0f))
        {
            shade_1 = max(shade_1, 0.34999999403953552f * exp2(- _S141 * 8.0f / _S142));
        }
        j_0 = j_0 + i32(1);
    }
    return 1.0f - shade_1;
}

fn bankContact_0( receiver_1 : u32,  p_10 : vec2<f32>) -> f32
{
    var shade_2 : f32 = 0.0f;
    var i_4 : i32 = i32(0);
    loop
    {
        if((i_4 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S143 : u32 = receiver_1 * u32(12);
        var _S144 : vec4<f32> = contactWords_0[_S143 + u32(i32(9) + i_4)];
        var _S145 : vec2<f32> = _S144.zw;
        if((all((((abs(_S145)) > vec2<f32>(0.0f))))))
        {
            var _S146 : vec2<f32>;
            if(i_4 == i32(0))
            {
                _S146 = contactWords_0[_S143 + u32(11)].xy;
            }
            else
            {
                _S146 = contactWords_0[_S143 + u32(11)].zw;
            }
            var _S147 : vec2<f32> = p_10 - _S144.xy;
            var _S148 : vec2<f32> = vec2<f32>(0.0f);
            var _S149 : vec2<f32> = max(abs(_S147 - clamp(round(_S147 / _S145), _S148, vec2<f32>(3.0f)) * _S145) - _S146, _S148);
            shade_2 = max(shade_2, 0.4699999988079071f * exp2(- dot(_S149, _S149) / 26.0f));
        }
        i_4 = i_4 + i32(1);
    }
    return 1.0f - shade_2;
}

struct LightPlane_0
{
     centre_0 : vec3<f32>,
     axis_0 : vec3<f32>,
     right_4 : vec3<f32>,
     up_4 : vec3<f32>,
};

fn LightPlane_x24init_0( centre_1 : vec3<f32>,  axis_1 : vec3<f32>,  right_5 : vec3<f32>,  up_5 : vec3<f32>) -> LightPlane_0
{
    var _S150 : LightPlane_0;
    _S150.centre_0 = centre_1;
    _S150.axis_0 = axis_1;
    _S150.right_4 = right_5;
    _S150.up_4 = up_5;
    return _S150;
}

struct Panel_0
{
     centre_2 : vec3<f32>,
     size_0 : vec2<f32>,
     studio_0 : vec3<f32>,
     club_0 : vec3<f32>,
};

fn panelPlane_0( light_3 : Panel_0,  zSign_0 : f32) -> LightPlane_0
{
    var _S151 : vec3<f32> = light_3.centre_2 * vec3<f32>(1.0f, 1.0f, zSign_0);
    var _S152 : vec3<f32> = normalize(_S151 - vec3<f32>(0.0f, 99.0f, 8.0f * zSign_0));
    var _S153 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S152));
    return LightPlane_x24init_0(_S151, _S152, _S153, cross(_S152, _S153));
}

fn panelFlux_0( light_4 : Panel_0,  club_1 : f32) -> vec3<f32>
{
    return mix(light_4.studio_0, light_4.club_0, vec3<f32>(club_1));
}

fn fittedPanel_0( p_11 : vec3<f32>,  r_1 : vec3<f32>,  light_5 : Panel_0,  blur_0 : f32,  club_2 : f32) -> vec3<f32>
{
    var _S154 : LightPlane_0 = panelPlane_0(light_5, -1.0f);
    var _S155 : f32 = dot(_S154.centre_0 - p_11, _S154.axis_0) / max(0.0099999997764825821f, dot(r_1, _S154.axis_0));
    var _S156 : vec3<f32> = p_11 + r_1 * vec3<f32>(_S155) - _S154.centre_0;
    var _S157 : f32 = max(1.0f, blur_0 * _S155);
    var _S158 : vec2<f32> = vec2<f32>(1.0f) - smoothstep(vec2<f32>(- _S157), vec2<f32>(_S157), abs(vec2<f32>(dot(_S156, _S154.right_4), dot(_S156, _S154.up_4))) - vec2<f32>(0.5f) * light_5.size_0);
    var _S159 : f32 = _S158.x * _S158.y * saturate(_S155 * 0.0099999997764825821f);
    if(club_2 == 0.0f)
    {
        return vec3<f32>(_S159);
    }
    return vec3<f32>(_S159) * (panelFlux_0(light_5, club_2) / light_5.studio_0);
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
    var q_3 : vec3<f32> = fract(p_12.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_4 : vec3<f32> = q_3 + vec3<f32>(dot(q_3, q_3.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_4.x + q_4.y) * q_4.z);
}

fn noise2_0( p_13 : vec2<f32>) -> f32
{
    var i_5 : vec2<f32> = floor(p_13);
    var f_0 : vec2<f32> = fract(p_13);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S160 : f32 = f_1.x;
    return mix(mix(hash2_0(i_5), hash2_0(i_5 + vec2<f32>(1.0f, 0.0f)), _S160), mix(hash2_0(i_5 + vec2<f32>(0.0f, 1.0f)), hash2_0(i_5 + vec2<f32>(1.0f)), _S160), f_1.y);
}

fn walnut_0( p_14 : vec3<f32>) -> vec4<f32>
{
    var _S161 : f32 = p_14.y;
    var x_2 : f32 = p_14.x + _S161 * 0.34999999403953552f;
    var z_1 : f32 = p_14.z + _S161 * 0.75999999046325684f;
    var r_2 : f32 = length(vec2<f32>(x_2 * 0.065999999642372131f, z_1 - 119.0f + (noise2_0(vec2<f32>(x_2 * 0.0080000003799796104f, z_1 * 0.017999999225139618f)) * 15.0f + noise2_0(vec2<f32>(x_2 * 0.024000000208616257f, z_1 * 0.05000000074505806f)) * 2.4000000953674316f)));
    var phase_0 : f32 = r_2 * 3.25f + noise2_0(vec2<f32>(x_2 * 0.05000000074505806f, z_1 * 0.25f)) * 1.2999999523162842f;
    var ring_0 : f32 = 0.5f + 0.5f * cos(phase_0) * (1.0f - smoothstep(1.2000000476837158f, 4.5f, (fwidth((phase_0)))));
    var t_1 : f32 = saturate(0.23000000417232513f + 0.4699999988079071f * noise2_0(vec2<f32>(x_2 * 0.013000000268220901f, r_2 * 0.27500000596046448f)) + 0.2199999988079071f * ring_0 - 0.18000000715255737f * pow(ring_0, 9.0f) + 0.20000000298023224f * (noise2_0(vec2<f32>(x_2 * 0.079999998211860657f, r_2 * 3.0999999046325684f)) - 0.5f));
    return vec4<f32>(mix(vec3<f32>(0.048999998718500137f, 0.012000000104308128f, 0.0060000000521540642f), vec3<f32>(0.54000002145767212f, 0.21600000560283661f, 0.061000000685453415f), vec3<f32>((t_1 * t_1))), 0.49000000953674316f - 0.2199999988079071f * t_1);
}

fn surface_1( localMM_0 : vec3<f32>,  base_1 : vec3<f32>,  weights_0 : vec2<f32>) -> vec4<f32>
{
    var grain_1 : vec4<f32> = walnut_0(localMM_0);
    var _S162 : f32 = max(base_1.x, max(base_1.y, base_1.z));
    var wood_0 : vec4<f32>;
    if((_S162 < 0.0060000000521540642f))
    {
        wood_0 = vec4<f32>(0.008999999612569809f, 0.0030000000260770321f, 0.0010000000474974513f, 0.60000002384185791f);
    }
    else
    {
        if((_S162 < 0.013000000268220901f))
        {
            wood_0 = grain_1 * vec4<f32>(0.25f, 0.2800000011920929f, 0.31000000238418579f, 1.0f);
        }
        else
        {
            if((_S162 < 0.05000000074505806f))
            {
                wood_0 = grain_1;
            }
            else
            {
                if((_S162 < 0.56000000238418579f))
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
    var _S163 : vec3<f32>;
    if((_S162 > 0.56000000238418579f))
    {
        _S163 = vec3<f32>(0.039999999105930328f, 0.72000002861022949f, 0.93999999761581421f);
    }
    else
    {
        _S163 = vec3<f32>(0.0020000000949949026f, 0.004999999888241291f, 0.017999999225139618f);
    }
    return mix(vec4<f32>(base_1, 0.5f), mix(wood_0, vec4<f32>(_S163, 0.41999998688697815f), vec4<f32>(weights_0.y)), vec4<f32>(weights_0.x));
}

fn diffuserEdge_0( uv_1 : vec2<f32>,  inner_0 : f32,  outer_0 : f32) -> f32
{
    return smoothstep(inner_0, outer_0, max(uv_1.x, uv_1.y));
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S164 : Reflectance_0;
    _S164.f0_0 = f0_1;
    _S164.diffuse_0 = diffuse_1;
    return _S164;
}

fn metallicWorkflow_0( base_2 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_2, vec3<f32>(metal_0)), base_2 * vec3<f32>((1.0f - metal_0)));
}

fn equipment_0( s_5 : Surface_0,  r_3 : vec3<f32>,  shadow_1 : f32,  response_0 : ptr<function, vec4<f32>>) -> vec3<f32>
{
    (*response_0) = vec4<f32>(0.0f, 0.0f, 0.0f, 0.11999999731779099f);
    var _S165 : f32 = s_5.point_1.w;
    var _S166 : f32 = 0.80000001192092896f + 0.20000000298023224f * shadow_1;
    var layer_0 : vec4<f32>;
    var occlusion_0 : f32;
    if((_S165 > 14.5f))
    {
        var _S167 : vec3<f32> = s_5.paint_0.xyz;
        var _S168 : f32 = s_5.paint_0.w;
        var _S169 : u32 = u32(round(s_5.station_1.x));
        if((_S168 < -0.5f))
        {
            occlusion_0 = panelContact_0(_S168, _S167.xz);
        }
        else
        {
            if((_S168 < 0.5f))
            {
                occlusion_0 = deckContact_0(_S169, _S167.xz, r_3);
            }
            else
            {
                if((_S168 < 1.5f))
                {
                    occlusion_0 = bankContact_0(_S169, _S167.xz);
                }
                else
                {
                    occlusion_0 = 1.0f;
                }
            }
        }
        var _S170 : vec3<f32>;
        if((_S168 > 1.5f))
        {
            var _S171 : f32 = saturate(s_5.normal_1.y);
            if((_S168 > 3.5f))
            {
                _S170 = vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.43999999761581421f);
            }
            else
            {
                if((_S168 > 2.5f))
                {
                    _S170 = vec3<f32>(0.020999999716877937f, 0.02199999988079071f, 0.024000000208616257f);
                }
                else
                {
                    _S170 = vec3<f32>(0.15000000596046448f, 0.15000000596046448f, 0.16300000250339508f);
                }
            }
            (*response_0) = vec4<f32>(_S170 * vec3<f32>(occlusion_0), 0.12999999523162842f);
            var _S172 : f32 = frame_0.equipmentFinish_0.z;
            var _S173 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
            var _S174 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
            var _S175 : Panel_0 = Panel_0( _S173, _S174, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
            return vec3<f32>((_S166 * occlusion_0 * (0.2800000011920929f + 0.72000002861022949f * _S171))) * (_S170 + vec3<f32>(0.14000000059604645f) * fittedPanel_0(_S167, r_3, _S175, 0.54000002145767212f, _S172));
        }
        var _S176 : f32 = f32(((cellHash_0(vec2<i32>(i32(floor(_S167.z * 4.0f)), i32(0)))) >> (u32(8)))) / 1.6777216e+07f;
        var _S177 : f32 = smoothstep(0.079999998211860657f, 0.34999999403953552f, s_5.clip_0.w * 0.0010000000474974513f / frame_0.motion_0.w);
        var _S178 : vec2<f32> = frame_0.equipmentFinish_0.xy;
        var _S179 : f32 = _S178.x;
        var _S180 : f32 = _S178.y;
        var _S181 : f32 = max(_S179, _S180);
        var _S182 : bool = (_S168 > 0.5f);
        if(_S182)
        {
            _S170 = vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f);
        }
        else
        {
            _S170 = vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f);
        }
        var _S183 : vec4<f32> = vec4<f32>(_S170, 0.5f);
        var _S184 : bool = (_S181 > 0.0f);
        if(_S184)
        {
            layer_0 = surface_1(_S167, _S170, vec2<f32>(_S181, _S180));
        }
        else
        {
            layer_0 = _S183;
        }
        var _S185 : f32 = mix(0.8399999737739563f * s_5.normal_1.w + 0.054999999701976776f * (_S176 - 0.5f) * _S177, layer_0.w, _S179);
        var _S186 : vec3<f32> = layer_0.xyz;
        (*response_0) = vec4<f32>(_S186 * vec3<f32>(occlusion_0), max(0.035000000149011612f, _S185 * 0.20000000298023224f));
        var _S187 : f32 = frame_0.equipmentFinish_0.z;
        var _S188 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S189 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S190 : Panel_0 = Panel_0( _S188, _S189, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S191 : vec3<f32> = fittedPanel_0(_S167, r_3, _S190, _S185, _S187);
        var _S192 : f32 = frame_0.equipmentFinish_0.z;
        var _S193 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S194 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S195 : Panel_0 = Panel_0( _S193, _S194, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S196 : vec3<f32> = fittedPanel_0(_S167, r_3, _S195, _S185, _S192);
        var _S197 : f32 = frame_0.equipmentFinish_0.z;
        var _S198 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S199 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S200 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S201 : Panel_0 = Panel_0( _S198, _S199, _S200, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S202 : vec3<f32> = fittedPanel_0(_S167, r_3, _S201, _S185, _S197);
        var _S203 : f32 = frame_0.equipmentFinish_0.z;
        var _S204 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S205 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S206 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S207 : Panel_0 = Panel_0( _S204, _S205, _S206, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S208 : vec3<f32> = fittedPanel_0(_S167, r_3, _S207, _S185, _S203);
        if(_S184)
        {
            if(_S182)
            {
                _S170 = vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S191 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S196 + vec3<f32>(0.47999998927116394f) * _S202 + vec3<f32>(0.090000003576278687f) * _S208;
            }
            else
            {
                _S170 = vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S191 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S196 + vec3<f32>(0.9100000262260437f) * _S202 + vec3<f32>(0.10999999940395355f) * _S208;
            }
            var _S209 : vec3<f32> = vec3<f32>(1.0f);
            return vec3<f32>((_S166 * occlusion_0)) * (_S186 + _S170 * mix(_S209, vec3<f32>(0.37000000476837158f, 0.27000001072883606f, 0.18000000715255737f), vec3<f32>(_S179)) * mix(_S209, vec3<f32>(0.11999999731779099f, 0.75f, 1.0f), vec3<f32>(_S180)));
        }
        if(_S182)
        {
            return vec3<f32>((_S166 * occlusion_0)) * (vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f) + vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S191 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S196 + vec3<f32>(0.47999998927116394f) * _S202 + vec3<f32>(0.090000003576278687f) * _S208);
        }
        return vec3<f32>((_S166 * occlusion_0)) * (vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f) + vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S191 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S196 + vec3<f32>(0.9100000262260437f) * _S202 + vec3<f32>(0.10999999940395355f) * _S208);
    }
    var _S210 : bool = (_S165 > 13.5f);
    var _S211 : bool;
    if(_S210)
    {
        _S211 = true;
    }
    else
    {
        if((_S165 > 11.5f))
        {
            _S211 = (_S165 < 12.5f);
        }
        else
        {
            _S211 = false;
        }
    }
    if(_S211)
    {
        var _S212 : vec2<f32> = abs(s_5.paint_0.xy * vec2<f32>(2.0f) - vec2<f32>(1.0f));
        var _S213 : f32 = 1.0f - diffuserEdge_0(_S212, 0.60000002384185791f, 1.0f);
        var _S214 : f32 = saturate(s_5.normal_1.y);
        if(_S210)
        {
            var _S215 : f32 = exp(-2.0f * dot(_S212, _S212));
            var _S216 : vec3<f32> = vec3<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S214));
            (*response_0) = vec4<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f, 0.14000000059604645f);
            return _S216 + vec3<f32>(0.054000001400709152f, 0.075000002980232239f, 0.2800000011920929f) * vec3<f32>(s_5.paint_0.w) * vec3<f32>((0.5f + 0.20999999344348907f * _S213 + 0.28999999165534973f * _S215));
        }
        var _S217 : vec3<f32> = vec3<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S214));
        (*response_0) = vec4<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f, 0.15999999642372131f);
        return _S217 + vec3<f32>(0.55000001192092896f, 0.15999999642372131f, 0.070000000298023224f) * vec3<f32>(s_5.paint_0.w) * vec3<f32>((0.51999998092651367f + 0.47999998927116394f * _S213));
    }
    if((_S165 > 12.5f))
    {
        var _S218 : vec3<f32> = s_5.paint_0.xyz * vec3<f32>(0.56999999284744263f) + vec3<f32>(0.045000001788139343f);
        (*response_0) = vec4<f32>(_S218, 0.11999999731779099f);
        return vec3<f32>(_S166) * _S218 + vec3<f32>(0.85000002384185791f, 0.46000000834465027f, 0.052000001072883606f) * vec3<f32>(s_5.paint_0.w);
    }
    var _S219 : f32 = saturate(_S165 - 10.0f);
    if((_S165 > 11.0f))
    {
        var _S220 : f32 = s_5.paint_0.x;
        var _S221 : f32 = r_3.y;
        if((_S221 < 0.0f))
        {
            occlusion_0 = 177.80000305175781f - s_5.paint_0.y;
        }
        else
        {
            occlusion_0 = s_5.paint_0.y;
        }
        var _S222 : vec3<f32> = vec3<f32>(_S220, occlusion_0, s_5.paint_0.z);
        var _S223 : vec3<f32> = vec3<f32>(r_3.x, abs(_S221), r_3.z);
        var _S224 : f32 = frame_0.equipmentFinish_0.z;
        var _S225 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S226 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S227 : Panel_0 = Panel_0( _S225, _S226, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S228 : vec3<f32> = fittedPanel_0(_S222, _S223, _S227, 0.23999999463558197f, _S224);
        var _S229 : f32 = frame_0.equipmentFinish_0.z;
        var _S230 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S231 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S232 : Panel_0 = Panel_0( _S230, _S231, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S233 : vec3<f32> = fittedPanel_0(_S222, _S223, _S232, 0.2199999988079071f, _S229);
        var _S234 : f32 = frame_0.equipmentFinish_0.z;
        var _S235 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S236 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S237 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S238 : Panel_0 = Panel_0( _S235, _S236, _S237, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S239 : vec3<f32> = fittedPanel_0(_S222, _S223, _S238, 0.18999999761581421f, _S234);
        var _S240 : f32 = frame_0.equipmentFinish_0.z;
        var _S241 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S242 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S243 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S244 : Panel_0 = Panel_0( _S241, _S242, _S243, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S245 : f32 = mix(0.34000000357627869f, 1.0f, smoothstep(-0.11999999731779099f, 0.11999999731779099f, _S221));
        var _S246 : vec3<f32> = vec3<f32>(1.7999999523162842f, 1.6399999856948853f, 1.3600000143051147f) * _S228 + vec3<f32>(2.2999999523162842f, 2.7000000476837158f, 3.0999999046325684f) * _S233 + vec3<f32>(1.6499999761581421f) * _S239 + vec3<f32>(0.80000001192092896f) * fittedPanel_0(_S222, _S223, _S244, 0.25999999046325684f, _S240);
        (*response_0) = vec4<f32>(0.059999998658895493f, 0.061000000685453415f, 0.063000001013278961f, 0.045000001788139343f);
        return vec3<f32>(_S166) * vec3<f32>(0.57099997997283936f, 0.58399999141693115f, 0.59700000286102295f) * (vec3<f32>(0.10499999672174454f) + vec3<f32>(_S245) * _S246);
    }
    var _S247 : f32 = s_5.normal_1.w;
    var _S248 : f32 = 0.10499999672174454f + pow(saturate(dot(r_3, normalize(vec3<f32>(-0.60000002384185791f, 0.80000001192092896f, -0.30000001192092896f)))), 10.0f) + 1.3999999761581421f * pow(saturate(dot(r_3, normalize(vec3<f32>(0.64999997615814209f, 0.5f, 0.89999997615814209f)))), 18.0f) + 0.60000002384185791f * pow(saturate(dot(r_3, normalize(vec3<f32>(0.60000002384185791f, 0.60000002384185791f, -0.89999997615814209f)))), 14.0f) + 1.7999999523162842f * pow(abs(dot(r_3, normalize(vec3<f32>(0.87000000476837158f, 0.0f, 0.5f)))), 10.0f / _S247);
    if((all((((s_5.paint_0.xyz) < vec3<f32>(-0.5f))))))
    {
        layer_0 = contactWords_0[u32(round(frame_0.equipmentFinish_0.w)) * u32(12) + u32(round(s_5.paint_0.w))];
    }
    else
    {
        layer_0 = s_5.paint_0;
    }
    var _S249 : vec3<f32> = layer_0.xyz;
    var _S250 : Reflectance_0 = metallicWorkflow_0(_S249, _S219);
    var _S251 : vec3<f32> = _S250.diffuse_0 * vec3<f32>((0.31999999284744263f + 0.62000000476837158f * saturate(s_5.normal_1.y)));
    (*response_0) = vec4<f32>(_S250.diffuse_0, max(0.039999999105930328f, _S247 * 0.23000000417232513f));
    return vec3<f32>(_S166) * (_S251 + _S250.f0_0 * vec3<f32>(_S248)) + _S249 * vec3<f32>(layer_0.w);
}

fn lightStrips_0( p_15 : vec3<f32>,  n_5 : vec3<f32>,  r_4 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_1 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S252 : vec3<f32> = vec3<f32>(0.0f);
    var i_6 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S252;
    loop
    {
        if((i_6 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S253 : StripLight_std430_0 = strips_1[i_6];
        var _S254 : bool;
        if(generalOnly_0)
        {
            _S254 = (_S253.radiance_0.w) == 0.0f;
        }
        else
        {
            _S254 = false;
        }
        if(_S254)
        {
            i_6 = i_6 + u32(1);
            continue;
        }
        var _S255 : vec3<f32> = _S253.center_1.xyz - p_15;
        var _S256 : f32 = max(dot(_S255, _S255), 0.0099999997764825821f);
        var _S257 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S256);
        var _S258 : bool;
        if((_S257 <= 0.0f))
        {
            _S258 = true;
        }
        else
        {
            _S258 = ((_S255.y) <= 0.0f);
        }
        if(_S258)
        {
            i_6 = i_6 + u32(1);
            continue;
        }
        var _S259 : f32 = _S253.center_1.w;
        var _S260 : f32 = _S253.across_0.w;
        var _S261 : vec2<f32> = vec2<f32>(_S259, _S260);
        var _S262 : f32 = _S255.y;
        var light_6 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_5, _S255) * _S262 / _S256) * (4.0f * _S259 * _S260 / _S256) * 0.31830999255180359f));
        var _S263 : f32 = r_4.y;
        var light_7 : vec3<f32>;
        if((_S263 > 0.10000000149011612f))
        {
            var _S264 : f32 = _S262 / _S263;
            var _S265 : vec3<f32> = r_4 * vec3<f32>(_S264) - _S255;
            var _S266 : vec3<f32> = _S253.across_0.xyz;
            var _S267 : vec2<f32> = vec2<f32>(dot(_S265, _S266), dot(_S265, cross(_S266, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S268 : f32 = max(0.035000000149011612f, _S264 * blur_1);
            var _S269 : vec2<f32> = vec2<f32>(- _S268);
            var _S270 : vec2<f32> = vec2<f32>(_S268);
            var _S271 : vec2<f32> = smoothstep(_S269, _S270, _S267 + _S261) - smoothstep(_S269, _S270, _S267 - _S261);
            light_7 = light_6 + vec3<f32>((fresnel_0 * _S271.x * _S271.y));
        }
        else
        {
            light_7 = light_6;
        }
        sum_0 = sum_0 + light_7 * _S253.radiance_0.xyz * vec3<f32>(_S257);
        i_6 = i_6 + u32(1);
    }
    return sum_0;
}

fn ringLight_0( p_16 : vec3<f32>,  n_6 : vec3<f32>) -> vec3<f32>
{
    var i_7 : i32 = i32(0);
    var energy_0 : f32 = 0.0f;
    loop
    {
        if((i_7 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S272 : vec4<f32> = frame_0.rings_0[i_7];
        var _S273 : f32 = frame_0.rings_0[i_7].w;
        if((_S273 <= 0.0f))
        {
            break;
        }
        var _S274 : f32 = length(p_16.xz - _S272.xy) - _S272.z;
        var energy_1 : f32 = energy_0 + _S273 * (1.7000000476837158f * exp2(-900.0f * _S274 * _S274) + 0.23999999463558197f * exp2(-42.0f * _S274 * _S274));
        i_7 = i_7 + i32(1);
        energy_0 = energy_1;
    }
    return vec3<f32>(0.15000000596046448f, 0.86000001430511475f, 1.0f) * vec3<f32>(energy_0) * vec3<f32>((0.31999999284744263f + 0.68000000715255737f * abs(n_6.y)));
}

fn fresnelResponse_0( material_0 : Reflectance_0,  weights_1 : vec2<f32>) -> vec3<f32>
{
    return material_0.f0_0 * vec3<f32>(weights_1.x) + (vec3<f32>(1.0f) - material_0.f0_0) * vec3<f32>(weights_1.y);
}

fn reflectedRay_0( material_1 : Reflectance_0,  cosine_0 : f32) -> vec3<f32>
{
    return fresnelResponse_0(material_1, vec2<f32>(1.0f, pow(1.0f - cosine_0, 5.0f)));
}

fn skyline_0( ray_4 : vec3<f32>,  blur_2 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_4, blur_2);
    var _S275 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S275 = true;
    }
    else
    {
        _S275 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S275)
    {
        _S275 = true;
    }
    else
    {
        _S275 = ((ray_4.y) > 0.31999999284744263f);
    }
    if(_S275)
    {
        _S275 = true;
    }
    else
    {
        _S275 = ((ray_4.y) < -0.090000003576278687f);
    }
    if(_S275)
    {
        return color_0;
    }
    var _S276 : f32 = atan2(ray_4.x, ray_4.z);
    var _S277 : f32 = exp(-4.0f * length(ray_4 - frame_0.sun_0.xyz));
    var _S278 : f32 = frame_0.motion_0.w + 0.18000000715255737f * blur_2;
    var _S279 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S276 + 0.64999997615814209f * sin(8.0f * _S276))) + 0.028000000864267349f * abs(sin(17.0f * _S276))) - 0.017999999225139618f * abs(sin(69.0f * _S276 + 0.89999997615814209f * sin(31.0f * _S276))) - 0.008999999612569809f * abs(sin(180.0f * _S276 + 1.3999999761581421f * sin(113.0f * _S276)));
    var _S280 : f32 = ray_4.y;
    var _S281 : f32 = max(0.0f, _S279 - _S280);
    var _S282 : f32 = 31.0f * _S280;
    var _S283 : f32 = _S276 + _S281 * (0.37999999523162842f * sin(9.0f * _S276) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S276 + _S282);
    const _S284 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S285 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S286 : f32 = 0.31999999284744263f * _S277;
    var _S287 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S280);
    var _S288 : f32 = _S276 + 1.7359999418258667f;
    var _S289 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S288 + 0.64999997615814209f * sin(8.0f * _S288))) + 0.028000000864267349f * abs(sin(17.0f * _S288))) - 0.017999999225139618f * abs(sin(69.0f * _S288 + 0.89999997615814209f * sin(31.0f * _S288))) - 0.008999999612569809f * abs(sin(180.0f * _S288 + 1.3999999761581421f * sin(113.0f * _S288)));
    var _S290 : f32 = max(0.0f, _S289 - _S280);
    var _S291 : f32 = _S288 + _S290 * (0.37999999523162842f * sin(9.0f * _S288) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S288 + _S282);
    return mix(mix(color_0, mix(_S284, _S285, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S283 + 0.64999997615814209f * sin(83.0f * _S283)) + 0.49000000953674316f * sin(138.0f * _S283 - 62.0f * _S281) + 0.20999999344348907f * sin(351.0f * _S283 + 93.0f * _S281)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S286 + 1.9500000476837158f * _S281)) * (1.0f - smoothstep(_S279 - _S278, _S279 + _S278, _S280)) * _S287))), mix(_S284, _S285, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S291 + 0.64999997615814209f * sin(83.0f * _S291)) + 0.49000000953674316f * sin(138.0f * _S291 - 62.0f * _S290) + 0.20999999344348907f * sin(351.0f * _S291 + 93.0f * _S290)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S286 + 1.9500000476837158f * _S290)) * (1.0f - smoothstep(_S289 - _S278, _S289 + _S278, _S280)) * _S287)));
}

fn shadeMaterial_0( s_6 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>) -> vec3<f32>
{
    var _S292 : vec3<f32> = s_6.point_1.xyz;
    var _S293 : vec3<f32> = eye_1 - _S292;
    var _S294 : vec3<f32> = normalize(_S293);
    var _S295 : vec3<f32> = frame_0.sun_0.xyz;
    var _S296 : vec3<f32> = normalize(s_6.normal_1.xyz);
    var n_7 : vec3<f32> = _S296;
    if(((dot(_S296, _S294)) < 0.0f))
    {
        n_7 = - n_7;
    }
    var _S297 : f32 = s_6.point_1.w;
    var _S298 : f32 = s_6.normal_1.w;
    var rough_2 : f32 = clamp(_S298, 0.11999999731779099f, 1.0f);
    var paint_5 : vec3<f32> = s_6.paint_0.xyz;
    var _S299 : f32 = 1.0f - s_6.transfer_0.w;
    if(((abs(_S297 - 24.5f)) < 0.75f))
    {
        mineralSurface_0(_S292, frame_0.motion_0.w / max(9.9999997473787516e-06f, s_6.clip_0.w * max(0.15000000596046448f, dot(n_7, _S294))), (_S297 > 24.5f), &(paint_5), &(n_7), &(rough_2));
    }
    var _S300 : bool;
    if(((abs(_S297 + 4.5f)) < 0.75f))
    {
        _S300 = ((abs(s_6.station_1.x)) < 4.5f);
    }
    else
    {
        _S300 = false;
    }
    var _S301 : vec2<f32>;
    var access_0 : f32;
    var grit_1 : f32;
    if(_S300)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S301 = _S292.xz;
            }
            else
            {
                _S301 = s_6.station_1;
            }
            access_0 = roadSky_0(_S301);
        }
        else
        {
            access_0 = _S299;
        }
        var _S302 : f32 = s_6.station_1.x;
        var _S303 : vec2<f32> = vec2<f32>(_S302, s_6.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S304 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S304 < 0.02199999988079071f))
        {
            grit_1 = aggregateNoise_0(_S303 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S304));
        }
        else
        {
            grit_1 = 0.0f;
        }
        var _S305 : f32 = abs(_S302);
        var _S306 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S305 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S307 : f32 = grit_1 + 0.62000000476837158f * aggregateNoise_0(_S303 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S303 * vec2<f32>(5.0f, 2.0f));
        var _S308 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_2) * (1.0f - smoothstep(4.0f, 4.5f, _S305));
        paint_5 = paint_5 * vec3<f32>((1.0f + _S308 * (0.47999998927116394f * _S307 - 0.14000000059604645f * _S306)));
        rough_2 = clamp(rough_2 + _S308 * (0.25f * _S307 - 0.20999999344348907f * _S306), 0.11999999731779099f, 1.0f);
    }
    else
    {
        access_0 = _S299;
    }
    if(((abs(_S297 + 4.0f)) < 0.5f))
    {
        _S300 = ((abs(s_6.station_1.x)) > 5.625f);
    }
    else
    {
        _S300 = false;
    }
    if(_S300)
    {
        var z_2 : f32 = s_6.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_6.station_1.x);
        var _S309 : f32 = _S292.y;
        var layer_1 : f32 = _S309 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_2 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_2 - 2.0f * across_1);
        var uv_2 : vec2<f32> = vec2<f32>(z_2 + 0.40000000596046448f * across_1, _S309 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_2 * vec2<f32>(4.3000001907348633f));
        var phase_1 : f32 = layer_1 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S293));
        var shelf_0 : f32 = sin(phase_1 + 0.34000000357627869f * sin(phase_1 * 2.0f));
        var seam_1 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_2 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_1 * 3.7000000476837158f + sin(5.0f * z_2)) * detail_1;
        var exposed_0 : f32 = smoothstep(5.625f, 6.375f, across_1) * (1.0f - saturate(s_6.paint_0.w * 2.0f));
        var _S310 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S311 : f32 = _S310 * _S298;
        var _S312 : f32 = 1.0f - 0.88999998569488525f * _S311;
        var _S313 : f32 = aggregateNoise_0(uv_2 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S314 : f32 = 0.37999999523162842f * _S313;
        var _S315 : vec3<f32> = vec3<f32>(exposed_0);
        paint_5 = mix(paint_5, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_1 * 5.0f + _S313 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * n_7.y + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S314))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, n_7.y + _S314 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S311) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S309 + 1.6000000238418579f * _S313)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_1)), _S315);
        rough_2 = mix(mix(rough_2, 0.72000002861022949f, _S310), 0.62000000476837158f + 0.20000000298023224f * seam_1 + 0.2800000011920929f * chip_0, exposed_0);
        n_7 = normalize(n_7 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_7 * vec3<f32>(n_7.y)) * _S315 * vec3<f32>((0.12999999523162842f * cos(phase_1) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        access_0 = _S312;
    }
    var _S316 : f32 = visibility_0(_S292, n_7);
    if((_S297 > 5.5f))
    {
        _S300 = (_S297 < 9.5f);
    }
    else
    {
        _S300 = false;
    }
    if(_S300)
    {
        return matter_0(s_6, n_7, _S294, _S295, _S316);
    }
    if((_S297 > 9.5f))
    {
        _S300 = (_S297 < 15.5f);
    }
    else
    {
        _S300 = false;
    }
    var base_3 : vec3<f32>;
    if(_S300)
    {
        var _S317 : vec3<f32> = - _S294;
        var response_1 : vec4<f32>;
        var base_4 : vec3<f32> = equipment_0(s_6, reflect(_S317, n_7), _S316, &(response_1));
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_3 = base_4 + lightStrips_0(_S292, n_7, reflect(_S317, n_7), response_1.xyz, 0.039999999105930328f, response_1.w, true);
        }
        else
        {
            base_3 = base_4;
        }
        if(((frame_0.rings_0[i32(0)].w) > 0.0f))
        {
            return base_3 + ringLight_0(_S292, n_7);
        }
        return base_3;
    }
    if(((abs(_S297 - 23.0f)) < 0.5f))
    {
        return paint_5 * (vec3<f32>(s_6.paint_0.w) * frame_0.skyLight_0.xyz + vec3<f32>((_S316 * saturate(dot(n_7, _S295)))) * frame_0.directLight_0.xyz);
    }
    var _S318 : bool = ((abs(_S297 - 20.0f)) < 0.5f);
    var _S319 : bool = ((abs(_S297 - 21.0f)) < 0.5f);
    if(_S318)
    {
        _S300 = ((s_6.paint_0.w) < -0.5f);
    }
    else
    {
        _S300 = false;
    }
    var _S320 : f32 = s_6.paint_0.w;
    var _S321 : i32;
    if((_S320 < -1.5f))
    {
        _S321 = i32(1);
    }
    else
    {
        _S321 = i32(0);
    }
    var _S322 : vec4<f32>;
    if(_S300)
    {
        _S322 = frame_0.surface_0[_S321];
    }
    else
    {
        _S322 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S300)
    {
        _S301 = frame_0.detail_0[_S321].xy;
    }
    else
    {
        _S301 = vec2<f32>(0.0f, 1.0f);
    }
    if(((abs(_S297 - 3.0f)) < 0.5f))
    {
        grit_1 = 0.81999999284744263f;
    }
    else
    {
        if(_S318)
        {
            grit_1 = _S322.y;
        }
        else
        {
            grit_1 = 0.0f;
        }
    }
    var _S323 : bool = ((abs(_S297 - 2.0f)) < 0.5f);
    var _S324 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S316)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(saturate(n_7.y * 0.68999999761581421f + 0.31000000238418579f)));
    var _S325 : f32 = saturate(dot(n_7, _S295));
    var _S326 : f32 = saturate(dot(n_7, _S294));
    var _S327 : vec3<f32> = normalize(_S294 + _S295);
    var _S328 : bool;
    if(_S318)
    {
        var _S329 : f32 = _S326 * _S326;
        paint_5 = paint_5 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S329)) + vec3<f32>((0.041999999433755875f * (1.0f - _S329))) * sqrt(paint_5);
        rough_2 = max(rough_2, 0.31999999284744263f);
        var _S330 : f32 = smoothstep(470.0f, 1800.0f, _S326 * s_6.clip_0.w / max(frame_0.motion_0.w, 9.9999997473787516e-06f));
        if(_S300)
        {
            rough_2 = _S322.x;
        }
        var _S331 : f32 = _S322.w;
        if((_S331 > 0.0f))
        {
            var _S332 : f32 = s_6.station_1.x;
            var _S333 : f32 = _S332 + 0.023000000044703484f * sin(s_6.station_1.y * 5.0f + _S332 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_6.station_1 * vec2<f32>(6.0f));
            paint_5 = paint_5 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S333 + 2.0f * sin(37.0f * _S333))) + _S330 * 0.47999998927116394f * aggregateNoise_0(s_6.station_1 * vec2<f32>(390.0f, 14.0f)), _S331));
        }
        var _S334 : f32 = _S301.x;
        if((_S334 > 0.0f))
        {
            paint_5 = mix(paint_5, paint_5.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S326) * 0.86000001430511475f * _S334)));
        }
        if((_S330 > 0.0f))
        {
            _S328 = ((_S301.y) > 0.0f);
        }
        else
        {
            _S328 = false;
        }
        if(_S328)
        {
            var _S335 : f32 = aggregateNoise_0(s_6.station_1 * vec2<f32>(485.0f));
            var _S336 : f32 = aggregateNoise_0(s_6.station_1 * vec2<f32>(-297.0f, 321.0f));
            var _S337 : f32 = _S330 * _S301.y;
            paint_5 = paint_5 * vec3<f32>((1.0f + _S337 * (0.41999998688697815f * _S335 + 0.18999999761581421f * _S336)));
            rough_2 = clamp(rough_2 + _S337 * (0.11999999731779099f * _S336 - 0.079999998211860657f * _S335), 0.11999999731779099f, 1.0f);
        }
    }
    var _S338 : f32 = saturate(dot(n_7, _S327));
    var _S339 : f32 = rough_2 * rough_2;
    var _S340 : f32 = _S339 * _S339;
    var _S341 : f32 = _S338 * _S338;
    var _S342 : f32 = 1.0f - _S341 * (1.0f - _S340);
    var _S343 : f32 = (rough_2 + 1.0f) * (rough_2 + 1.0f) * 0.125f;
    var _S344 : f32 = _S340 / (_S342 * _S342 * 4.0f * mix(_S325, 1.0f, _S343) * mix(_S326, 1.0f, _S343));
    var _S345 : Reflectance_0 = metallicWorkflow_0(paint_5, grit_1);
    var _S346 : vec3<f32> = reflectedRay_0(_S345, saturate(dot(_S327, _S294)));
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S328 = ((abs(_S297 - 24.0f)) < 0.5f);
    }
    else
    {
        _S328 = false;
    }
    var _S347 : vec3<f32> = _S345.diffuse_0 * _S324 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_6.transfer_0.xyz);
    var _S348 : vec3<f32> = paint_5;
    if(_S300)
    {
        _S300 = true;
    }
    else
    {
        _S300 = _S328;
    }
    if(_S300)
    {
        grit_1 = 0.0f;
    }
    else
    {
        grit_1 = _S320;
    }
    var color_1 : vec3<f32> = _S347 + _S348 * vec3<f32>(grit_1);
    if(_S328)
    {
        grit_1 = clamp(1.0f + 4.0f * _S320, 0.15000000596046448f, 4.0f);
    }
    else
    {
        grit_1 = 1.0f;
    }
    var _S349 : vec3<f32> = reflect(- _S294, n_7);
    var _S350 : vec3<f32> = bounce_0.xyz;
    var _S351 : vec3<f32> = vec3<f32>(bounce_0.w);
    var color_2 : vec3<f32> = color_1 + frame_0.directLight_0.xyz * vec3<f32>(_S316) * vec3<f32>(_S325) * vec3<f32>(grit_1) * ((vec3<f32>(1.0f) - _S346) * _S345.diffuse_0 + _S346 * vec3<f32>(min(_S344, 80.0f))) + vec3<f32>(access_0) * mix(environment_0(_S349, rough_2) + frame_0.rimLight_0.xyz * vec3<f32>(pow(saturate(dot(_S349, normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f)))), 10.0f)), _S350, _S351) * reflectedRay_0(_S345, _S326) * vec3<f32>((1.0f - 0.87999999523162842f * rough_2));
    if(_S318)
    {
        _S300 = ((_S322.z) > 0.0f);
    }
    else
    {
        _S300 = false;
    }
    if(_S300)
    {
        _S300 = true;
    }
    else
    {
        _S300 = _S319;
    }
    if(_S300)
    {
        var _S352 : f32 = pow(1.0f - _S326, 5.0f);
        var _S353 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S352;
        var _S354 : vec3<f32> = mix(skyline_0(_S349, 0.11999999731779099f), _S350, _S351);
        if(_S319)
        {
            grit_1 = 0.18999999761581421f + 0.81000000238418579f * _S352;
        }
        else
        {
            grit_1 = _S353;
        }
        var _S355 : vec3<f32> = n_7;
        if(_S319)
        {
            base_3 = vec3<f32>(0.0f);
        }
        else
        {
            base_3 = _S345.diffuse_0;
        }
        var _S356 : f32;
        if(_S319)
        {
            _S356 = 0.023000000044703484f;
        }
        else
        {
            _S356 = 0.046999998390674591f;
        }
        var _S357 : vec3<f32> = lightStrips_0(_S292, _S355, _S349, base_3, grit_1, _S356, false);
        var _S358 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S341 * 0.99984002113342285f, 2.0f));
        if(_S319)
        {
            base_3 = paint_5 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            base_3 = color_2;
        }
        var _S359 : vec3<f32> = base_3 * vec3<f32>((1.0f - _S353)) + _S354 * vec3<f32>(grit_1) * vec3<f32>(access_0) + _S357 + vec3<f32>((_S316 * _S325 * min(_S358, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S360 : f32 = _S322.z;
        if(_S360 == 1.0f)
        {
            base_3 = _S359;
        }
        else
        {
            base_3 = mix(base_3, _S359, vec3<f32>(_S360));
        }
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_3 = color_2 + lightStrips_0(_S292, n_7, _S349, _S345.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_2 * 0.23000000417232513f), true);
        }
        else
        {
            base_3 = color_2;
        }
    }
    if(_S323)
    {
        base_3 = vec3<f32>(0.37999999523162842f) * base_3 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S326, 3.0f)));
    }
    return base_3;
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) point_5 : vec4<f32>,
    @location(1) normal_5 : vec4<f32>,
    @location(2) paint_6 : vec4<f32>,
    @location(3) station_2 : vec2<f32>,
    @location(4) transfer_1 : vec4<f32>,
};

@fragment
fn captureFacing( _S361 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S362 : Surface_0 = Surface_0( clip_1, _S361.point_5, _S361.normal_5, _S361.paint_6, _S361.station_2, _S361.transfer_1 );
    var _S363 : vec3<f32> = _S361.point_5.xyz;
    var lane_2 : u32 = laneAt_0(_S363);
    var _S364 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S364 = water_0(_S361.point_5.w);
    }
    else
    {
        _S364 = false;
    }
    if(_S364)
    {
        var _S365 : pixelOutput_0 = pixelOutput_0( vec4<f32>(normalize(_S361.normal_5.xyz).xz, _S363.y, _S361.paint_6.w) );
        return _S365;
    }
    var _S366 : vec3<f32> = frame_0.lateral_0.xyz;
    var _S367 : f32;
    if(lane_2 == u32(0))
    {
        _S367 = 1.0f;
    }
    else
    {
        _S367 = -1.0f;
    }
    var toward_0 : vec3<f32> = _S366 * vec3<f32>(_S367);
    var _S368 : pixelOutput_0 = pixelOutput_0( vec4<f32>(shadeMaterial_0(_S362, _S363 + toward_0 * vec3<f32>(4.0f), vec4<f32>(0.0f)), 2.0f + dot(toward_0, _S363 - frame_0.centers_0[lane_2].xyz)) );
    return _S368;
}

fn waterline_0() -> f32
{
    return frame_0.waterPlane_0.x;
}

struct vertexInput_2
{
    @location(0) point_6 : vec4<f32>,
    @location(1) normal_6 : vec4<f32>,
    @location(2) paint_7 : vec4<f32>,
    @location(3) translation_3 : vec4<f32>,
    @location(4) right_6 : vec3<f32>,
    @location(5) up_6 : vec3<f32>,
    @location(6) forward_3 : vec3<f32>,
};

@vertex
fn projectMirror( _S369 : vertexInput_2) -> Surface_0
{
    var _S370 : Placement_0;
    _S370.translation_0 = _S369.translation_3;
    _S370.right_0 = _S369.right_6;
    _S370.up_0 = _S369.up_6;
    _S370.forward_0 = _S369.forward_3;
    var _S371 : vec4<f32> = _S369.paint_7;
    var _S372 : vec4<f32> = _S369.normal_6;
    var _S373 : vec4<f32> = _S369.point_6;
    var _S374 : Surface_0 = projectWorld_0(&(_S373), &(_S372), &(_S371), &(_S370));
    var s_7 : Surface_0 = _S374;
    var _S375 : Transform_std140_0 = frame_0.camera_0;
    var _S376 : vec4<f32> = Transform_apply_0(&(_S375), vec4<f32>(s_7.point_1.x, 2.0f * waterline_0() - s_7.point_1.y, s_7.point_1.z, 1.0f));
    s_7.clip_0 = _S376;
    if(water_0(s_7.point_1.w))
    {
        s_7.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_7;
}

fn captured_0( uv_3 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S377 : vec2<f32> = uv_3;
    _S377[i32(1)] = clamp(uv_3.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S377), (0.0f)));
}

fn wakeBounce_0( p_17 : vec3<f32>,  ray_5 : vec3<f32>,  rough_3 : f32) -> vec4<f32>
{
    var _S378 : f32 = ray_5.y;
    if((_S378 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S379 : f32 = - _S378;
    var _S380 : f32 = max(0.035000000149011612f, _S379);
    var _S381 : f32 = p_17.y;
    var t_2 : f32 = max(0.0f, _S381) / _S380;
    var i_8 : i32 = i32(0);
    loop
    {
        if((i_8 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S382 : f32 = mix(t_2, max(0.0f, _S381 - captured_0(vec2<f32>(0.5f) + (p_17.xz + ray_5.xz * vec2<f32>(t_2)) / vec2<f32>(16.0f), 0.5f).z) / _S380, 0.67000001668930054f);
        var _S383 : i32 = i_8 + i32(1);
        t_2 = _S382;
        i_8 = _S383;
    }
    var q_5 : vec2<f32> = p_17.xz + ray_5.xz * vec2<f32>(t_2);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S379) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_5.x), abs(q_5.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_4 : vec2<f32> = vec2<f32>(0.5f) + q_5 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_2 * rough_3 * rough_3 * 0.017999999225139618f), 0.0f);
    var _S384 : vec2<f32> = w_1.yx;
    var water_1 : vec4<f32> = (captured_0(uv_4, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_4 + w_1, 0.5f) + captured_0(uv_4 - w_1, 0.5f)) + (captured_0(uv_4 + _S384, 0.5f) + captured_0(uv_4 - _S384, 0.5f))) * vec4<f32>(0.125f);
    var _S385 : vec2<f32> = water_1.xy;
    var n_8 : vec3<f32> = vec3<f32>(water_1.x, sqrt(saturate(1.0f - dot(_S385, _S385))), water_1.y);
    var r_5 : vec3<f32> = reflect(ray_5, n_8);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_5, rough_3), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_8, ray_5)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_5, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_1.w * 1.4199999570846558f))), mask_0);
}

fn otherVehicle_0( p_18 : vec3<f32>,  ray_6 : vec3<f32>,  rough_4 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_18);
    var _S386 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S386 * vec3<f32>(farDepth_0);
    var cosine_1 : f32 = - dot(inward_0, ray_6);
    if((cosine_1 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_18 - frame_0.centers_0[target_0].xyz;
    var distance_0 : f32 = dot(offset_1, inward_0);
    var step_0 : vec3<f32> = ray_6 / vec3<f32>(cosine_1);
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
    var i_9 : i32 = i32(0);
    farDepth_0 = 1.6499999761581421f;
    loop
    {
        if((i_9 < i32(12)))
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
            i_9 = i_9 + i32(1);
            farDepth_0 = farDepth_1;
            continue;
        }
        if(((captured_0(flankUV_0(local_2, target_0), 0.0f).w - 2.0f) >= farDepth_1))
        {
            crossed_0 = true;
            farDepth_0 = farDepth_1;
            break;
        }
        i_9 = i_9 + i32(1);
        farDepth_0 = farDepth_1;
    }
    if(!crossed_0)
    {
        return vec4<f32>(0.0f);
    }
    var nearDepth_0 : f32 = farDepth_0 + 0.15000000596046448f;
    i_9 = i32(0);
    loop
    {
        if((i_9 < i32(4)))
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
        i_9 = i_9 + i32(1);
    }
    var _S387 : f32 = distance_0 - farDepth_0;
    var _S388 : vec3<f32> = step_0 * vec3<f32>(_S387);
    var _S389 : vec2<f32> = flankUV_0(offset_1 + _S388, target_0);
    var transmission_0 : f32;
    var j_1 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S390 : vec3<f32> = p_18 + _S388;
        transmission_0 = 1.0f;
        j_1 = i32(1);
        loop
        {
            if((j_1 <= i32(4)))
            {
            }
            else
            {
                break;
            }
            var point_7 : vec3<f32> = mix(p_18, _S390, vec3<f32>((f32(j_1) * 0.25f)));
            var _S391 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_7.y - captured_0(vec2<f32>(0.5f) + point_7.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S392 : i32 = j_1 + i32(1);
            transmission_0 = _S391;
            j_1 = _S392;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S393 : f32 = clamp(0.026000000536441803f * rough_4 * rough_4 * _S387 / cosine_1, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S394 : vec4<f32> = vec4<f32>(0.0f);
    j_1 = i32(-1);
    var sum_1 : vec4<f32> = _S394;
    loop
    {
        if((j_1 <= i32(1)))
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
            var tap_0 : vec4<f32> = captured_0(_S389 + vec2<f32>(f32(j_1), f32(k_1)) * vec2<f32>(_S393), 0.0f);
            if(j_1 == i32(0))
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
        j_1 = j_1 + i32(1);
    }
    var _S395 : f32 = sum_1.w;
    return vec4<f32>(sum_1.xyz / vec3<f32>(max(1.0f, _S395)), transmission_0 * _S395 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_1));
}

fn solid_0( s_8 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S396 : f32 = s_8.point_1.w;
    if(((abs(_S396 - 30.0f)) < 0.5f))
    {
        return (textureSampleLevel((displayMap_0), (facingFilter_0), (s_8.paint_0.xy), (0.0f))).xyz;
    }
    var _S397 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        if(((abs(_S396 - 3.0f)) < 0.5f))
        {
            _S397 = true;
        }
        else
        {
            if((_S396 > 19.5f))
            {
                _S397 = (_S396 < 21.5f);
            }
            else
            {
                _S397 = false;
            }
        }
    }
    else
    {
        _S397 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S397)
    {
        var _S398 : vec3<f32> = s_8.point_1.xyz;
        var _S399 : vec3<f32> = reflect(normalize(_S398 - eye_2), normalize(s_8.normal_1.xyz));
        var _S400 : f32 = s_8.normal_1.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S398, _S399, _S400);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S398, _S399, _S400);
            var coverage_0 : f32 = hull_0.w * frame_0.centers_0[i32(0)].w;
            var remaining_0 : f32 = bounce_2.w * (1.0f - coverage_0);
            var opacity_0 : f32 = coverage_0 + remaining_0;
            bounce_1 = vec4<f32>((hull_0.xyz * vec3<f32>(coverage_0) + bounce_2.xyz * vec3<f32>(remaining_0)) / vec3<f32>(max(opacity_0, 9.9999997473787516e-06f)), opacity_0);
        }
        else
        {
            bounce_1 = bounce_2;
        }
        return shadeMaterial_0(s_8, eye_2, bounce_1);
    }
    var _S401 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S397 = (_S396 > 19.5f);
    }
    else
    {
        _S397 = false;
    }
    if(_S397)
    {
        _S397 = (_S396 < 21.5f);
    }
    else
    {
        _S397 = false;
    }
    if(_S397)
    {
        var _S402 : vec3<f32> = s_8.point_1.xyz;
        bounce_1 = otherVehicle_0(_S402, reflect(normalize(_S402 - eye_2), normalize(s_8.normal_1.xyz)), s_8.normal_1.w);
    }
    else
    {
        bounce_1 = _S401;
    }
    return shadeMaterial_0(s_8, eye_2, bounce_1);
}

fn downwelling_1( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn atmosphere_0( ray_7 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_7, 0.0f);
}

fn mist_0( color_3 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return color_3 * downwelling_1(frame_0.eye_0.y - delta_0.y, frame_0.downwelling_0);
    }
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        var _S403 : f32 = length(delta_0);
        return mix(atmosphere_0(- normalize(delta_0)), color_3, exp(vec3<f32>(- _S403) * vec3<f32>(0.012000000104308128f, 0.008999999612569809f, 0.0060000000521540642f) * vec3<f32>((1.0f - exp(-0.045000001788139343f * _S403)))));
    }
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
    @location(2) paint_8 : vec4<f32>,
    @location(3) station_3 : vec2<f32>,
    @location(4) transfer_2 : vec4<f32>,
};

@fragment
fn mirrored( _S404 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S405 : Surface_0 = Surface_0( clip_2, _S404.point_8, _S404.normal_7, _S404.paint_8, _S404.station_3, _S404.transfer_2 );
    var _S406 : f32 = waterline_0();
    if(((_S404.point_8.y) < _S406))
    {
        discard;
    }
    var _S407 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f) + vec3<f32>(0.0f, 2.0f * _S406, 0.0f);
    var _S408 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mist_0(solid_0(_S405, _S407), _S407 - _S404.point_8.xyz), 1.0f) );
    return _S408;
}

fn beam_0( ray_8 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S409 : vec3<f32> = frame_0.sun_0.xyz;
    var _S410 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S411 : vec3<f32> = _S410 - _S409 * vec3<f32>(dot(_S410, _S409));
    var _S412 : vec3<f32> = ray_8 - _S409 * vec3<f32>(dot(ray_8, _S409));
    var _S413 : f32 = max(dot(_S412, _S412), 9.9999997473787516e-06f);
    var _S414 : f32 = - dot(_S411, _S412) / _S413;
    var _S415 : vec3<f32> = _S411 + vec3<f32>(_S414) * _S412;
    var _S416 : f32 = frame_0.shaft_0.w;
    var _S417 : f32 = _S416 * _S416;
    var _S418 : f32 = sqrt(max(0.0f, _S417 - dot(_S415, _S415)) / _S413);
    var _S419 : f32 = max(0.0f, _S414 - _S418);
    var _S420 : f32 = (min(end_0, _S414 + _S418) - _S419) / 12.0f;
    if((_S420 <= 0.0f))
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
        var _S421 : vec3<f32> = _S410 + vec3<f32>((_S419 + (f32(j_2) + 0.5f) * _S420)) * ray_8;
        var _S422 : f32 = dot(_S421, _S409);
        var _S423 : vec3<f32> = _S421 - _S409 * vec3<f32>(_S422);
        var _S424 : Transform_std140_0 = frame_0.light_0;
        var _S425 : vec4<f32> = Transform_apply_0(&(_S424), vec4<f32>(_S421 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S425.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S425.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S423, _S423) / _S417) * smoothstep(-1.0f, 1.0f, _S422) * (1.0f - smoothstep(7.0f, 10.0f, _S422));
        j_2 = j_2 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S420) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_1 : vec3<f32>,  p_19 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_1;
    }
    var _S426 : vec3<f32> = p_19 - frame_0.eye_0.xyz;
    return c_1 + beam_0(normalize(_S426), length(_S426));
}

fn transmit_0( s_9 : Surface_0,  inside_0 : bool,  mirror_0 : bool) -> vec4<f32>
{
    var _S427 : bool;
    if(mirror_0)
    {
        _S427 = ((s_9.point_1.y) < 0.0f);
    }
    else
    {
        _S427 = false;
    }
    if(_S427)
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
    var _S428 : vec3<f32> = s_9.point_1.xyz;
    var delta_1 : vec3<f32> = eye_3 - _S428;
    var cosine_2 : f32 = dot(normalize(delta_1), normalize(s_9.normal_1.xyz));
    if((cosine_2 < 0.0f) != inside_0)
    {
        discard;
    }
    var edge_1 : f32 = pow(1.0f - saturate(abs(cosine_2)), 5.0f);
    var _S429 : f32;
    if(inside_0)
    {
        _S429 = 0.57999998331069946f;
    }
    else
    {
        _S429 = 0.31999999284744263f;
    }
    var opacity_1 : f32 = mix(_S429, 0.97000002861022949f, edge_1);
    var light_8 : vec3<f32> = mist_0(solid_0(s_9, eye_3), delta_1);
    var light_9 : vec3<f32>;
    if(!mirror_0)
    {
        light_9 = aerial_0(light_8, _S428);
    }
    else
    {
        light_9 = light_8;
    }
    if(inside_0)
    {
        _S429 = 0.23999999463558197f;
    }
    else
    {
        _S429 = 0.85000002384185791f;
    }
    return vec4<f32>(light_9 * vec3<f32>(_S429), opacity_1);
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) point_9 : vec4<f32>,
    @location(1) normal_8 : vec4<f32>,
    @location(2) paint_9 : vec4<f32>,
    @location(3) station_4 : vec2<f32>,
    @location(4) transfer_3 : vec4<f32>,
};

@fragment
fn innerReflection( _S430 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S431 : Surface_0 = Surface_0( clip_3, _S430.point_9, _S430.normal_8, _S430.paint_9, _S430.station_4, _S430.transfer_3 );
    var _S432 : vec4<f32> = transmit_0(_S431, true, true);
    var _S433 : pixelOutput_2 = pixelOutput_2( _S432 );
    return _S433;
}

struct pixelOutput_3
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) point_10 : vec4<f32>,
    @location(1) normal_9 : vec4<f32>,
    @location(2) paint_10 : vec4<f32>,
    @location(3) station_5 : vec2<f32>,
    @location(4) transfer_4 : vec4<f32>,
};

@fragment
fn outerReflection( _S434 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S435 : Surface_0 = Surface_0( clip_4, _S434.point_10, _S434.normal_9, _S434.paint_10, _S434.station_5, _S434.transfer_4 );
    var _S436 : vec4<f32> = transmit_0(_S435, false, true);
    var _S437 : pixelOutput_3 = pixelOutput_3( _S436 );
    return _S437;
}

struct vertexInput_3
{
    @location(0) point_11 : vec4<f32>,
    @location(1) normal_10 : vec4<f32>,
    @location(2) paint_11 : vec4<f32>,
    @location(3) translation_4 : vec4<f32>,
    @location(4) right_7 : vec3<f32>,
    @location(5) up_7 : vec3<f32>,
    @location(6) forward_4 : vec3<f32>,
};

@vertex
fn projectSolid( _S438 : vertexInput_3) -> Surface_0
{
    var _S439 : Placement_0;
    _S439.translation_0 = _S438.translation_4;
    _S439.right_0 = _S438.right_7;
    _S439.up_0 = _S438.up_7;
    _S439.forward_0 = _S438.forward_4;
    var _S440 : vec4<f32> = _S438.paint_11;
    var _S441 : vec4<f32> = _S438.normal_10;
    var _S442 : vec4<f32> = _S438.point_11;
    var _S443 : Surface_0 = projectWorld_0(&(_S442), &(_S441), &(_S440), &(_S439));
    var s_10 : Surface_0 = _S443;
    if(water_0(s_10.point_1.w))
    {
        s_10.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_10;
}

struct pixelOutput_4
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) point_12 : vec4<f32>,
    @location(1) normal_11 : vec4<f32>,
    @location(2) paint_12 : vec4<f32>,
    @location(3) station_6 : vec2<f32>,
    @location(4) transfer_5 : vec4<f32>,
};

@fragment
fn submerged( _S444 : pixelInput_4, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_4
{
    var _S445 : Surface_0 = Surface_0( clip_5, _S444.point_12, _S444.normal_11, _S444.paint_12, _S444.station_6, _S444.transfer_5 );
    var _S446 : f32 = _S444.point_12.y;
    var _S447 : f32 = waterline_0() - _S446;
    if(((frame_0.waterPlane_0.z) > 0.0f))
    {
        if((_S447 < (- frame_0.waterPlane_0.y)))
        {
            discard;
        }
        var _S448 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S445, frame_0.eye_0.xyz), _S447) );
        return _S448;
    }
    var _S449 : bool;
    if((_S446 > 0.0f))
    {
        if(((abs(_S444.point_12.w + 4.0f)) < 0.5f))
        {
            _S449 = ((abs(_S444.station_6.x)) < 4.5999999046325684f);
        }
        else
        {
            _S449 = false;
        }
        _S449 = !_S449;
    }
    else
    {
        _S449 = false;
    }
    if(_S449)
    {
        discard;
    }
    var _S450 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S445, frame_0.eye_0.xyz), - _S446) );
    return _S450;
}

fn celLight_0( color_4 : vec3<f32>) -> vec3<f32>
{
    var _S451 : f32 = max(dot(color_4, vec3<f32>(0.2125999927520752f, 0.71520000696182251f, 0.072200000286102295f)), 0.0f);
    const _S452 : vec4<f32> = vec4<f32>(0.045000001788139343f, 0.13500000536441803f, 0.31000000238418579f, 0.68000000715255737f);
    var _S453 : vec4<f32> = vec4<f32>(clamp(0.55000001192092896f * (fwidth((_S451))), 0.004999999888241291f, 0.15999999642372131f));
    var _S454 : vec4<f32> = smoothstep(_S452 - _S453, _S452 + _S453, vec4<f32>(_S451));
    return mix(color_4, color_4 * vec3<f32>(((0.016000000759959221f + dot(_S454, vec4<f32>(0.063000001013278961f, 0.12700000405311584f, 0.23399999737739563f, 0.49000000953674316f))) / max(_S451, 0.016000000759959221f))) * mix(vec3<f32>(0.47999998927116394f, 0.72000002861022949f, 1.0f), vec3<f32>(1.0f), vec3<f32>(_S454.y)), vec3<f32>((0.87000000476837158f * (1.0f - smoothstep(0.94999998807907104f, 1.7000000476837158f, _S451)))));
}

fn silhouette_0( uv_5 : vec2<f32>,  center_2 : f32) -> f32
{
    var _S455 : vec2<f32> = vec2<f32>(frame_0.motion_0.z * 1.2000000476837158f, 0.0f);
    var _S456 : vec2<f32> = vec2<f32>(0.0f, frame_0.motion_0.w * 1.2000000476837158f);
    var lo_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_5 - _S455), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_5 - _S456), (0.0f))).w));
    var hi_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_5 + _S455), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_5 + _S456), (0.0f))).w));
    var _S457 : vec2<f32> = max(max(lo_0, hi_0), vec2<f32>(max(center_2, 9.9999997473787516e-05f)));
    var _S458 : vec2<f32> = abs(lo_0 + hi_0 - vec2<f32>((2.0f * center_2))) / _S457;
    var _S459 : f32 = smoothstep(0.0070000002160668373f, 0.14000000059604645f, max(_S458.x, _S458.y)) * smoothstep(0.0010000000474974513f, 0.008999999612569809f, max(_S457.x, _S457.y));
    var _S460 : f32;
    if((center_2 > 0.0f))
    {
        _S460 = 0.93999999761581421f;
    }
    else
    {
        _S460 = 0.60000002384185791f;
    }
    return _S459 * _S460;
}

fn display_0( color_5 : vec3<f32>) -> vec4<f32>
{
    var _S461 : vec3<f32> = max(color_5, vec3<f32>(0.0f));
    var mapped_0 : vec3<f32> = saturate(_S461 * (vec3<f32>(2.5099999904632568f) * _S461 + vec3<f32>(0.029999999329447746f)) / (_S461 * (vec3<f32>(2.4300000667572021f) * _S461 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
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

fn dither_0( c_2 : vec3<f32>,  pixel_0 : vec2<f32>) -> vec3<f32>
{
    if(((frame_0.detail_0[i32(1)].z) <= 0.0f))
    {
        return c_2;
    }
    var _S462 : vec3<u32> = vec3<u32>(u32(pixel_0.x), u32(pixel_0.y), (bitcast<u32>((frame_0.motion_0.x)))) * vec3<u32>(u32(1664525)) + vec3<u32>(u32(1013904223));
    var h_7 : vec3<u32> = _S462;
    h_7[i32(0)] = h_7[i32(0)] + _S462.y * _S462.z;
    h_7[i32(1)] = h_7[i32(1)] + h_7.z * h_7.x;
    h_7[i32(2)] = h_7[i32(2)] + h_7.x * h_7.y;
    var _S463 : vec3<u32> = vec3<u32>(u32(16));
    var _S464 : vec3<u32> = (h_7 ^ (((h_7 >> (_S463)))));
    h_7 = _S464;
    h_7[i32(0)] = h_7[i32(0)] + _S464.y * _S464.z;
    h_7[i32(1)] = h_7[i32(1)] + h_7.z * h_7.x;
    h_7[i32(2)] = h_7[i32(2)] + h_7.x * h_7.y;
    var _S465 : vec3<f32> = vec3<f32>(65535.0f);
    var a_1 : vec3<f32> = vec3<f32>((h_7 & (vec3<u32>(u32(65535))))) / _S465;
    var b_1 : vec3<f32> = vec3<f32>((h_7 >> (_S463))) / _S465;
    var _S466 : vec3<f32> = vec3<f32>(1.0f);
    var slope_0 : vec3<f32>;
    if(((frame_0.eye_0.w) > 0.5f))
    {
        slope_0 = max(vec3<f32>(2.274899959564209f) * pow(max(c_2, vec3<f32>(0.0f)), vec3<f32>(0.58332997560501099f)), vec3<f32>(0.077399380505084991f));
    }
    else
    {
        slope_0 = _S466;
    }
    return max(c_2 + (a_1 - b_1) * slope_0 / vec3<f32>(255.0f), vec3<f32>(0.0f));
}

fn develop_0( ndc_0 : vec2<f32>,  cel_0 : bool) -> vec4<f32>
{
    const _S467 : vec2<f32> = vec2<f32>(0.5f, -0.5f);
    var _S468 : vec2<f32> = vec2<f32>(0.5f);
    var _S469 : vec2<f32> = (ndc_0 * _S467 + _S468) * frame_0.crop_0.xy + frame_0.crop_0.zw;
    var _S470 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469), (0.0f)));
    var scene_0 : vec3<f32> = _S470.xyz;
    var c_3 : vec3<f32>;
    var _S471 : f32;
    if(((frame_0.optics_0.y) > 1.5f))
    {
        var c_4 : vec3<f32> = saturate(scene_0);
        if(((frame_0.eye_0.w) < 0.5f))
        {
            c_3 = mix(vec3<f32>(12.920000076293945f) * c_4, vec3<f32>(1.0549999475479126f) * pow(c_4, vec3<f32>(0.4166666567325592f)) - vec3<f32>(0.054999999701976776f), step(vec3<f32>(0.0031308000907301903f), c_4));
        }
        else
        {
            c_3 = c_4;
        }
        if(((frame_0.optics_0.w) > 0.5f))
        {
            _S471 = _S470.w;
        }
        else
        {
            _S471 = 1.0f;
        }
        return vec4<f32>(c_3, _S471);
    }
    if(((frame_0.optics_0.y) > 0.5f))
    {
        var encoded_0 : vec3<f32> = sqrt(saturate(vec3<f32>(1.0f) - exp(- scene_0)));
        if(((frame_0.eye_0.w) > 0.5f))
        {
            c_3 = mix(encoded_0 / vec3<f32>(12.920000076293945f), pow((encoded_0 + vec3<f32>(0.054999999701976776f)) / vec3<f32>(1.0549999475479126f), vec3<f32>(2.4000000953674316f)), step(vec3<f32>(0.040449999272823334f), encoded_0));
        }
        else
        {
            c_3 = encoded_0;
        }
        if(((frame_0.optics_0.w) > 0.5f))
        {
            _S471 = _S470.w;
        }
        else
        {
            _S471 = 1.0f;
        }
        return vec4<f32>(c_3, _S471);
    }
    var _S472 : f32 = _S470.w;
    var _S473 : bool;
    if((_S472 > 0.0f))
    {
        _S473 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S473 = false;
    }
    if(_S473)
    {
        var _S474 : vec2<f32> = (_S469 - _S468) * vec2<f32>(2.0f, -2.0f);
        var _S475 : vec4<f32> = frame_0.camera_0.z_0;
        var along_0 : vec4<f32>;
        if(((frame_0.course_0.z) < 0.0f))
        {
            along_0 = frame_0.camera_0.x_0 * vec4<f32>(frame_0.route_0[i32(16)].z) + frame_0.camera_0.z_0 * vec4<f32>(frame_0.route_0[i32(16)].w);
        }
        else
        {
            if((frame_0.course_0.x) != 0.0f)
            {
                var _S476 : Transform_std140_0 = frame_0.inverseCamera_0;
                var _S477 : vec4<f32> = Transform_apply_0(&(_S476), vec4<f32>(_S474, 0.0f, 1.0f));
                var _S478 : vec2<f32> = frame_0.eye_0.xz + (_S477.xz - frame_0.eye_0.xz * vec2<f32>(_S477.w)) / vec2<f32>(_S472);
                var _S479 : f32 = _S478.y;
                if((_S479 > (frame_0.course_0.y)))
                {
                    var _S480 : f32 = frame_0.course_0.x;
                    along_0 = frame_0.camera_0.x_0 * vec4<f32>((_S480 * (_S479 - frame_0.course_0.y))) + frame_0.camera_0.z_0 * vec4<f32>((1.0f - _S480 * _S478.x));
                }
                else
                {
                    along_0 = _S475;
                }
            }
            else
            {
                along_0 = _S475;
            }
        }
        var _S481 : vec4<f32> = along_0 * vec4<f32>((- frame_0.motion_0.y / 120.0f));
        var _S482 : vec2<f32> = (_S481.xy - _S474 * vec2<f32>(_S481.w)) * _S467 * vec2<f32>(_S472);
        var _S483 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(-0.5f)), (0.0f)));
        var _S484 : f32 = max(_S472, 9.9999997473787516e-05f);
        var _S485 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S483.w - _S472) / _S484);
        var _S486 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(-0.375f)), (0.0f)));
        var _S487 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S486.w - _S472) / _S484);
        var _S488 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(-0.25f)), (0.0f)));
        var _S489 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S488.w - _S472) / _S484);
        var _S490 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(-0.125f)), (0.0f)));
        var _S491 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S490.w - _S472) / _S484);
        var _S492 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(0.0f) / _S484);
        var _S493 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(0.125f)), (0.0f)));
        var _S494 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S493.w - _S472) / _S484);
        var _S495 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(0.25f)), (0.0f)));
        var _S496 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S495.w - _S472) / _S484);
        var _S497 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * vec2<f32>(0.375f)), (0.0f)));
        var _S498 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S497.w - _S472) / _S484);
        var _S499 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S469 + _S482 * _S468), (0.0f)));
        var _S500 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S499.w - _S472) / _S484);
        c_3 = (scene_0 + _S483.xyz * vec3<f32>(_S485) + _S486.xyz * vec3<f32>(_S487) + _S488.xyz * vec3<f32>(_S489) + _S490.xyz * vec3<f32>(_S491) + scene_0 * vec3<f32>(_S492) + _S493.xyz * vec3<f32>(_S494) + _S495.xyz * vec3<f32>(_S496) + _S497.xyz * vec3<f32>(_S498) + _S499.xyz * vec3<f32>(_S500)) / vec3<f32>((1.0f + _S485 + _S487 + _S489 + _S491 + _S492 + _S494 + _S496 + _S498 + _S500));
    }
    else
    {
        c_3 = scene_0;
    }
    var _S501 : vec3<f32> = vec3<f32>(0.0f);
    var glow_0 : vec3<f32>;
    if(((frame_0.detail_0[i32(1)].w) < 0.5f))
    {
        var _S502 : vec2<f32> = vec2<f32>(2.0f);
        var _S503 : vec3<f32> = vec3<f32>(0.72000002861022949f);
        var _S504 : i32 = i32(3) - abs(i32(-2));
        var _S505 : i32 = i32(3) - abs(i32(-1));
        var _S506 : i32 = i32(3) - abs(i32(0));
        var _S507 : i32 = i32(3) - abs(i32(1));
        var _S508 : i32 = i32(3) - abs(i32(2));
        glow_0 = max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-2.0f, -2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S504 * _S504)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-1.0f, -2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S505 * _S504)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(0.0f, -2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S506 * _S504)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(1.0f, -2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S507 * _S504)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(2.0f, -2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S508 * _S504)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-2.0f, -1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S504 * _S505)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-1.0f, -1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S505 * _S505)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(0.0f, -1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S506 * _S505)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(1.0f, -1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S507 * _S505)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(2.0f, -1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S508 * _S505)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-2.0f, 0.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S504 * _S506)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-1.0f, 0.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S505 * _S506)) + max(scene_0 - _S503, _S501) * vec3<f32>(f32(_S506 * _S506)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(1.0f, 0.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S507 * _S506)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(2.0f, 0.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S508 * _S506)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-2.0f, 1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S504 * _S507)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-1.0f, 1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S505 * _S507)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(0.0f, 1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S506 * _S507)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S507 * _S507)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(2.0f, 1.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S508 * _S507)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-2.0f, 2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S504 * _S508)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(-1.0f, 2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S505 * _S508)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(0.0f, 2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S506 * _S508)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(1.0f, 2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S507 * _S508)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S469 + vec2<f32>(2.0f, 2.0f) * frame_0.motion_0.zw * _S502), (0.0f))).xyz - _S503, _S501) * vec3<f32>(f32(_S508 * _S508));
    }
    else
    {
        glow_0 = _S501;
    }
    if(cel_0)
    {
        c_3 = celLight_0(c_3);
    }
    var hdr_0 : vec3<f32> = c_3 + glow_0 * vec3<f32>(0.0041975309140980244f);
    var hdr_1 : vec3<f32>;
    if(((frame_0.grade_0.w) < 1.0f))
    {
        hdr_1 = frame_0.grade_0.xyz * mix(vec3<f32>(dot(hdr_0, vec3<f32>(0.2125999927520752f, 0.71520000696182251f, 0.072200000286102295f))), hdr_0, vec3<f32>(frame_0.grade_0.w));
    }
    else
    {
        hdr_1 = hdr_0;
    }
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        hdr_1 = mix(hdr_1, vec3<f32>(0.004999999888241291f, 0.0040000001899898052f, 0.013000000268220901f), vec3<f32>(silhouette_0(_S469, abs(_S472))));
    }
    var _S509 : vec4<f32> = display_0(hdr_1);
    return vec4<f32>(dither_0(_S509.xyz, _S469 / frame_0.motion_0.zw), _S509.w);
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
fn finish( _S510 : pixelInput_5) -> pixelOutput_5
{
    var _S511 : pixelOutput_5 = pixelOutput_5( develop_0(_S510.ndc_1, false) );
    return _S511;
}

fn apertureView_0( ndc_2 : vec2<f32>,  cel_1 : bool) -> vec4<f32>
{
    var _S512 : f32 = frame_0.optics_0.z;
    var _S513 : vec2<f32> = (ndc_2 - frame_0.aperture_0.zw) * vec2<f32>(_S512, 1.0f);
    var radius_0 : f32 = length(_S513) * inverseSqrt(1.0f + _S512 * _S512);
    var radius_1 : f32;
    if(((frame_0.aperture_0.y) > 0.5f))
    {
        var _S514 : f32 = atan2(_S513.x, _S513.y + 1.00000001168609742e-07f);
        var _S515 : f32 = abs(_S514 - 1.2566370964050293f * round(_S514 / 1.2566370964050293f));
        radius_1 = radius_0 * (0.41999998688697815f * cos(_S515) + (1.0f - 0.41999998688697815f * cos(0.62831854820251465f)) / sin(0.62831854820251465f) * sin(_S515));
    }
    else
    {
        radius_1 = radius_0;
    }
    var _S516 : f32 = radius_1 - abs(frame_0.aperture_0.x);
    var _S517 : f32 = max((fwidth((_S516))), 9.99999997475242708e-07f);
    if(((frame_0.aperture_0.x) < 0.0f))
    {
        if((_S516 < (-4.0f * _S517)))
        {
            discard;
        }
        return develop_0(ndc_2, cel_1);
    }
    if((_S516 > _S517))
    {
        discard;
    }
    return vec4<f32>(develop_0(ndc_2, cel_1).xyz, 1.0f - smoothstep(- _S517, _S517, _S516));
}

struct pixelOutput_6
{
    @location(0) output_6 : vec4<f32>,
};

struct pixelInput_6
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn reveal( _S518 : pixelInput_6) -> pixelOutput_6
{
    var _S519 : vec4<f32> = apertureView_0(_S518.ndc_3, false);
    var _S520 : pixelOutput_6 = pixelOutput_6( _S519 );
    return _S520;
}

struct pixelOutput_7
{
    @location(0) output_7 : vec4<f32>,
};

struct pixelInput_7
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn finishCel( _S521 : pixelInput_7) -> pixelOutput_7
{
    var _S522 : pixelOutput_7 = pixelOutput_7( develop_0(_S521.ndc_4, true) );
    return _S522;
}

struct pixelOutput_8
{
    @location(0) output_8 : vec4<f32>,
};

struct pixelInput_8
{
    @location(0) ndc_5 : vec2<f32>,
};

@fragment
fn revealCel( _S523 : pixelInput_8) -> pixelOutput_8
{
    var _S524 : vec4<f32> = apertureView_0(_S523.ndc_5, true);
    var _S525 : pixelOutput_8 = pixelOutput_8( _S524 );
    return _S525;
}

struct vertexOutput_0
{
    @builtin(position) output_9 : vec4<f32>,
};

struct vertexInput_4
{
    @location(0) point_13 : vec4<f32>,
    @location(1) normal_12 : vec4<f32>,
    @location(2) paint_13 : vec4<f32>,
    @location(3) translation_5 : vec4<f32>,
    @location(4) right_8 : vec3<f32>,
    @location(5) up_8 : vec3<f32>,
    @location(6) forward_5 : vec3<f32>,
};

@vertex
fn sunlight( _S526 : vertexInput_4) -> vertexOutput_0
{
    var _S527 : Placement_0 = Placement_0( _S526.translation_5, _S526.right_8, _S526.up_8, _S526.forward_5 );
    var _S528 : vec4<f32> = _S526.point_13;
    var _S529 : vec4<f32> = _S526.normal_12;
    posePart_0(&(_S528), &(_S529), _S527);
    place_0(&(_S528), &(_S529));
    if(water_0(_S528.w))
    {
        var _S530 : vertexOutput_0 = vertexOutput_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f) );
        return _S530;
    }
    var _S531 : Transform_std140_0 = frame_0.light_0;
    var _S532 : vec4<f32> = Transform_apply_0(&(_S531), vec4<f32>(_S528.xyz, 1.0f));
    var _S533 : vertexOutput_0 = vertexOutput_0( _S532 );
    return _S533;
}

struct pixelOutput_9
{
    @location(0) output_10 : vec4<f32>,
};

struct pixelInput_9
{
    @location(0) point_14 : vec4<f32>,
    @location(1) normal_13 : vec4<f32>,
    @location(2) paint_14 : vec4<f32>,
    @location(3) station_7 : vec2<f32>,
    @location(4) transfer_6 : vec4<f32>,
};

@fragment
fn innerPane( _S534 : pixelInput_9, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_9
{
    var _S535 : Surface_0 = Surface_0( clip_6, _S534.point_14, _S534.normal_13, _S534.paint_14, _S534.station_7, _S534.transfer_6 );
    var _S536 : vec4<f32> = transmit_0(_S535, true, false);
    var _S537 : pixelOutput_9 = pixelOutput_9( _S536 );
    return _S537;
}

struct pixelOutput_10
{
    @location(0) output_11 : vec4<f32>,
};

struct pixelInput_10
{
    @location(0) point_15 : vec4<f32>,
    @location(1) normal_14 : vec4<f32>,
    @location(2) paint_15 : vec4<f32>,
    @location(3) station_8 : vec2<f32>,
    @location(4) transfer_7 : vec4<f32>,
};

@fragment
fn outerPane( _S538 : pixelInput_10, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_10
{
    var _S539 : Surface_0 = Surface_0( clip_7, _S538.point_15, _S538.normal_14, _S538.paint_15, _S538.station_8, _S538.transfer_7 );
    var _S540 : vec4<f32> = transmit_0(_S539, false, false);
    var _S541 : pixelOutput_10 = pixelOutput_10( _S540 );
    return _S541;
}

fn publishesDepth_0() -> bool
{
    var _S542 : bool;
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        _S542 = true;
    }
    else
    {
        _S542 = (frame_0.lighting_0.sky_0) == u32(4);
    }
    return _S542;
}

fn seaSlope_0( q_6 : vec2<f32>,  time_0 : f32,  kx_0 : vec3<f32>,  kz_0 : vec3<f32>,  amplitude_0 : vec3<f32>,  warp_0 : vec3<f32>) -> vec2<f32>
{
    var _S543 : vec3<f32> = vec3<f32>(q_6.x) * kx_0 + vec3<f32>(q_6.y) * kz_0 + warp_0;
    var _S544 : vec3<f32> = amplitude_0 * cos(_S543 - vec3<f32>(time_0) * sqrt(vec3<f32>(9.8100004196166992f) * sqrt(kx_0 * kx_0 + kz_0 * kz_0))) * (vec3<f32>(1.0f) - smoothstep(vec3<f32>(0.55000001192092896f), vec3<f32>(2.7999999523162842f), max(abs(dpdx(_S543)), abs(dpdy(_S543)))));
    return vec2<f32>(dot(kx_0, _S544), dot(kz_0, _S544));
}

fn project_0( p_20 : vec3<f32>) -> vec2<f32>
{
    var _S545 : Transform_std140_0 = frame_0.camera_0;
    var _S546 : vec4<f32> = Transform_apply_0(&(_S545), vec4<f32>(p_20, 1.0f));
    return _S546.xy / vec2<f32>(_S546.w) * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
}

fn screenCoverage_0( uv_6 : vec2<f32>) -> f32
{
    var _S547 : vec2<f32> = min(uv_6, vec2<f32>(1.0f) - uv_6);
    return smoothstep(0.0f, 0.045000001788139343f, min(_S547.x, _S547.y));
}

fn area_0( q_7 : vec2<f32>) -> f32
{
    var _S548 : vec2<f32> = dpdx(q_7);
    var _S549 : vec2<f32> = dpdy(q_7);
    return abs(_S548.x * _S549.y - _S548.y * _S549.x);
}

fn film_0( q_8 : vec2<f32>) -> f32
{
    var _S550 : vec2<i32> = vec2<i32>(floor(q_8));
    var _S551 : vec2<f32> = fract(q_8);
    var near_0 : vec2<f32> = vec2<f32>(4.0f);
    var j_3 : i32 = i32(0);
    loop
    {
        if((j_3 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var i_10 : i32 = i32(0);
        loop
        {
            if((i_10 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var _S552 : u32 = cellHash_0(_S550 + vec2<i32>(i_10, j_3));
            var _S553 : vec2<f32> = vec2<f32>(f32(i_10), f32(j_3)) - _S551 + vec2<f32>(0.75f) * (vec2<f32>(f32((_S552 & (u32(65535)))), f32((_S552 >> (u32(16))))) / vec2<f32>(6.5536e+04f) - vec2<f32>(0.5f));
            var _S554 : f32 = dot(_S553, _S553);
            var _S555 : f32 = near_0.x;
            var _S556 : vec2<f32> = vec2<f32>(min(_S555, _S554), min(near_0.y, max(_S555, _S554)));
            var _S557 : i32 = i_10 + i32(1);
            near_0 = _S556;
            i_10 = _S557;
        }
        j_3 = j_3 + i32(1);
    }
    var _S558 : f32 = near_0.x;
    return 0.55000001192092896f * (1.0f - smoothstep(0.014999999664723873f, 0.18000000715255737f, near_0.y - _S558)) + 0.44999998807907104f * smoothstep(0.02500000037252903f, 0.33000001311302185f, _S558);
}

fn shadeWater_0( s_11 : Surface_0,  ford_0 : bool) -> vec4<f32>
{
    var _S559 : vec3<f32> = s_11.point_1.xyz;
    var _S560 : vec3<f32> = frame_0.eye_0.xyz - _S559;
    var _S561 : vec3<f32> = normalize(_S560);
    var rayVariance_0 : f32;
    if(ford_0)
    {
        rayVariance_0 = s_11.paint_0.x;
    }
    else
    {
        rayVariance_0 = frame_0.motion_0.x;
    }
    var _S562 : vec2<f32> = s_11.station_1 + vec2<f32>(0.0f, rayVariance_0 * frame_0.motion_0.y);
    var _S563 : f32 = max(length(dpdx(_S562)), length(dpdy(_S562)));
    var bubble_0 : f32;
    if(ford_0)
    {
        bubble_0 = 0.78539818525314331f * rayVariance_0;
    }
    else
    {
        bubble_0 = rayVariance_0;
    }
    var _S564 : vec2<f32> = _S562.yx;
    var _S565 : vec2<f32> = vec2<f32>(2.0f);
    var _S566 : vec2<f32> = _S562 * vec2<f32>(15.0f, 23.0f) + sin(_S564 * vec2<f32>(9.0f) + vec2<f32>(bubble_0)) + _S565 * sin(_S562 * vec2<f32>(5.0f) + _S564 * vec2<f32>(3.0f) - vec2<f32>(bubble_0)) + vec2<f32>((2.0f * bubble_0));
    var _S567 : vec2<f32> = sin(_S566);
    var _S568 : bool;
    if((frame_0.lighting_0.vehicles_0) != u32(0))
    {
        _S568 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S568 = false;
    }
    var _S569 : f32 = s_11.point_1.w;
    var _S570 : bool = (_S569 < 0.93999999761581421f);
    var _S571 : vec2<f32> = vec2<f32>(0.017999999225139618f) * _S567;
    var slope_1 : vec2<f32>;
    if(ford_0)
    {
        slope_1 = vec2<f32>(0.008999999612569809f) * _S567 * vec2<f32>((1.0f - smoothstep(0.039999999105930328f, 0.15000000596046448f, _S563))) + vec2<f32>((0.012000000104308128f + 0.026000000536441803f * s_11.normal_1.w)) * sin(vec2<f32>(dot(_S562, vec2<f32>(65.0f, 43.0f)), dot(_S562, vec2<f32>(-122.0f, 87.0f))) + vec2<f32>(-17.0f, 27.0f) * vec2<f32>((rayVariance_0 * 0.78539818525314331f)) + _S567) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.008999999612569809f, 0.004999999888241291f), vec2<f32>(0.041999999433755875f, 0.019999999552965164f), vec2<f32>(_S563)));
    }
    else
    {
        slope_1 = _S571;
    }
    if(_S570)
    {
        var _S572 : vec3<f32> = sin(vec3<f32>(_S562.x) * vec3<f32>(0.62999999523162842f, -0.50999999046325684f, 0.37000000476837158f) + vec3<f32>(_S562.y) * vec3<f32>(-0.41999998688697815f, 0.8399999737739563f, 0.95999997854232788f) - vec3<f32>(rayVariance_0) * vec3<f32>(2.0f, 2.2999999523162842f, 2.5f));
        slope_1 = slope_1 * vec2<f32>((1.0f - smoothstep(0.035000000149011612f, 0.14000000059604645f, _S563))) + seaSlope_0(_S562, rayVariance_0, vec3<f32>(2.4000000953674316f, -3.0f, 10.0f), vec3<f32>(1.2000000476837158f, 6.0f, -3.0f), vec3<f32>(0.0080000003799796104f, 0.0027000000700354576f, 0.00139999995008111f), vec3<f32>(1.3999999761581421f) * _S572) + seaSlope_0(_S562, rayVariance_0, vec3<f32>(-1.3799999952316284f, 3.0799999237060547f, -4.9000000953674316f), vec3<f32>(1.1599999666213989f, -0.81999999284744263f, 2.619999885559082f), vec3<f32>(0.008999999612569809f, 0.0060000000521540642f, 0.0030000000260770321f), vec3<f32>(1.7000000476837158f) * _S572.yzx);
    }
    if(_S568)
    {
        var _S573 : vec2<f32> = vec2<f32>(saturate(2.0f * length(s_11.normal_1.xz) + s_11.normal_1.w)) * sin(vec2<f32>(dot(s_11.station_1, vec2<f32>(61.0f, 32.0f)), dot(s_11.station_1, vec2<f32>(-97.0f, 55.0f))) - vec2<f32>(rayVariance_0) * vec2<f32>(26.0f, 34.0f) + _S565 * sin(vec2<f32>(8.0f) * s_11.station_1.yx - vec2<f32>((rayVariance_0 * 3.0f)))) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.014000000432133675f, 0.0080000003799796104f), vec2<f32>(0.045000001788139343f, 0.028000000864267349f), vec2<f32>(_S563)));
        slope_1 = slope_1 + (vec2<f32>(0.88999998569488525f, 0.46000000834465027f) * vec2<f32>(0.061000000685453415f) * vec2<f32>(_S573.x) + vec2<f32>(-0.87000000476837158f, 0.49000000953674316f) * vec2<f32>(0.037000000476837158f) * vec2<f32>(_S573.y));
    }
    var _S574 : vec3<f32> = s_11.normal_1.xyz;
    var _S575 : vec3<f32> = normalize(_S574 + vec3<f32>(slope_1.x, 0.0f, slope_1.y));
    var _S576 : bool;
    if(((frame_0.detail_0[i32(0)].z) > 0.0f))
    {
        _S576 = !_S570;
    }
    else
    {
        _S576 = false;
    }
    if(_S576)
    {
        _S576 = !_S568;
    }
    else
    {
        _S576 = false;
    }
    if(_S576)
    {
        _S576 = (_S569 <= 1.125f);
    }
    else
    {
        _S576 = false;
    }
    var specularNormal_0 : vec3<f32>;
    if(_S576)
    {
        var _S577 : vec2<f32> = dpdx(_S566);
        var _S578 : vec2<f32> = dpdy(_S566);
        var _S579 : vec2<f32> = exp(- (_S577 * _S577 + _S578 * _S578) / vec2<f32>(24.0f));
        var _S580 : vec2<f32> = slope_1 * _S579;
        var _S581 : f32 = 0.00032399996416643262f * max(0.0f, 2.0f - dot(_S579, _S579));
        specularNormal_0 = normalize(_S574 + vec3<f32>(_S580.x, 0.0f, _S580.y));
        rayVariance_0 = _S581;
    }
    else
    {
        specularNormal_0 = _S575;
        rayVariance_0 = 0.0f;
    }
    var _S582 : vec3<f32> = - _S561;
    var _S583 : vec3<f32> = reflect(_S582, specularNormal_0);
    var _S584 : f32 = waterline_0();
    var _S585 : vec2<f32> = project_0(vec3<f32>(_S559.x, _S584, _S559.z));
    var _S586 : Transform_std140_0 = frame_0.camera_0;
    var _S587 : vec4<f32> = Transform_apply_0(&(_S586), vec4<f32>(specularNormal_0.x, 0.0f, specularNormal_0.z, 0.0f));
    var _S588 : vec2<f32> = _S585 + _S587.xy * vec2<f32>(0.028000000864267349f, -0.028000000864267349f);
    if(_S568)
    {
        _S576 = true;
    }
    else
    {
        _S576 = _S570;
    }
    if(_S576)
    {
        _S576 = true;
    }
    else
    {
        _S576 = ford_0;
    }
    var mirrorUV_0 : vec2<f32>;
    if(_S576)
    {
        var _S589 : vec3<f32> = _S559 + _S583 * vec3<f32>(0.51999998092651367f);
        mirrorUV_0 = project_0(vec3<f32>(_S589.x, 2.0f * _S584 - _S589.y, _S589.z));
    }
    else
    {
        mirrorUV_0 = _S588;
    }
    var reflected_0 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (mirrorUV_0), (0.0f)));
    if(_S568)
    {
        _S576 = true;
    }
    else
    {
        _S576 = _S570;
    }
    if(_S576)
    {
        _S576 = true;
    }
    else
    {
        _S576 = ford_0;
    }
    var reflected_1 : vec4<f32>;
    if(_S576)
    {
        reflected_1 = reflected_0 * vec4<f32>(screenCoverage_0(mirrorUV_0));
    }
    else
    {
        reflected_1 = reflected_0;
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        specularNormal_0 = seaSky_0(_S583, 0.55000001192092896f, environmentClear_0(_S583, 0.0f));
    }
    else
    {
        specularNormal_0 = skyline_0(_S583, sqrt(rayVariance_0));
    }
    var _S590 : vec3<f32> = reflected_1.xyz;
    var _S591 : f32 = reflected_1.w;
    var _S592 : f32 = 1.0f - _S591;
    if(ford_0)
    {
        specularNormal_0 = environment_0(_S583, 0.10000000149011612f);
    }
    var _S593 : vec3<f32> = _S590 + vec3<f32>(_S592) * specularNormal_0;
    var _S594 : bool = (_S569 > 1.125f);
    if(_S594)
    {
        slope_1 = project_0(_S559);
    }
    else
    {
        slope_1 = _S585;
    }
    var _S595 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (slope_1), (0.0f)));
    var _S596 : f32 = _S595.w;
    var _S597 : f32 = _S559.y;
    var _S598 : f32 = _S596 + (_S597 - _S584);
    var _S599 : vec3<f32> = refract(_S582, _S575, 0.75f);
    var _S600 : f32 = max(0.0f, _S598) / max(0.34999999403953552f, - _S599.y);
    var _S601 : vec2<f32> = project_0(_S559 + _S599 * vec3<f32>(_S600));
    var _S602 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (_S601), (0.0f)));
    var _S603 : vec3<f32> = refract(- frame_0.sun_0.xyz, _S575, 0.75f);
    var _S604 : vec2<f32> = _S559.xz;
    var _S605 : f32 = clamp(area_0(_S604) / max(9.99999993922529029e-09f, area_0(_S604 + _S603.xz * vec2<f32>(_S598) / vec2<f32>(max(0.30000001192092896f, - _S603.y)))), 0.15000000596046448f, 6.0f);
    var _S606 : f32 = visibility_0(_S559, _S575);
    var _S607 : vec3<f32> = vec3<f32>(- _S600);
    var _S608 : vec3<f32> = vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f) * vec3<f32>((0.41999998688697815f + 0.57999998331069946f * _S606));
    var _S609 : vec3<f32> = mix(_S595, _S602, vec4<f32>(smoothstep(0.0f, 0.045000001788139343f, _S602.w))).xyz;
    var transmission_1 : vec3<f32> = mix(_S608, _S609 * vec3<f32>((1.0f + 0.55000001192092896f * _S605)) + vec3<f32>((max(0.0f, _S605 - 1.0f) * _S606)) * vec3<f32>(0.054999999701976776f, 0.20999999344348907f, 0.2199999988079071f), exp(_S607 * vec3<f32>(5.0f, 1.940000057220459f, 1.3600000143051147f)));
    if(_S568)
    {
        _S568 = true;
    }
    else
    {
        _S568 = _S570;
    }
    var transmission_2 : vec3<f32>;
    if(_S568)
    {
        transmission_2 = mix(_S608, transmission_1, vec3<f32>(screenCoverage_0(_S601)));
    }
    else
    {
        transmission_2 = transmission_1;
    }
    var _S610 : f32 = 1.0f - saturate(dot(_S561, _S575));
    var _S611 : f32 = mix(0.020999999716877937f + 0.97899997234344482f * pow(_S610, 5.0f), 1.0f, 0.4699999988079071f * _S591 * _S610);
    var _S612 : f32 = 460.0f / (1.0f + 460.0f * rayVariance_0);
    var _S613 : vec3<f32> = vec3<f32>((pow(saturate(dot(_S583, frame_0.sun_0.xyz)), _S612) * _S606 * ((_S612 + 1.0f) / 461.0f)));
    var color_6 : vec3<f32> = mix(transmission_2, _S593, vec3<f32>(_S611)) + vec3<f32>(4.0f, 2.0f, 0.80000001192092896f) * _S613;
    var color_7 : vec3<f32>;
    if(_S594)
    {
        color_7 = mix(_S595.xyz, color_6, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, _S596 + _S597)));
    }
    else
    {
        color_7 = color_6;
    }
    if(ford_0)
    {
        var _S614 : vec3<f32> = vec3<f32>(0.012000000104308128f, 0.14800000190734863f, 0.14200000464916229f) * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S606));
        if(((s_11.paint_0.y) > 0.5f))
        {
            rayVariance_0 = 1.0f;
        }
        else
        {
            rayVariance_0 = 1.0f + 0.36000001430511475f * (min(_S605, 3.0f) - 1.0f) * _S606;
        }
        color_7 = mix(mix(_S595.xyz * vec3<f32>(0.81000000238418579f), mix(_S614, _S609 * vec3<f32>((0.74000000953674316f * rayVariance_0)), exp(_S607 * vec3<f32>(15.0f, 6.0f, 5.0f))), vec3<f32>((screenCoverage_0(_S601) * smoothstep(0.0f, 0.023000000044703484f, _S598)))), _S593, vec3<f32>(((0.11999999731779099f + 0.87999999523162842f * _S611) * smoothstep(-0.0030000000260770321f, 0.012000000104308128f, _S598)))) + vec3<f32>(3.2000000476837158f, 2.7999999523162842f, 2.25f) * _S613;
    }
    else
    {
        color_7 = mix(color_7, s_11.paint_0.xyz * vec3<f32>((0.80000001192092896f + _S606)), vec3<f32>(saturate(s_11.paint_0.w * 1.4199999570846558f)));
    }
    var _S615 : f32 = s_11.normal_1.w;
    if((_S615 > 0.0010000000474974513f))
    {
        var _S616 : f32 = 1.0f - smoothstep(0.016000000759959221f, 0.11500000208616257f, _S563);
        if((_S616 > 0.0f))
        {
            var _S617 : f32 = frame_0.motion_0.y / 120.0f;
            var i_11 : i32 = i32(0);
            bubble_0 = 0.0f;
            loop
            {
                if((i_11 < i32(4)))
                {
                }
                else
                {
                    break;
                }
                var _S618 : vec2<f32> = _S562 + vec2<f32>(0.0f, (f32(i_11) - 1.5f) * _S617 * 0.25f);
                var filmSum_0 : f32 = bubble_0 + film_0((_S618 + vec2<f32>(0.024000000208616257f) * _S567 + vec2<f32>(0.014000000432133675f) * sin(vec2<f32>(24.0f) * _S618.yx + _S565 * _S567)) * vec2<f32>(15.0f, 8.0f));
                i_11 = i_11 + i32(1);
                bubble_0 = filmSum_0;
            }
            bubble_0 = mix(0.43000000715255737f, bubble_0 * 0.25f, _S616);
        }
        else
        {
            bubble_0 = 0.43000000715255737f;
        }
        var _S619 : f32 = saturate(_S615);
        var _S620 : f32 = smoothstep(0.15999999642372131f, 0.86000001430511475f, _S619 * (0.38999998569488525f + 1.2200000286102295f * bubble_0 + 0.11999999731779099f * _S567.x * _S616));
        color_7 = mix(color_7, mix(vec3<f32>(0.037999998778104782f, 0.34000000357627869f, 0.49000000953674316f), vec3<f32>(0.77999997138977051f, 0.97000002861022949f, 1.0f), vec3<f32>(_S620)) * vec3<f32>((0.61000001430511475f + 0.64999997615814209f * _S606 * (0.41999998688697815f + 0.57999998331069946f * saturate(dot(_S575, frame_0.sun_0.xyz))))), vec3<f32>(saturate(_S619 * 0.11999999731779099f + _S620 * 0.81000000238418579f)));
    }
    return vec4<f32>(aerial_0(mist_0(color_7, _S560), _S559), 0.0f);
}

struct pixelOutput_11
{
    @location(0) output_12 : vec4<f32>,
};

struct pixelInput_11
{
    @location(0) point_16 : vec4<f32>,
    @location(1) normal_15 : vec4<f32>,
    @location(2) paint_16 : vec4<f32>,
    @location(3) station_9 : vec2<f32>,
    @location(4) transfer_8 : vec4<f32>,
};

@fragment
fn shade( _S621 : pixelInput_11, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_11
{
    var _S622 : Surface_0 = Surface_0( clip_8, _S621.point_16, _S621.normal_15, _S621.paint_16, _S621.station_9, _S621.transfer_8 );
    var _S623 : vec3<f32> = _S621.normal_15.xyz;
    if(((dot(_S623, _S623)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S624 : vec3<f32> = _S621.point_16.xyz;
    var _S625 : vec3<f32> = frame_0.eye_0.xyz - _S624;
    var _S626 : f32 = _S621.point_16.w;
    if(!water_0(_S626))
    {
        var _S627 : f32;
        if(((abs(_S626 - 5.0f)) < 0.5f))
        {
            _S627 = clip_8.w;
        }
        else
        {
            if(publishesDepth_0())
            {
                _S627 = - clip_8.w;
            }
            else
            {
                _S627 = 0.0f;
            }
        }
        var _S628 : pixelOutput_11 = pixelOutput_11( vec4<f32>(aerial_0(mist_0(solid_0(_S622, frame_0.eye_0.xyz), _S625), _S624), _S627) );
        return _S628;
    }
    var _S629 : pixelOutput_11 = pixelOutput_11( shadeWater_0(_S622, ((frame_0.waterPlane_0.z) > 0.0f)) );
    return _S629;
}

struct ScreenPoint_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_6 : vec2<f32>,
};

fn screen_0( id_0 : ptr<function, u32>) -> ScreenPoint_0
{
    var s_12 : ScreenPoint_0;
    var _S630 : vec2<f32> = vec2<f32>(f32(((((*id_0) << (u32(1)))) & (u32(2)))), f32(((*id_0) & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_12.ndc_6 = _S630;
    s_12.clip_9 = vec4<f32>(_S630, 1.0f, 1.0f);
    return s_12;
}

@vertex
fn screen(@builtin(vertex_index) id_1 : u32) -> ScreenPoint_0
{
    var s_13 : ScreenPoint_0;
    var _S631 : vec2<f32> = vec2<f32>(f32((((id_1 << (u32(1)))) & (u32(2)))), f32((id_1 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_13.ndc_6 = _S631;
    s_13.clip_9 = vec4<f32>(_S631, 1.0f, 1.0f);
    return s_13;
}

@vertex
fn screenFar(@builtin(vertex_index) id_2 : u32) -> ScreenPoint_0
{
    var _S632 : u32 = id_2;
    var _S633 : ScreenPoint_0 = screen_0(&(_S632));
    var s_14 : ScreenPoint_0 = _S633;
    s_14.clip_9[i32(2)] = 0.0f;
    return s_14;
}

struct pixelOutput_12
{
    @location(0) output_13 : vec4<f32>,
};

struct pixelInput_12
{
    @location(0) ndc_7 : vec2<f32>,
};

@fragment
fn sky( _S634 : pixelInput_12) -> pixelOutput_12
{
    var _S635 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S636 : vec4<f32> = Transform_apply_0(&(_S635), vec4<f32>(_S634.ndc_7, 0.5f, 1.0f));
    var _S637 : vec3<f32> = normalize(_S636.xyz - frame_0.eye_0.xyz * vec3<f32>(_S636.w));
    var _S638 : pixelOutput_12 = pixelOutput_12( vec4<f32>(skyline_0(_S637, 0.0f) + beam_0(_S637, 60.0f), 0.0f) );
    return _S638;
}

struct Patch_0
{
     beat_0 : f32,
     swell_0 : f32,
     glow_1 : f32,
     tension_0 : f32,
};

fn Patch_x24init_0( beat_1 : f32,  swell_1 : f32,  glow_2 : f32,  tension_1 : f32) -> Patch_0
{
    var _S639 : Patch_0;
    _S639.beat_0 = beat_1;
    _S639.swell_0 = swell_1;
    _S639.glow_1 = glow_2;
    _S639.tension_0 = tension_1;
    return _S639;
}

fn rotate_0( p_21 : vec2<f32>,  a_2 : f32) -> vec2<f32>
{
    return p_21 * vec2<f32>(cos(a_2)) + vec2<f32>(- p_21.y, p_21.x) * vec2<f32>(sin(a_2));
}

fn jewels_0( p_22 : vec3<f32>,  c_5 : Patch_0) -> f32
{
    var _S640 : vec3<f32> = p_22;
    var _S641 : vec2<f32> = rotate_0(p_22.xz, 0.31999999284744263f * c_5.beat_0 + p_22.y * (0.72000002861022949f + 0.2800000011920929f * cos(c_5.beat_0 * 0.51999998092651367f) + 0.5f * c_5.tension_0));
    _S640.x = _S641.x;
    _S640.z = _S641.y;
    var _S642 : f32 = (_S640[i32(1)] + 0.090000003576278687f * sin(5.0f * _S640.z + 3.1415901184082031f * c_5.beat_0)) / (1.0f - 0.11999999731779099f * c_5.swell_0);
    _S640[i32(1)] = _S642;
    var bound_0 : f32 = abs(_S640.y) - 1.2899999618530273f;
    var level_0 : f32 = _S640.y / 0.37999999523162842f;
    var row_0 : f32 = round(level_0);
    _S640[i32(1)] = _S642 - row_0 * 0.37999999523162842f;
    var _S643 : vec2<f32> = rotate_0(_S640.xz, -0.6981317400932312f * round(atan2(_S640.z, _S640.x) / 0.6981317400932312f));
    _S640.x = _S643.x;
    _S640.z = _S643.y;
    _S640[i32(0)] = _S640[i32(0)] - (0.4699999988079071f + 0.065999999642372131f * cos(level_0 * 1.6000000238418579f - 1.3500000238418579f * c_5.beat_0) + 0.098999999463558197f * c_5.swell_0);
    var _S644 : vec3<f32> = abs(_S640);
    _S640 = _S644;
    var _S645 : f32 = _S644.x;
    var _S646 : f32 = _S644.y;
    var _S647 : f32 = _S644.z;
    return max(bound_0, min((_S645 + _S646 + _S647 - (0.10599999874830246f + 0.045000001788139343f * c_5.swell_0 + 0.037000000476837158f * cos(2.0f * row_0 + c_5.beat_0))) * 0.57735002040863037f, min(min(length(_S644.xy), length(_S644.xz)), length(vec2<f32>(_S645, (_S646 - _S647) * 0.7070000171661377f))) - 0.008999999612569809f));
}

fn meld_0( a_3 : f32,  b_2 : f32,  k_2 : f32) -> f32
{
    var _S648 : f32 = max(k_2 - abs(a_3 - b_2), 0.0f);
    return min(a_3, b_2) - _S648 * _S648 * 0.25f / k_2;
}

fn porcelain_0( p_23 : vec3<f32>,  c_6 : Patch_0) -> f32
{
    var _S649 : vec3<f32> = p_23;
    var _S650 : vec2<f32> = rotate_0(p_23.xz, c_6.beat_0 * 0.40999999642372131f + p_23.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_6.beat_0) + 0.47999998927116394f * c_6.tension_0));
    _S649.x = _S650.x;
    _S649.z = _S650.y;
    var _S651 : f32 = 0.085000000894069672f * c_6.swell_0;
    _S649[i32(1)] = _S649[i32(1)] * (1.059999942779541f + _S651);
    var _S652 : f32 = 0.31999999284744263f + _S651;
    var d_1 : f32 = 10.0f;
    var i_12 : i32 = i32(-1);
    loop
    {
        if((i_12 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var _S653 : f32 = f32(i_12);
        var phase_2 : f32 = 0.87000000476837158f * c_6.beat_0 + _S653 * 2.0999999046325684f;
        var _S654 : f32 = cos(phase_2);
        var _S655 : vec3<f32> = _S649 - vec3<f32>(0.0f, _S653 * 0.68000000715255737f, 0.12999999523162842f * _S654);
        var q_9 : vec3<f32> = _S655;
        var _S656 : vec2<f32> = rotate_0(_S655.xy, 0.62000000476837158f * sin(phase_2));
        q_9.x = _S656.x;
        q_9.y = _S656.y;
        q_9[i32(0)] = abs(q_9.x) - 0.28999999165534973f - 0.094999998807907104f * _S654;
        q_9[i32(1)] = q_9[i32(1)] * 0.80000001192092896f;
        var _S657 : f32 = meld_0(d_1, length(q_9) - _S652, 0.31000000238418579f);
        var _S658 : i32 = i_12 + i32(1);
        d_1 = _S657;
        i_12 = _S658;
    }
    return d_1 + 0.026000000536441803f * sin(10.0f * _S649.x + 2.0f * _S649.y) * cos(6.0f * _S649.z - c_6.beat_0 * 0.5f);
}

fn field_0( p_24 : vec3<f32>,  c_7 : Patch_0,  crystal_0 : bool) -> f32
{
    var _S659 : f32;
    if(crystal_0)
    {
        _S659 = jewels_0(p_24, c_7);
    }
    else
    {
        _S659 = porcelain_0(p_24, c_7);
    }
    return _S659;
}

fn gradient_0( p_25 : vec3<f32>,  c_8 : Patch_0,  crystal_1 : bool) -> vec3<f32>
{
    const _S660 : vec3<f32> = vec3<f32>(0.0020000000949949026f, 0.0f, 0.0f);
    const _S661 : vec3<f32> = vec3<f32>(0.0f, 0.0020000000949949026f, 0.0f);
    const _S662 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0020000000949949026f);
    return normalize(vec3<f32>(field_0(p_25 + _S660, c_8, crystal_1) - field_0(p_25 - _S660, c_8, crystal_1), field_0(p_25 + _S661, c_8, crystal_1) - field_0(p_25 - _S661, c_8, crystal_1), field_0(p_25 + _S662, c_8, crystal_1) - field_0(p_25 - _S662, c_8, crystal_1)));
}

fn material_2( p_26 : vec3<f32>,  ray_9 : vec3<f32>,  c_9 : Patch_0,  crystal_2 : bool,  mist_1 : vec3<f32>) -> vec3<f32>
{
    var n_9 : vec3<f32> = gradient_0(p_26, c_9, crystal_2);
    var key_0 : vec3<f32> = normalize(vec3<f32>(-0.64999997615814209f, 0.85000002384185791f, 0.54000002145767212f));
    var rim_0 : f32 = pow(saturate(1.0f + dot(n_9, ray_9)), 2.0f);
    var ao_0 : f32 = saturate(field_0(p_26 + n_9 * vec3<f32>(0.14000000059604645f), c_9, crystal_2) / 0.14000000059604645f);
    var n_10 : vec3<f32>;
    var col_0 : vec3<f32>;
    if(crystal_2)
    {
        var _S663 : f32 = p_26.z;
        var col_1 : vec3<f32> = mix(vec3<f32>(0.012000000104308128f, 0.68999999761581421f, 0.8399999737739563f), vec3<f32>(1.6000000238418579f, 0.34000000357627869f, 0.043999999761581421f), vec3<f32>(smoothstep(0.36000001430511475f, 0.8399999737739563f, sin(6.0f * p_26.y - c_9.beat_0 * 1.5700000524520874f + 2.0f * _S663)))) * vec3<f32>((0.054999999701976776f + 0.70999997854232788f * pow(saturate(dot(n_9, key_0) * 0.5f + 0.5f), 3.0f) + rim_0 * 1.7000000476837158f + 0.62999999523162842f * c_9.glow_1 * ao_0)) * vec3<f32>((0.47999998927116394f + 1.4500000476837158f * smoothstep(-0.40000000596046448f, 0.80000001192092896f, _S663))) + mist_1;
        n_10 = n_9;
        col_0 = col_1;
    }
    else
    {
        var n_11 : vec3<f32> = normalize(n_9 + vec3<f32>((0.043000001460313797f * cos((length(p_26.xy + vec2<f32>(0.17000000178813934f, 0.11999999731779099f)) + p_26.z * 0.2199999988079071f + 0.043999999761581421f * sin(6.0f * p_26.y + c_9.beat_0 * 0.51999998092651367f)) * 155.0f))) * vec3<f32>(1.0f, 0.37999999523162842f, 0.11999999731779099f));
        var light_10 : f32 = saturate(0.52999997138977051f + 0.56000000238418579f * dot(n_11, key_0));
        var col_2 : vec3<f32> = mix(vec3<f32>(0.27000001072883606f, 0.0060000000521540642f, 0.13699999451637268f), vec3<f32>(1.6200000047683716f, 0.51999998092651367f, 0.20999999344348907f), vec3<f32>((light_10 * light_10))) * vec3<f32>((0.18999999761581421f + 0.93000000715255737f * light_10)) * vec3<f32>((0.14000000059604645f + 0.92000001668930054f * ao_0)) + vec3<f32>(0.090000003576278687f, 0.63999998569488525f, 1.1499999761581421f) * vec3<f32>(rim_0) * vec3<f32>((0.33000001311302185f + c_9.glow_1));
        n_10 = n_11;
        col_0 = col_2;
    }
    var r_6 : vec3<f32> = reflect(ray_9, n_10);
    var _S664 : f32 = saturate(dot(r_6, key_0));
    var _S665 : f32;
    if(crystal_2)
    {
        _S665 = 16.0f;
    }
    else
    {
        _S665 = 45.0f;
    }
    return col_0 + (vec3<f32>(pow(_S664, _S665)) * vec3<f32>(2.0f, 1.8700000047683716f, 1.3999999761581421f) + vec3<f32>(pow(saturate(dot(r_6, normalize(vec3<f32>(1.0f, 0.20000000298023224f, -0.47999998927116394f)))), 13.0f)) * vec3<f32>(0.38999998569488525f, 1.0f, 1.7999999523162842f)) * vec3<f32>((0.60000002384185791f + 1.6000000238418579f * c_9.glow_1));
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
    var c_10 : Patch_0 = Patch_x24init_0(frame_0.patchControls_0.x, frame_0.patchControls_0.y, frame_0.patchControls_0.z, frame_0.patchControls_0.w);
    var crystal_3 : bool = ((frame_0.optics_0.x) > 1.5f);
    var _S666 : vec2<f32>;
    if((sample_0 < u32(2)))
    {
        _S666 = vec2<f32>(0.25f, 0.64999997615814209f);
    }
    else
    {
        _S666 = vec2<f32>(0.64999997615814209f, -0.25f);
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
    var ndc_8 : vec2<f32> = (floor(position_1.xy) + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f) + _S666 * vec2<f32>(distance_1) * frame_0.motion_0.zw;
    var uv_7 : vec2<f32> = ndc_8 * vec2<f32>(frame_0.optics_0.z, 1.0f) / vec2<f32>(min(frame_0.optics_0.z, 0.5625f));
    var _S667 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S668 : vec4<f32> = Transform_apply_0(&(_S667), vec4<f32>(ndc_8, 0.5f, 1.0f));
    const center_3 : vec3<f32> = vec3<f32>(0.0f, 1.6499999761581421f, 0.0f);
    const flip_0 : vec3<f32> = vec3<f32>(1.0f, 1.0f, -1.0f);
    var ro_0 : vec3<f32> = (frame_0.eye_0.xyz - center_3) * flip_0;
    var ray_10 : vec3<f32> = normalize(_S668.xyz - frame_0.eye_0.xyz * vec3<f32>(_S668.w)) * flip_0;
    var bg_0 : vec3<f32>;
    if(crystal_3)
    {
        bg_0 = vec3<f32>(0.0010000000474974513f, 0.0040000001899898052f, 0.014000000432133675f);
    }
    else
    {
        bg_0 = vec3<f32>(0.02199999988079071f, 0.0060000000521540642f, 0.032000001519918442f);
    }
    var p_27 : vec3<f32>;
    if(crystal_3)
    {
        p_27 = vec3<f32>(0.0f, 0.071999996900558472f, 0.082000002264976501f);
    }
    else
    {
        p_27 = vec3<f32>(0.18999999761581421f, 0.024000000208616257f, 0.0099999997764825821f);
    }
    var bg_1 : vec3<f32> = bg_0 + p_27 * vec3<f32>(exp(-1.5f * length(uv_7 + vec2<f32>(0.5f, -0.6600000262260437f))));
    var _S669 : f32 = length(ro_0);
    var _S670 : f32 = _S669 - 1.6499999761581421f;
    p_27 = ro_0;
    var i_13 : i32 = i32(0);
    distance_1 = _S670;
    var aura_0 : f32 = 0.0f;
    loop
    {
        var _S671 : i32;
        if(crystal_3)
        {
            _S671 = i32(160);
        }
        else
        {
            _S671 = i32(100);
        }
        if((i_13 < _S671))
        {
        }
        else
        {
            hit_1 = false;
            break;
        }
        var p_28 : vec3<f32> = ro_0 + vec3<f32>(distance_1) * ray_10;
        var d_2 : f32 = field_0(p_28, c_10, crystal_3);
        if((d_2 < 0.0010000000474974513f))
        {
            hit_1 = true;
            p_27 = p_28;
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
        var _S672 : f32;
        if(crystal_3)
        {
            _S672 = 0.46000000834465027f;
        }
        else
        {
            _S672 = 0.57999998331069946f;
        }
        var distance_2 : f32 = distance_1 + d_2 * _S672;
        if((distance_2 > (_S669 + 1.6499999761581421f)))
        {
            hit_1 = false;
            p_27 = p_28;
            aura_0 = aura_1;
            break;
        }
        var _S673 : i32 = i_13 + i32(1);
        p_27 = p_28;
        i_13 = _S673;
        distance_1 = distance_2;
        aura_0 = aura_1;
    }
    var mist_2 : vec3<f32> = vec3<f32>(aura_0) * vec3<f32>(0.019999999552965164f, 0.38999998569488525f, 0.56999999284744263f) * vec3<f32>((0.69999998807907104f + c_10.glow_1));
    var result_0 : StudySample_0;
    result_0.color_8 = vec4<f32>(bg_1 + mist_2, 0.0f);
    result_0.depth_0 = 1.0f;
    if(hit_1)
    {
        var _S674 : Transform_std140_0 = frame_0.camera_0;
        var _S675 : vec4<f32> = Transform_apply_0(&(_S674), vec4<f32>(center_3 + p_27 * flip_0, 1.0f));
        result_0.depth_0 = _S675.z / _S675.w;
        result_0.color_8 = vec4<f32>(material_2(p_27, ray_10, c_10, crystal_3, mist_2), 1.0f);
    }
    return result_0;
}

struct pixelOutput_13
{
    @location(0) output_14 : vec4<f32>,
};

struct pixelInput_13
{
    @location(0) point_17 : vec4<f32>,
    @location(1) normal_16 : vec4<f32>,
    @location(2) paint_17 : vec4<f32>,
    @location(3) station_10 : vec2<f32>,
    @location(4) transfer_9 : vec4<f32>,
};

@fragment
fn shadeTerrain( _S676 : pixelInput_13, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_13
{
    var _S677 : Surface_0;
    _S677.clip_0 = clip_10;
    _S677.point_1 = _S676.point_17;
    _S677.normal_1 = _S676.normal_16;
    _S677.paint_0 = _S676.paint_17;
    _S677.station_1 = _S676.station_10;
    _S677.transfer_0 = _S676.transfer_9;
    if(((dot(_S677.normal_1.xyz, _S677.normal_1.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S677.point_1[i32(3)] = select(24.0f, 25.0f, ((_S677.point_1.w) > 24.5f));
    var _S678 : vec3<f32> = _S677.point_1.xyz;
    var _S679 : vec3<f32> = frame_0.eye_0.xyz;
    var _S680 : pixelOutput_13 = pixelOutput_13( vec4<f32>(aerial_0(mist_0(shadeMaterial_0(_S677, _S679, vec4<f32>(0.0f)), _S679 - _S678), _S678), 0.0f) );
    return _S680;
}

struct pixelOutput_14
{
    @location(0) output_15 : vec4<f32>,
};

struct pixelInput_14
{
    @location(0) point_18 : vec4<f32>,
    @location(1) normal_17 : vec4<f32>,
    @location(2) paint_18 : vec4<f32>,
    @location(3) station_11 : vec2<f32>,
    @location(4) transfer_10 : vec4<f32>,
};

@fragment
fn shadeLake( _S681 : pixelInput_14, @builtin(position) clip_11 : vec4<f32>) -> pixelOutput_14
{
    var _S682 : Surface_0;
    _S682.clip_0 = clip_11;
    _S682.point_1 = _S681.point_18;
    _S682.normal_1 = _S681.normal_17;
    _S682.paint_0 = _S681.paint_18;
    _S682.station_1 = _S681.station_11;
    _S682.transfer_0 = _S681.transfer_10;
    if(((dot(_S682.normal_1.xyz, _S682.normal_1.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S682.point_1[i32(3)] = 1.3999999761581421f;
    var _S683 : pixelOutput_14 = pixelOutput_14( shadeWater_0(_S682, true) );
    return _S683;
}

struct pixelOutput_15
{
    @location(0) output_16 : vec4<f32>,
};

struct pixelInput_15
{
    @location(0) point_19 : vec4<f32>,
    @location(1) normal_18 : vec4<f32>,
    @location(2) paint_19 : vec4<f32>,
    @location(3) station_12 : vec2<f32>,
    @location(4) transfer_11 : vec4<f32>,
};

@fragment
fn shadeDry( _S684 : pixelInput_15, @builtin(position) clip_12 : vec4<f32>) -> pixelOutput_15
{
    var _S685 : Surface_0 = Surface_0( clip_12, _S684.point_19, _S684.normal_18, _S684.paint_19, _S684.station_12, _S684.transfer_11 );
    var _S686 : vec3<f32> = _S684.normal_18.xyz;
    if(((dot(_S686, _S686)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S687 : vec3<f32> = _S684.point_19.xyz;
    var _S688 : vec3<f32> = frame_0.eye_0.xyz;
    var _S689 : vec3<f32> = aerial_0(mist_0(solid_0(_S685, _S688), _S688 - _S687), _S687);
    var _S690 : f32;
    if(((abs(_S684.point_19.w - 5.0f)) < 0.5f))
    {
        _S690 = clip_12.w;
    }
    else
    {
        if(publishesDepth_0())
        {
            _S690 = - clip_12.w;
        }
        else
        {
            _S690 = 0.0f;
        }
    }
    var _S691 : pixelOutput_15 = pixelOutput_15( vec4<f32>(_S689, _S690) );
    return _S691;
}
