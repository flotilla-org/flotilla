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
    var _S25 : bool;
    if((_S22.w) == 15.0f)
    {
        _S25 = ((*pose_2).translation_0.w) == 0.0f;
    }
    else
    {
        _S25 = false;
    }
    if(_S25)
    {
        s_1.station_1[i32(0)] = (*pose_2).right_0.x;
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
    if((_S36.w) == 15.0f)
    {
        _S39 = (_S34.translation_1.w) == 0.0f;
    }
    else
    {
        _S39 = false;
    }
    if(_S39)
    {
        s_2.station_1[i32(0)] = _S34.right_2.x;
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

fn deckContact_0( receiver_0 : u32,  p_7 : vec2<f32>,  r_0 : vec3<f32>) -> f32
{
    var _S115 : vec2<f32> = r_0.xz / vec2<f32>(max(0.25f, r_0.y));
    var _S116 : f32 = 1.0f / max(9.9999997473787516e-05f, dot(_S115, _S115));
    var shade_0 : f32 = 0.0f;
    var i_2 : i32 = i32(0);
    loop
    {
        if((i_2 < i32(5)))
        {
        }
        else
        {
            break;
        }
        var _S117 : vec4<f32> = receivers_0[receiver_0].sliders_0[i_2];
        var _S118 : vec2<f32> = p_7 - receivers_0[receiver_0].sliders_0[i_2].xy;
        var _S119 : bool;
        if(((receivers_0[receiver_0].sliders_0[i_2].z) > 0.0f))
        {
            _S119 = (all((((abs(_S118)) < (_S117.zw + vec2<f32>(50.0f))))));
        }
        else
        {
            _S119 = false;
        }
        if(_S119)
        {
            var _S120 : vec2<f32> = _S117.zw;
            var _S121 : vec2<f32> = vec2<f32>(0.0f);
            var _S122 : vec2<f32> = max(abs(_S118) - _S120, _S121);
            var _S123 : vec2<f32> = max(abs(_S118 + vec2<f32>(clamp(- dot(_S118, _S115) * _S116, 4.25f, 10.350000381469727f)) * _S115) - _S120, _S121);
            shade_0 = max(shade_0, 0.20000000298023224f * exp2(- dot(_S122, _S122) / 8.0f) + 0.76999998092651367f * exp2(- dot(_S123, _S123) / 6.0f));
        }
        i_2 = i_2 + i32(1);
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
        var _S124 : f32 = max(0.0f, length(p_7 - receivers_0[receiver_0].dials_0[j_0].xy) - receivers_0[receiver_0].dials_0[j_0].z);
        var _S125 : f32 = receivers_0[receiver_0].dials_0[j_0].w;
        if((_S125 > 0.0f))
        {
            shade_0 = max(shade_0, 0.34999999403953552f * exp2(- _S124 * 8.0f / _S125));
        }
        j_0 = j_0 + i32(1);
    }
    return 1.0f - shade_0;
}

fn bankContact_0( receiver_1 : u32,  p_8 : vec2<f32>) -> f32
{
    var shade_1 : f32 = 0.0f;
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
        var _S126 : vec4<f32> = receivers_0[receiver_1].banks_0[i_3];
        var _S127 : vec2<f32> = receivers_0[receiver_1].banks_0[i_3].zw;
        if((all((((abs(_S127)) > vec2<f32>(0.0f))))))
        {
            var _S128 : vec2<f32>;
            if(i_3 == i32(0))
            {
                _S128 = receivers_0[receiver_1].padExtent_0.xy;
            }
            else
            {
                _S128 = receivers_0[receiver_1].padExtent_0.zw;
            }
            var _S129 : vec2<f32> = p_8 - _S126.xy;
            var _S130 : vec2<f32> = vec2<f32>(0.0f);
            var _S131 : vec2<f32> = max(abs(_S129 - clamp(round(_S129 / _S127), _S130, vec2<f32>(3.0f)) * _S127) - _S128, _S130);
            shade_1 = max(shade_1, 0.4699999988079071f * exp2(- dot(_S131, _S131) / 26.0f));
        }
        i_3 = i_3 + i32(1);
    }
    return 1.0f - shade_1;
}

struct LightPlane_0
{
     centre_0 : vec3<f32>,
     axis_0 : vec3<f32>,
     right_4 : vec3<f32>,
     up_3 : vec3<f32>,
};

fn LightPlane_x24init_0( centre_1 : vec3<f32>,  axis_1 : vec3<f32>,  right_5 : vec3<f32>,  up_4 : vec3<f32>) -> LightPlane_0
{
    var _S132 : LightPlane_0;
    _S132.centre_0 = centre_1;
    _S132.axis_0 = axis_1;
    _S132.right_4 = right_5;
    _S132.up_3 = up_4;
    return _S132;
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
    var _S133 : vec3<f32> = light_3.centre_2 * vec3<f32>(1.0f, 1.0f, zSign_0);
    var _S134 : vec3<f32> = normalize(_S133 - vec3<f32>(0.0f, 99.0f, 8.0f * zSign_0));
    var _S135 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S134));
    return LightPlane_x24init_0(_S133, _S134, _S135, cross(_S134, _S135));
}

fn panelFlux_0( light_4 : Panel_0,  club_1 : f32) -> vec3<f32>
{
    return mix(light_4.studio_0, light_4.club_0, vec3<f32>(club_1));
}

fn fittedPanel_0( p_9 : vec3<f32>,  r_1 : vec3<f32>,  light_5 : Panel_0,  blur_0 : f32,  club_2 : f32) -> vec3<f32>
{
    var _S136 : LightPlane_0 = panelPlane_0(light_5, -1.0f);
    var _S137 : f32 = dot(_S136.centre_0 - p_9, _S136.axis_0) / max(0.0099999997764825821f, dot(r_1, _S136.axis_0));
    var _S138 : vec3<f32> = p_9 + r_1 * vec3<f32>(_S137) - _S136.centre_0;
    var _S139 : f32 = max(1.0f, blur_0 * _S137);
    var _S140 : vec2<f32> = vec2<f32>(1.0f) - smoothstep(vec2<f32>(- _S139), vec2<f32>(_S139), abs(vec2<f32>(dot(_S138, _S136.right_4), dot(_S138, _S136.up_3))) - vec2<f32>(0.5f) * light_5.size_0);
    var _S141 : f32 = _S140.x * _S140.y * saturate(_S137 * 0.0099999997764825821f);
    if(club_2 == 0.0f)
    {
        return vec3<f32>(_S141);
    }
    return vec3<f32>(_S141) * (panelFlux_0(light_5, club_2) / light_5.studio_0);
}

fn hash2_0( p_10 : vec2<f32>) -> f32
{
    var q_3 : vec3<f32> = fract(p_10.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_4 : vec3<f32> = q_3 + vec3<f32>(dot(q_3, q_3.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_4.x + q_4.y) * q_4.z);
}

fn noise2_0( p_11 : vec2<f32>) -> f32
{
    var i_4 : vec2<f32> = floor(p_11);
    var f_0 : vec2<f32> = fract(p_11);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S142 : f32 = f_1.x;
    return mix(mix(hash2_0(i_4), hash2_0(i_4 + vec2<f32>(1.0f, 0.0f)), _S142), mix(hash2_0(i_4 + vec2<f32>(0.0f, 1.0f)), hash2_0(i_4 + vec2<f32>(1.0f)), _S142), f_1.y);
}

fn walnut_0( p_12 : vec3<f32>) -> vec4<f32>
{
    var _S143 : f32 = p_12.y;
    var x_2 : f32 = p_12.x + _S143 * 0.34999999403953552f;
    var z_1 : f32 = p_12.z + _S143 * 0.75999999046325684f;
    var r_2 : f32 = length(vec2<f32>(x_2 * 0.065999999642372131f, z_1 - 119.0f + (noise2_0(vec2<f32>(x_2 * 0.0080000003799796104f, z_1 * 0.017999999225139618f)) * 15.0f + noise2_0(vec2<f32>(x_2 * 0.024000000208616257f, z_1 * 0.05000000074505806f)) * 2.4000000953674316f)));
    var phase_0 : f32 = r_2 * 3.25f + noise2_0(vec2<f32>(x_2 * 0.05000000074505806f, z_1 * 0.25f)) * 1.2999999523162842f;
    var ring_0 : f32 = 0.5f + 0.5f * cos(phase_0) * (1.0f - smoothstep(1.2000000476837158f, 4.5f, (fwidth((phase_0)))));
    var t_1 : f32 = saturate(0.23000000417232513f + 0.4699999988079071f * noise2_0(vec2<f32>(x_2 * 0.013000000268220901f, r_2 * 0.27500000596046448f)) + 0.2199999988079071f * ring_0 - 0.18000000715255737f * pow(ring_0, 9.0f) + 0.20000000298023224f * (noise2_0(vec2<f32>(x_2 * 0.079999998211860657f, r_2 * 3.0999999046325684f)) - 0.5f));
    return vec4<f32>(mix(vec3<f32>(0.048999998718500137f, 0.012000000104308128f, 0.0060000000521540642f), vec3<f32>(0.54000002145767212f, 0.21600000560283661f, 0.061000000685453415f), vec3<f32>((t_1 * t_1))), 0.49000000953674316f - 0.2199999988079071f * t_1);
}

fn surface_1( localMM_0 : vec3<f32>,  base_0 : vec3<f32>,  weights_0 : vec2<f32>) -> vec4<f32>
{
    var grain_1 : vec4<f32> = walnut_0(localMM_0);
    var _S144 : f32 = max(base_0.x, max(base_0.y, base_0.z));
    var wood_0 : vec4<f32>;
    if((_S144 < 0.0060000000521540642f))
    {
        wood_0 = vec4<f32>(0.008999999612569809f, 0.0030000000260770321f, 0.0010000000474974513f, 0.60000002384185791f);
    }
    else
    {
        if((_S144 < 0.013000000268220901f))
        {
            wood_0 = grain_1 * vec4<f32>(0.25f, 0.2800000011920929f, 0.31000000238418579f, 1.0f);
        }
        else
        {
            if((_S144 < 0.05000000074505806f))
            {
                wood_0 = grain_1;
            }
            else
            {
                if((_S144 < 0.56000000238418579f))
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
    var _S145 : vec3<f32>;
    if((_S144 > 0.56000000238418579f))
    {
        _S145 = vec3<f32>(0.039999999105930328f, 0.72000002861022949f, 0.93999999761581421f);
    }
    else
    {
        _S145 = vec3<f32>(0.0020000000949949026f, 0.004999999888241291f, 0.017999999225139618f);
    }
    return mix(vec4<f32>(base_0, 0.5f), mix(wood_0, vec4<f32>(_S145, 0.41999998688697815f), vec4<f32>(weights_0.y)), vec4<f32>(weights_0.x));
}

fn diffuserEdge_0( uv_0 : vec2<f32>,  inner_0 : f32,  outer_0 : f32) -> f32
{
    return smoothstep(inner_0, outer_0, max(uv_0.x, uv_0.y));
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S146 : Reflectance_0;
    _S146.f0_0 = f0_1;
    _S146.diffuse_0 = diffuse_1;
    return _S146;
}

fn metallicWorkflow_0( base_1 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_1, vec3<f32>(metal_0)), base_1 * vec3<f32>((1.0f - metal_0)));
}

fn equipment_0( s_5 : Surface_0,  r_3 : vec3<f32>,  shadow_1 : f32,  response_0 : ptr<function, vec4<f32>>) -> vec3<f32>
{
    (*response_0) = vec4<f32>(0.0f, 0.0f, 0.0f, 0.11999999731779099f);
    var _S147 : f32 = s_5.point_1.w;
    var _S148 : f32 = 0.80000001192092896f + 0.20000000298023224f * shadow_1;
    var _S149 : f32;
    if((_S147 > 14.5f))
    {
        var _S150 : vec3<f32> = s_5.paint_0.xyz;
        var _S151 : f32 = s_5.paint_0.w;
        var _S152 : u32 = u32(round(s_5.station_1.x));
        if((_S151 < 0.5f))
        {
            _S149 = deckContact_0(_S152, _S150.xz, r_3);
        }
        else
        {
            if((_S151 < 1.5f))
            {
                _S149 = bankContact_0(_S152, _S150.xz);
            }
            else
            {
                _S149 = 1.0f;
            }
        }
        var _S153 : vec3<f32>;
        if((_S151 > 1.5f))
        {
            var _S154 : f32 = saturate(s_5.normal_1.y);
            if((_S151 > 3.5f))
            {
                _S153 = vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.43999999761581421f);
            }
            else
            {
                if((_S151 > 2.5f))
                {
                    _S153 = vec3<f32>(0.020999999716877937f, 0.02199999988079071f, 0.024000000208616257f);
                }
                else
                {
                    _S153 = vec3<f32>(0.15000000596046448f, 0.15000000596046448f, 0.16300000250339508f);
                }
            }
            (*response_0) = vec4<f32>(_S153 * vec3<f32>(_S149), 0.12999999523162842f);
            var _S155 : f32 = frame_0.equipmentFinish_0.z;
            var _S156 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
            var _S157 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
            var _S158 : Panel_0 = Panel_0( _S156, _S157, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
            return vec3<f32>((_S148 * _S149 * (0.2800000011920929f + 0.72000002861022949f * _S154))) * (_S153 + vec3<f32>(0.14000000059604645f) * fittedPanel_0(_S150, r_3, _S158, 0.54000002145767212f, _S155));
        }
        var _S159 : f32 = fract(sin(floor(_S150.z * 4.0f) * 0.76999998092651367f) * 412.0f);
        var _S160 : f32 = smoothstep(0.079999998211860657f, 0.34999999403953552f, s_5.clip_0.w * 0.0010000000474974513f / frame_0.motion_0.w);
        var _S161 : vec2<f32> = frame_0.equipmentFinish_0.xy;
        var _S162 : f32 = _S161.x;
        var _S163 : f32 = _S161.y;
        var _S164 : f32 = max(_S162, _S163);
        var _S165 : bool = (_S151 > 0.5f);
        if(_S165)
        {
            _S153 = vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f);
        }
        else
        {
            _S153 = vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f);
        }
        var _S166 : vec4<f32> = vec4<f32>(_S153, 0.5f);
        var _S167 : bool = (_S164 > 0.0f);
        var layer_0 : vec4<f32>;
        if(_S167)
        {
            layer_0 = surface_1(_S150, _S153, vec2<f32>(_S164, _S163));
        }
        else
        {
            layer_0 = _S166;
        }
        var _S168 : f32 = mix(0.8399999737739563f * s_5.normal_1.w + 0.054999999701976776f * (_S159 - 0.5f) * _S160, layer_0.w, _S162);
        var _S169 : vec3<f32> = layer_0.xyz;
        (*response_0) = vec4<f32>(_S169 * vec3<f32>(_S149), max(0.035000000149011612f, _S168 * 0.20000000298023224f));
        var _S170 : f32 = frame_0.equipmentFinish_0.z;
        var _S171 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S172 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S173 : Panel_0 = Panel_0( _S171, _S172, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S174 : vec3<f32> = fittedPanel_0(_S150, r_3, _S173, _S168, _S170);
        var _S175 : f32 = frame_0.equipmentFinish_0.z;
        var _S176 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S177 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S178 : Panel_0 = Panel_0( _S176, _S177, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S179 : vec3<f32> = fittedPanel_0(_S150, r_3, _S178, _S168, _S175);
        var _S180 : f32 = frame_0.equipmentFinish_0.z;
        var _S181 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S182 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S183 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S184 : Panel_0 = Panel_0( _S181, _S182, _S183, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S185 : vec3<f32> = fittedPanel_0(_S150, r_3, _S184, _S168, _S180);
        var _S186 : f32 = frame_0.equipmentFinish_0.z;
        var _S187 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S188 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S189 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S190 : Panel_0 = Panel_0( _S187, _S188, _S189, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S191 : vec3<f32> = fittedPanel_0(_S150, r_3, _S190, _S168, _S186);
        if(_S167)
        {
            if(_S165)
            {
                _S153 = vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S174 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S179 + vec3<f32>(0.47999998927116394f) * _S185 + vec3<f32>(0.090000003576278687f) * _S191;
            }
            else
            {
                _S153 = vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S174 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S179 + vec3<f32>(0.9100000262260437f) * _S185 + vec3<f32>(0.10999999940395355f) * _S191;
            }
            var _S192 : vec3<f32> = vec3<f32>(1.0f);
            return vec3<f32>((_S148 * _S149)) * (_S169 + _S153 * mix(_S192, vec3<f32>(0.37000000476837158f, 0.27000001072883606f, 0.18000000715255737f), vec3<f32>(_S162)) * mix(_S192, vec3<f32>(0.11999999731779099f, 0.75f, 1.0f), vec3<f32>(_S163)));
        }
        if(_S165)
        {
            return vec3<f32>((_S148 * _S149)) * (vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f) + vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S174 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S179 + vec3<f32>(0.47999998927116394f) * _S185 + vec3<f32>(0.090000003576278687f) * _S191);
        }
        return vec3<f32>((_S148 * _S149)) * (vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f) + vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S174 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S179 + vec3<f32>(0.9100000262260437f) * _S185 + vec3<f32>(0.10999999940395355f) * _S191);
    }
    var _S193 : bool = (_S147 > 13.5f);
    var _S194 : bool;
    if(_S193)
    {
        _S194 = true;
    }
    else
    {
        if((_S147 > 11.5f))
        {
            _S194 = (_S147 < 12.5f);
        }
        else
        {
            _S194 = false;
        }
    }
    if(_S194)
    {
        var _S195 : vec2<f32> = abs(s_5.paint_0.xy * vec2<f32>(2.0f) - vec2<f32>(1.0f));
        var _S196 : f32 = 1.0f - diffuserEdge_0(_S195, 0.60000002384185791f, 1.0f);
        var _S197 : f32 = saturate(s_5.normal_1.y);
        if(_S193)
        {
            var _S198 : f32 = exp(-2.0f * dot(_S195, _S195));
            var _S199 : vec3<f32> = vec3<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S197));
            (*response_0) = vec4<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f, 0.14000000059604645f);
            return _S199 + vec3<f32>(0.054000001400709152f, 0.075000002980232239f, 0.2800000011920929f) * vec3<f32>(s_5.paint_0.w) * vec3<f32>((0.5f + 0.20999999344348907f * _S196 + 0.28999999165534973f * _S198));
        }
        var _S200 : vec3<f32> = vec3<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S197));
        (*response_0) = vec4<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f, 0.15999999642372131f);
        return _S200 + vec3<f32>(0.55000001192092896f, 0.15999999642372131f, 0.070000000298023224f) * vec3<f32>(s_5.paint_0.w) * vec3<f32>((0.51999998092651367f + 0.47999998927116394f * _S196));
    }
    if((_S147 > 12.5f))
    {
        var _S201 : vec3<f32> = s_5.paint_0.xyz * vec3<f32>(0.56999999284744263f) + vec3<f32>(0.045000001788139343f);
        (*response_0) = vec4<f32>(_S201, 0.11999999731779099f);
        return vec3<f32>(_S148) * _S201 + vec3<f32>(0.85000002384185791f, 0.46000000834465027f, 0.052000001072883606f) * vec3<f32>(s_5.paint_0.w);
    }
    var _S202 : f32 = saturate(_S147 - 10.0f);
    if((_S147 > 11.0f))
    {
        var _S203 : f32 = s_5.paint_0.x;
        var _S204 : f32 = r_3.y;
        if((_S204 < 0.0f))
        {
            _S149 = 177.80000305175781f - s_5.paint_0.y;
        }
        else
        {
            _S149 = s_5.paint_0.y;
        }
        var _S205 : vec3<f32> = vec3<f32>(_S203, _S149, s_5.paint_0.z);
        var _S206 : vec3<f32> = vec3<f32>(r_3.x, abs(_S204), r_3.z);
        var _S207 : f32 = frame_0.equipmentFinish_0.z;
        var _S208 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S209 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S210 : Panel_0 = Panel_0( _S208, _S209, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S211 : vec3<f32> = fittedPanel_0(_S205, _S206, _S210, 0.23999999463558197f, _S207);
        var _S212 : f32 = frame_0.equipmentFinish_0.z;
        var _S213 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S214 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S215 : Panel_0 = Panel_0( _S213, _S214, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S216 : vec3<f32> = fittedPanel_0(_S205, _S206, _S215, 0.2199999988079071f, _S212);
        var _S217 : f32 = frame_0.equipmentFinish_0.z;
        var _S218 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S219 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S220 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S221 : Panel_0 = Panel_0( _S218, _S219, _S220, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S222 : vec3<f32> = fittedPanel_0(_S205, _S206, _S221, 0.18999999761581421f, _S217);
        var _S223 : f32 = frame_0.equipmentFinish_0.z;
        var _S224 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S225 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S226 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S227 : Panel_0 = Panel_0( _S224, _S225, _S226, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S228 : f32 = mix(0.34000000357627869f, 1.0f, smoothstep(-0.11999999731779099f, 0.11999999731779099f, _S204));
        var _S229 : vec3<f32> = vec3<f32>(1.7999999523162842f, 1.6399999856948853f, 1.3600000143051147f) * _S211 + vec3<f32>(2.2999999523162842f, 2.7000000476837158f, 3.0999999046325684f) * _S216 + vec3<f32>(1.6499999761581421f) * _S222 + vec3<f32>(0.80000001192092896f) * fittedPanel_0(_S205, _S206, _S227, 0.25999999046325684f, _S223);
        (*response_0) = vec4<f32>(0.059999998658895493f, 0.061000000685453415f, 0.063000001013278961f, 0.045000001788139343f);
        return vec3<f32>(_S148) * vec3<f32>(0.57099997997283936f, 0.58399999141693115f, 0.59700000286102295f) * (vec3<f32>(0.10499999672174454f) + vec3<f32>(_S228) * _S229);
    }
    var _S230 : f32 = s_5.normal_1.w;
    var _S231 : f32 = 0.10499999672174454f + pow(saturate(dot(r_3, normalize(vec3<f32>(-0.60000002384185791f, 0.80000001192092896f, -0.30000001192092896f)))), 10.0f) + 1.3999999761581421f * pow(saturate(dot(r_3, normalize(vec3<f32>(0.64999997615814209f, 0.5f, 0.89999997615814209f)))), 18.0f) + 0.60000002384185791f * pow(saturate(dot(r_3, normalize(vec3<f32>(0.60000002384185791f, 0.60000002384185791f, -0.89999997615814209f)))), 14.0f) + 1.7999999523162842f * pow(abs(dot(r_3, normalize(vec3<f32>(0.87000000476837158f, 0.0f, 0.5f)))), 10.0f / _S230);
    var _S232 : vec3<f32> = s_5.paint_0.xyz;
    var _S233 : Reflectance_0 = metallicWorkflow_0(_S232, _S202);
    var _S234 : vec3<f32> = _S233.diffuse_0 * vec3<f32>((0.31999999284744263f + 0.62000000476837158f * saturate(s_5.normal_1.y)));
    (*response_0) = vec4<f32>(_S233.diffuse_0, max(0.039999999105930328f, _S230 * 0.23000000417232513f));
    return vec3<f32>(_S148) * (_S234 + _S233.f0_0 * vec3<f32>(_S231)) + _S232 * vec3<f32>(s_5.paint_0.w);
}

fn lightStrips_0( p_13 : vec3<f32>,  n_4 : vec3<f32>,  r_4 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_1 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S235 : vec3<f32> = vec3<f32>(0.0f);
    var i_5 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S235;
    loop
    {
        if((i_5 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S236 : StripLight_std430_0 = strips_1[i_5];
        var _S237 : bool;
        if(generalOnly_0)
        {
            _S237 = (_S236.radiance_0.w) == 0.0f;
        }
        else
        {
            _S237 = false;
        }
        if(_S237)
        {
            i_5 = i_5 + u32(1);
            continue;
        }
        var _S238 : vec3<f32> = _S236.center_1.xyz - p_13;
        var _S239 : f32 = max(dot(_S238, _S238), 0.0099999997764825821f);
        var _S240 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S239);
        var _S241 : bool;
        if((_S240 <= 0.0f))
        {
            _S241 = true;
        }
        else
        {
            _S241 = ((_S238.y) <= 0.0f);
        }
        if(_S241)
        {
            i_5 = i_5 + u32(1);
            continue;
        }
        var _S242 : f32 = _S236.center_1.w;
        var _S243 : f32 = _S236.across_0.w;
        var _S244 : vec2<f32> = vec2<f32>(_S242, _S243);
        var _S245 : f32 = _S238.y;
        var light_6 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_4, _S238) * _S245 / _S239) * (4.0f * _S242 * _S243 / _S239) * 0.31830999255180359f));
        var _S246 : f32 = r_4.y;
        var light_7 : vec3<f32>;
        if((_S246 > 0.10000000149011612f))
        {
            var _S247 : f32 = _S245 / _S246;
            var _S248 : vec3<f32> = r_4 * vec3<f32>(_S247) - _S238;
            var _S249 : vec3<f32> = _S236.across_0.xyz;
            var _S250 : vec2<f32> = vec2<f32>(dot(_S248, _S249), dot(_S248, cross(_S249, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S251 : f32 = max(0.035000000149011612f, _S247 * blur_1);
            var _S252 : vec2<f32> = vec2<f32>(- _S251);
            var _S253 : vec2<f32> = vec2<f32>(_S251);
            var _S254 : vec2<f32> = smoothstep(_S252, _S253, _S250 + _S244) - smoothstep(_S252, _S253, _S250 - _S244);
            light_7 = light_6 + vec3<f32>((fresnel_0 * _S254.x * _S254.y));
        }
        else
        {
            light_7 = light_6;
        }
        sum_0 = sum_0 + light_7 * _S236.radiance_0.xyz * vec3<f32>(_S240);
        i_5 = i_5 + u32(1);
    }
    return sum_0;
}

fn ringLight_0( p_14 : vec3<f32>,  n_5 : vec3<f32>) -> vec3<f32>
{
    var i_6 : i32 = i32(0);
    var energy_0 : f32 = 0.0f;
    loop
    {
        if((i_6 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S255 : vec4<f32> = frame_0.rings_0[i_6];
        var _S256 : f32 = frame_0.rings_0[i_6].w;
        if((_S256 <= 0.0f))
        {
            break;
        }
        var _S257 : f32 = length(p_14.xz - _S255.xy) - _S255.z;
        var energy_1 : f32 = energy_0 + _S256 * (1.7000000476837158f * exp2(-900.0f * _S257 * _S257) + 0.23999999463558197f * exp2(-42.0f * _S257 * _S257));
        i_6 = i_6 + i32(1);
        energy_0 = energy_1;
    }
    return vec3<f32>(0.15000000596046448f, 0.86000001430511475f, 1.0f) * vec3<f32>(energy_0) * vec3<f32>((0.31999999284744263f + 0.68000000715255737f * abs(n_5.y)));
}

fn fresnelResponse_0( material_0 : Reflectance_0,  weights_1 : vec2<f32>) -> vec3<f32>
{
    return material_0.f0_0 * vec3<f32>(weights_1.x) + (vec3<f32>(1.0f) - material_0.f0_0) * vec3<f32>(weights_1.y);
}

fn reflectedRay_0( material_1 : Reflectance_0,  cosine_0 : f32) -> vec3<f32>
{
    return fresnelResponse_0(material_1, vec2<f32>(1.0f, pow(1.0f - cosine_0, 5.0f)));
}

fn skyline_0( ray_3 : vec3<f32>,  blur_2 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_3, blur_2);
    var _S258 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S258 = true;
    }
    else
    {
        _S258 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S258)
    {
        _S258 = true;
    }
    else
    {
        _S258 = ((ray_3.y) > 0.31999999284744263f);
    }
    if(_S258)
    {
        _S258 = true;
    }
    else
    {
        _S258 = ((ray_3.y) < -0.090000003576278687f);
    }
    if(_S258)
    {
        return color_0;
    }
    var _S259 : f32 = atan2(ray_3.x, ray_3.z);
    var _S260 : f32 = exp(-4.0f * length(ray_3 - frame_0.sun_0.xyz));
    var _S261 : f32 = frame_0.motion_0.w + 0.18000000715255737f * blur_2;
    var _S262 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S259 + 0.64999997615814209f * sin(8.0f * _S259))) + 0.028000000864267349f * abs(sin(17.0f * _S259))) - 0.017999999225139618f * abs(sin(69.0f * _S259 + 0.89999997615814209f * sin(31.0f * _S259))) - 0.008999999612569809f * abs(sin(180.0f * _S259 + 1.3999999761581421f * sin(113.0f * _S259)));
    var _S263 : f32 = ray_3.y;
    var _S264 : f32 = max(0.0f, _S262 - _S263);
    var _S265 : f32 = 31.0f * _S263;
    var _S266 : f32 = _S259 + _S264 * (0.37999999523162842f * sin(9.0f * _S259) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S259 + _S265);
    const _S267 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S268 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S269 : f32 = 0.31999999284744263f * _S260;
    var _S270 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S263);
    var _S271 : f32 = _S259 + 1.7359999418258667f;
    var _S272 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S271 + 0.64999997615814209f * sin(8.0f * _S271))) + 0.028000000864267349f * abs(sin(17.0f * _S271))) - 0.017999999225139618f * abs(sin(69.0f * _S271 + 0.89999997615814209f * sin(31.0f * _S271))) - 0.008999999612569809f * abs(sin(180.0f * _S271 + 1.3999999761581421f * sin(113.0f * _S271)));
    var _S273 : f32 = max(0.0f, _S272 - _S263);
    var _S274 : f32 = _S271 + _S273 * (0.37999999523162842f * sin(9.0f * _S271) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S271 + _S265);
    return mix(mix(color_0, mix(_S267, _S268, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S266 + 0.64999997615814209f * sin(83.0f * _S266)) + 0.49000000953674316f * sin(138.0f * _S266 - 62.0f * _S264) + 0.20999999344348907f * sin(351.0f * _S266 + 93.0f * _S264)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S269 + 1.9500000476837158f * _S264)) * (1.0f - smoothstep(_S262 - _S261, _S262 + _S261, _S263)) * _S270))), mix(_S267, _S268, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S274 + 0.64999997615814209f * sin(83.0f * _S274)) + 0.49000000953674316f * sin(138.0f * _S274 - 62.0f * _S273) + 0.20999999344348907f * sin(351.0f * _S274 + 93.0f * _S273)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S269 + 1.9500000476837158f * _S273)) * (1.0f - smoothstep(_S272 - _S261, _S272 + _S261, _S263)) * _S270)));
}

fn shadeMaterial_0( s_6 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>) -> vec3<f32>
{
    var _S275 : vec3<f32> = s_6.point_1.xyz;
    var _S276 : vec3<f32> = eye_1 - _S275;
    var _S277 : vec3<f32> = normalize(_S276);
    var _S278 : vec3<f32> = frame_0.sun_0.xyz;
    var n_6 : vec3<f32> = normalize(s_6.normal_1.xyz);
    var n_7 : vec3<f32>;
    if(((dot(n_6, _S277)) < 0.0f))
    {
        n_7 = - n_6;
    }
    else
    {
        n_7 = n_6;
    }
    var _S279 : f32 = s_6.point_1.w;
    var _S280 : f32 = s_6.normal_1.w;
    var rough_1 : f32 = clamp(_S280, 0.11999999731779099f, 1.0f);
    var paint_4 : vec3<f32> = s_6.paint_0.xyz;
    var _S281 : f32 = 1.0f - s_6.transfer_0.w;
    var _S282 : bool;
    if(((abs(_S279 + 4.5f)) < 0.75f))
    {
        _S282 = ((abs(s_6.station_1.x)) < 4.5f);
    }
    else
    {
        _S282 = false;
    }
    var paint_5 : vec3<f32>;
    var _S283 : vec2<f32>;
    var rough_2 : f32;
    var access_0 : f32;
    if(_S282)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S283 = _S275.xz;
            }
            else
            {
                _S283 = s_6.station_1;
            }
            rough_2 = roadSky_0(_S283);
        }
        else
        {
            rough_2 = _S281;
        }
        var _S284 : f32 = s_6.station_1.x;
        var _S285 : vec2<f32> = vec2<f32>(_S284, s_6.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S286 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S286 < 0.02199999988079071f))
        {
            access_0 = aggregateNoise_0(_S285 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S286));
        }
        else
        {
            access_0 = 0.0f;
        }
        var _S287 : f32 = abs(_S284);
        var _S288 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S287 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S289 : f32 = access_0 + 0.62000000476837158f * aggregateNoise_0(_S285 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S285 * vec2<f32>(5.0f, 2.0f));
        var _S290 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_1) * (1.0f - smoothstep(4.0f, 4.5f, _S287));
        var paint_6 : vec3<f32> = paint_4 * vec3<f32>((1.0f + _S290 * (0.47999998927116394f * _S289 - 0.14000000059604645f * _S288)));
        var _S291 : f32 = rough_2;
        rough_2 = clamp(rough_1 + _S290 * (0.25f * _S289 - 0.20999999344348907f * _S288), 0.11999999731779099f, 1.0f);
        access_0 = _S291;
        paint_5 = paint_6;
    }
    else
    {
        rough_2 = rough_1;
        access_0 = _S281;
        paint_5 = paint_4;
    }
    if(((abs(_S279 + 4.0f)) < 0.5f))
    {
        _S282 = ((abs(s_6.station_1.x)) > 5.625f);
    }
    else
    {
        _S282 = false;
    }
    if(_S282)
    {
        var z_2 : f32 = s_6.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_6.station_1.x);
        var _S292 : f32 = _S275.y;
        var layer_1 : f32 = _S292 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_2 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_2 - 2.0f * across_1);
        var uv_1 : vec2<f32> = vec2<f32>(z_2 + 0.40000000596046448f * across_1, _S292 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_1 * vec2<f32>(4.3000001907348633f));
        var phase_1 : f32 = layer_1 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S276));
        var shelf_0 : f32 = sin(phase_1 + 0.34000000357627869f * sin(phase_1 * 2.0f));
        var seam_0 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_1 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_1 * 3.7000000476837158f + sin(5.0f * z_2)) * detail_1;
        var exposed_0 : f32 = smoothstep(5.625f, 6.375f, across_1) * (1.0f - saturate(s_6.paint_0.w * 2.0f));
        var _S293 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S294 : f32 = _S293 * _S280;
        var _S295 : f32 = 1.0f - 0.88999998569488525f * _S294;
        var _S296 : f32 = aggregateNoise_0(uv_1 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S297 : f32 = n_7.y;
        var _S298 : f32 = 0.37999999523162842f * _S296;
        var _S299 : vec3<f32> = vec3<f32>(exposed_0);
        var _S300 : vec3<f32> = mix(paint_5, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_1 * 5.0f + _S296 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * _S297 + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S298))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, _S297 + _S298 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S294) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S292 + 1.6000000238418579f * _S296)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_0)), _S299);
        var _S301 : f32 = mix(mix(rough_2, 0.72000002861022949f, _S293), 0.62000000476837158f + 0.20000000298023224f * seam_0 + 0.2800000011920929f * chip_0, exposed_0);
        n_7 = normalize(n_7 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_7 * vec3<f32>(_S297)) * _S299 * vec3<f32>((0.12999999523162842f * cos(phase_1) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        rough_2 = _S301;
        access_0 = _S295;
        paint_5 = _S300;
    }
    var _S302 : f32 = visibility_0(_S275, n_7);
    if((_S279 > 5.5f))
    {
        _S282 = (_S279 < 9.5f);
    }
    else
    {
        _S282 = false;
    }
    if(_S282)
    {
        return matter_0(s_6, n_7, _S277, _S278, _S302);
    }
    if((_S279 > 9.5f))
    {
        _S282 = (_S279 < 15.5f);
    }
    else
    {
        _S282 = false;
    }
    var base_2 : vec3<f32>;
    if(_S282)
    {
        var _S303 : vec3<f32> = reflect(- _S277, n_7);
        var response_1 : vec4<f32>;
        var base_3 : vec3<f32> = equipment_0(s_6, _S303, _S302, &(response_1));
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_2 = base_3 + lightStrips_0(_S275, n_7, _S303, response_1.xyz, 0.039999999105930328f, response_1.w, true);
        }
        else
        {
            base_2 = base_3;
        }
        if(((frame_0.rings_0[i32(0)].w) > 0.0f))
        {
            return base_2 + ringLight_0(_S275, n_7);
        }
        return base_2;
    }
    if(((abs(_S279 - 23.0f)) < 0.5f))
    {
        return paint_5 * (vec3<f32>(s_6.paint_0.w) * vec3<f32>(0.5f, 0.62000000476837158f, 0.89999997615814209f) + vec3<f32>((_S302 * saturate(dot(n_7, _S278)))) * vec3<f32>(2.2999999523162842f, 1.3200000524520874f, 0.75f));
    }
    var _S304 : bool = ((abs(_S279 - 20.0f)) < 0.5f);
    var _S305 : bool = ((abs(_S279 - 21.0f)) < 0.5f);
    if(_S304)
    {
        _S282 = ((s_6.paint_0.w) < -0.5f);
    }
    else
    {
        _S282 = false;
    }
    var _S306 : f32 = s_6.paint_0.w;
    var _S307 : i32;
    if((_S306 < -1.5f))
    {
        _S307 = i32(1);
    }
    else
    {
        _S307 = i32(0);
    }
    var _S308 : vec4<f32>;
    if(_S282)
    {
        _S308 = frame_0.surface_0[_S307];
    }
    else
    {
        _S308 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S282)
    {
        _S283 = frame_0.detail_0[_S307].xy;
    }
    else
    {
        _S283 = vec2<f32>(0.0f, 1.0f);
    }
    var _S309 : f32;
    if(((abs(_S279 - 3.0f)) < 0.5f))
    {
        _S309 = 0.81999999284744263f;
    }
    else
    {
        if(_S304)
        {
            _S309 = _S308.y;
        }
        else
        {
            _S309 = 0.0f;
        }
    }
    var _S310 : bool = ((abs(_S279 - 2.0f)) < 0.5f);
    var _S311 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S302)) * mix(vec3<f32>(0.10499999672174454f, 0.064999997615814209f, 0.14000000059604645f), vec3<f32>(0.5f, 0.62000000476837158f, 0.89999997615814209f), vec3<f32>(saturate(n_7.y * 0.68999999761581421f + 0.31000000238418579f)));
    var _S312 : f32 = saturate(dot(n_7, _S278));
    var _S313 : f32 = saturate(dot(n_7, _S277));
    var _S314 : vec3<f32> = normalize(_S277 + _S278);
    if(_S304)
    {
        var _S315 : f32 = _S313 * _S313;
        var paint_7 : vec3<f32> = paint_5 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S315)) + vec3<f32>((0.041999999433755875f * (1.0f - _S315))) * sqrt(paint_5);
        var _S316 : f32 = max(rough_2, 0.31999999284744263f);
        var _S317 : f32 = smoothstep(470.0f, 1800.0f, _S313 * s_6.clip_0.w / max(frame_0.motion_0.w, 9.9999997473787516e-06f));
        if(_S282)
        {
            rough_2 = _S308.x;
        }
        else
        {
            rough_2 = _S316;
        }
        var _S318 : f32 = _S308.w;
        if((_S318 > 0.0f))
        {
            var _S319 : f32 = s_6.station_1.x;
            var _S320 : f32 = _S319 + 0.023000000044703484f * sin(s_6.station_1.y * 5.0f + _S319 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_6.station_1 * vec2<f32>(6.0f));
            paint_5 = paint_7 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S320 + 2.0f * sin(37.0f * _S320))) + _S317 * 0.47999998927116394f * aggregateNoise_0(s_6.station_1 * vec2<f32>(390.0f, 14.0f)), _S318));
        }
        else
        {
            paint_5 = paint_7;
        }
        var _S321 : f32 = _S283.x;
        if((_S321 > 0.0f))
        {
            paint_5 = mix(paint_5, paint_5.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S313) * 0.86000001430511475f * _S321)));
        }
        var _S322 : bool;
        if((_S317 > 0.0f))
        {
            _S322 = ((_S283.y) > 0.0f);
        }
        else
        {
            _S322 = false;
        }
        if(_S322)
        {
            var _S323 : f32 = aggregateNoise_0(s_6.station_1 * vec2<f32>(485.0f));
            var _S324 : f32 = aggregateNoise_0(s_6.station_1 * vec2<f32>(-297.0f, 321.0f));
            var _S325 : f32 = _S317 * _S283.y;
            var paint_8 : vec3<f32> = paint_5 * vec3<f32>((1.0f + _S325 * (0.41999998688697815f * _S323 + 0.18999999761581421f * _S324)));
            rough_2 = clamp(rough_2 + _S325 * (0.11999999731779099f * _S324 - 0.079999998211860657f * _S323), 0.11999999731779099f, 1.0f);
            paint_5 = paint_8;
        }
    }
    var _S326 : f32 = saturate(dot(n_7, _S314));
    var _S327 : f32 = rough_2 * rough_2;
    var _S328 : f32 = _S327 * _S327;
    var _S329 : f32 = _S326 * _S326;
    var _S330 : f32 = 1.0f - _S329 * (1.0f - _S328);
    var _S331 : f32 = rough_2 + 1.0f;
    var _S332 : f32 = _S331 * _S331 * 0.125f;
    var _S333 : f32 = _S328 / (_S330 * _S330 * 4.0f * mix(_S312, 1.0f, _S332) * mix(_S313, 1.0f, _S332));
    var _S334 : Reflectance_0 = metallicWorkflow_0(paint_5, _S309);
    var _S335 : vec3<f32> = reflectedRay_0(_S334, saturate(dot(_S314, _S277)));
    var _S336 : vec3<f32> = _S334.diffuse_0 * _S311 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_6.transfer_0.xyz);
    if(_S282)
    {
        _S309 = 0.0f;
    }
    else
    {
        _S309 = _S306;
    }
    var _S337 : vec3<f32> = reflect(- _S277, n_7);
    var _S338 : vec3<f32> = bounce_0.xyz;
    var _S339 : vec3<f32> = vec3<f32>(bounce_0.w);
    var color_1 : vec3<f32> = _S336 + paint_5 * vec3<f32>(_S309) + vec3<f32>(2.2999999523162842f, 1.3200000524520874f, 0.75f) * vec3<f32>(_S302) * vec3<f32>(_S312) * ((vec3<f32>(1.0f) - _S335) * _S334.diffuse_0 + _S335 * vec3<f32>(min(_S333, 80.0f))) + vec3<f32>(access_0) * mix(environment_0(_S337, rough_2) + vec3<f32>(0.15999999642372131f, 0.75f, 1.2999999523162842f) * vec3<f32>(pow(saturate(dot(_S337, normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f)))), 10.0f)), _S338, _S339) * reflectedRay_0(_S334, _S313) * vec3<f32>((1.0f - 0.87999999523162842f * rough_2));
    if(_S304)
    {
        _S282 = ((_S308.z) > 0.0f);
    }
    else
    {
        _S282 = false;
    }
    if(_S282)
    {
        _S282 = true;
    }
    else
    {
        _S282 = _S305;
    }
    if(_S282)
    {
        var _S340 : f32 = pow(1.0f - _S313, 5.0f);
        var _S341 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S340;
        var _S342 : vec3<f32> = mix(skyline_0(_S337, 0.11999999731779099f), _S338, _S339);
        if(_S305)
        {
            rough_2 = 0.18999999761581421f + 0.81000000238418579f * _S340;
        }
        else
        {
            rough_2 = _S341;
        }
        if(_S305)
        {
            base_2 = vec3<f32>(0.0f);
        }
        else
        {
            base_2 = _S334.diffuse_0;
        }
        if(_S305)
        {
            _S309 = 0.023000000044703484f;
        }
        else
        {
            _S309 = 0.046999998390674591f;
        }
        var _S343 : vec3<f32> = lightStrips_0(_S275, n_7, _S337, base_2, rough_2, _S309, false);
        var _S344 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S329 * 0.99984002113342285f, 2.0f));
        if(_S305)
        {
            base_2 = paint_5 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            base_2 = color_1;
        }
        var _S345 : vec3<f32> = base_2 * vec3<f32>((1.0f - _S341)) + _S342 * vec3<f32>(rough_2) * vec3<f32>(access_0) + _S343 + vec3<f32>((_S302 * _S312 * min(_S344, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S346 : f32 = _S308.z;
        if(_S346 == 1.0f)
        {
            n_7 = _S345;
        }
        else
        {
            n_7 = mix(base_2, _S345, vec3<f32>(_S346));
        }
        base_2 = n_7;
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_2 = color_1 + lightStrips_0(_S275, n_7, _S337, _S334.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_2 * 0.23000000417232513f), true);
        }
        else
        {
            base_2 = color_1;
        }
    }
    if(_S310)
    {
        base_2 = vec3<f32>(0.37999999523162842f) * base_2 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S313, 3.0f)));
    }
    return base_2;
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
fn captureFacing( _S347 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S348 : Surface_0 = Surface_0( clip_1, _S347.point_5, _S347.normal_5, _S347.paint_9, _S347.station_2, _S347.transfer_1 );
    var _S349 : vec3<f32> = _S347.point_5.xyz;
    var lane_2 : u32 = laneAt_0(_S349);
    var _S350 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S350 = water_0(_S347.point_5.w);
    }
    else
    {
        _S350 = false;
    }
    if(_S350)
    {
        var _S351 : pixelOutput_0 = pixelOutput_0( vec4<f32>(normalize(_S347.normal_5.xyz).xz, _S349.y, _S347.paint_9.w) );
        return _S351;
    }
    var _S352 : vec3<f32> = frame_0.lateral_0.xyz;
    var _S353 : f32;
    if(lane_2 == u32(0))
    {
        _S353 = 1.0f;
    }
    else
    {
        _S353 = -1.0f;
    }
    var toward_0 : vec3<f32> = _S352 * vec3<f32>(_S353);
    var _S354 : pixelOutput_0 = pixelOutput_0( vec4<f32>(shadeMaterial_0(_S348, _S349 + toward_0 * vec3<f32>(4.0f), vec4<f32>(0.0f)), 2.0f + dot(toward_0, _S349 - frame_0.centers_0[lane_2].xyz)) );
    return _S354;
}

struct vertexInput_2
{
    @location(0) point_6 : vec4<f32>,
    @location(1) normal_6 : vec4<f32>,
    @location(2) paint_10 : vec4<f32>,
    @location(3) translation_3 : vec4<f32>,
    @location(4) right_6 : vec3<f32>,
    @location(5) up_5 : vec3<f32>,
    @location(6) forward_3 : vec3<f32>,
};

@vertex
fn projectMirror( _S355 : vertexInput_2) -> Surface_0
{
    var _S356 : Placement_0;
    _S356.translation_0 = _S355.translation_3;
    _S356.right_0 = _S355.right_6;
    _S356.up_0 = _S355.up_5;
    _S356.forward_0 = _S355.forward_3;
    var _S357 : vec4<f32> = _S355.paint_10;
    var _S358 : vec4<f32> = _S355.normal_6;
    var _S359 : vec4<f32> = _S355.point_6;
    var _S360 : Surface_0 = projectWorld_0(&(_S359), &(_S358), &(_S357), &(_S356));
    var s_7 : Surface_0 = _S360;
    var _S361 : Transform_std140_0 = frame_0.camera_0;
    var _S362 : vec4<f32> = Transform_apply_0(&(_S361), vec4<f32>(s_7.point_1.x, - s_7.point_1.y, s_7.point_1.z, 1.0f));
    s_7.clip_0 = _S362;
    if(water_0(s_7.point_1.w))
    {
        s_7.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_7;
}

fn captured_0( uv_2 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S363 : vec2<f32> = uv_2;
    _S363[i32(1)] = clamp(uv_2.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S363), (0.0f)));
}

fn wakeBounce_0( p_15 : vec3<f32>,  ray_4 : vec3<f32>,  rough_3 : f32) -> vec4<f32>
{
    var _S364 : f32 = ray_4.y;
    if((_S364 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S365 : f32 = - _S364;
    var _S366 : f32 = max(0.035000000149011612f, _S365);
    var _S367 : f32 = p_15.y;
    var t_2 : f32 = max(0.0f, _S367) / _S366;
    var i_7 : i32 = i32(0);
    loop
    {
        if((i_7 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S368 : f32 = mix(t_2, max(0.0f, _S367 - captured_0(vec2<f32>(0.5f) + (p_15.xz + ray_4.xz * vec2<f32>(t_2)) / vec2<f32>(16.0f), 0.5f).z) / _S366, 0.67000001668930054f);
        var _S369 : i32 = i_7 + i32(1);
        t_2 = _S368;
        i_7 = _S369;
    }
    var q_5 : vec2<f32> = p_15.xz + ray_4.xz * vec2<f32>(t_2);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S365) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_5.x), abs(q_5.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_3 : vec2<f32> = vec2<f32>(0.5f) + q_5 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_2 * rough_3 * rough_3 * 0.017999999225139618f), 0.0f);
    var _S370 : vec2<f32> = w_1.yx;
    var water_1 : vec4<f32> = (captured_0(uv_3, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_3 + w_1, 0.5f) + captured_0(uv_3 - w_1, 0.5f)) + (captured_0(uv_3 + _S370, 0.5f) + captured_0(uv_3 - _S370, 0.5f))) * vec4<f32>(0.125f);
    var _S371 : vec2<f32> = water_1.xy;
    var n_8 : vec3<f32> = vec3<f32>(water_1.x, sqrt(saturate(1.0f - dot(_S371, _S371))), water_1.y);
    var r_5 : vec3<f32> = reflect(ray_4, n_8);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_5, rough_3), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_8, ray_4)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_5, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_1.w * 1.4199999570846558f))), mask_0);
}

fn otherVehicle_0( p_16 : vec3<f32>,  ray_5 : vec3<f32>,  rough_4 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_16);
    var _S372 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S372 * vec3<f32>(farDepth_0);
    var cosine_1 : f32 = - dot(inward_0, ray_5);
    if((cosine_1 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_16 - frame_0.centers_0[target_0].xyz;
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
    var i_8 : i32 = i32(0);
    farDepth_0 = 1.6499999761581421f;
    loop
    {
        if((i_8 < i32(12)))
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
            i_8 = i_8 + i32(1);
            farDepth_0 = farDepth_1;
            continue;
        }
        if(((captured_0(flankUV_0(local_2, target_0), 0.0f).w - 2.0f) >= farDepth_1))
        {
            crossed_0 = true;
            farDepth_0 = farDepth_1;
            break;
        }
        i_8 = i_8 + i32(1);
        farDepth_0 = farDepth_1;
    }
    if(!crossed_0)
    {
        return vec4<f32>(0.0f);
    }
    var nearDepth_0 : f32 = farDepth_0 + 0.15000000596046448f;
    i_8 = i32(0);
    loop
    {
        if((i_8 < i32(4)))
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
        i_8 = i_8 + i32(1);
    }
    var _S373 : f32 = distance_0 - farDepth_0;
    var _S374 : vec3<f32> = step_0 * vec3<f32>(_S373);
    var _S375 : vec2<f32> = flankUV_0(offset_1 + _S374, target_0);
    var transmission_0 : f32;
    var j_1 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S376 : vec3<f32> = p_16 + _S374;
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
            var point_7 : vec3<f32> = mix(p_16, _S376, vec3<f32>((f32(j_1) * 0.25f)));
            var _S377 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_7.y - captured_0(vec2<f32>(0.5f) + point_7.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S378 : i32 = j_1 + i32(1);
            transmission_0 = _S377;
            j_1 = _S378;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S379 : f32 = clamp(0.026000000536441803f * rough_4 * rough_4 * _S373 / cosine_1, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S380 : vec4<f32> = vec4<f32>(0.0f);
    j_1 = i32(-1);
    var sum_1 : vec4<f32> = _S380;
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
            var tap_0 : vec4<f32> = captured_0(_S375 + vec2<f32>(f32(j_1), f32(k_1)) * vec2<f32>(_S379), 0.0f);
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
    var _S381 : f32 = sum_1.w;
    return vec4<f32>(sum_1.xyz / vec3<f32>(max(1.0f, _S381)), transmission_0 * _S381 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_1));
}

fn solid_0( s_8 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S382 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S383 : f32 = s_8.point_1.w;
        if(((abs(_S383 - 3.0f)) < 0.5f))
        {
            _S382 = true;
        }
        else
        {
            if((_S383 > 19.5f))
            {
                _S382 = (_S383 < 21.5f);
            }
            else
            {
                _S382 = false;
            }
        }
    }
    else
    {
        _S382 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S382)
    {
        var _S384 : vec3<f32> = s_8.point_1.xyz;
        var _S385 : vec3<f32> = reflect(normalize(_S384 - eye_2), normalize(s_8.normal_1.xyz));
        var _S386 : f32 = s_8.normal_1.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S384, _S385, _S386);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S384, _S385, _S386);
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
    var _S387 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S382 = ((s_8.point_1.w) > 19.5f);
    }
    else
    {
        _S382 = false;
    }
    if(_S382)
    {
        _S382 = ((s_8.point_1.w) < 21.5f);
    }
    else
    {
        _S382 = false;
    }
    if(_S382)
    {
        var _S388 : vec3<f32> = s_8.point_1.xyz;
        bounce_1 = otherVehicle_0(_S388, reflect(normalize(_S388 - eye_2), normalize(s_8.normal_1.xyz)), s_8.normal_1.w);
    }
    else
    {
        bounce_1 = _S387;
    }
    return shadeMaterial_0(s_8, eye_2, bounce_1);
}

fn atmosphere_0( ray_6 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_6, 0.0f);
}

fn mist_0( color_2 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    return mix(atmosphere_0(- normalize(delta_0)), color_2, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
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
fn mirrored( _S389 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S390 : Surface_0 = Surface_0( clip_2, _S389.point_8, _S389.normal_7, _S389.paint_11, _S389.station_3, _S389.transfer_2 );
    if(((_S389.point_8.y) < 0.0f))
    {
        discard;
    }
    var _S391 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f);
    var _S392 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mist_0(solid_0(_S390, _S391), _S391 - _S389.point_8.xyz), 1.0f) );
    return _S392;
}

fn beam_0( ray_7 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S393 : vec3<f32> = frame_0.sun_0.xyz;
    var _S394 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S395 : vec3<f32> = _S394 - _S393 * vec3<f32>(dot(_S394, _S393));
    var _S396 : vec3<f32> = ray_7 - _S393 * vec3<f32>(dot(ray_7, _S393));
    var _S397 : f32 = max(dot(_S396, _S396), 9.9999997473787516e-06f);
    var _S398 : f32 = - dot(_S395, _S396) / _S397;
    var _S399 : vec3<f32> = _S395 + vec3<f32>(_S398) * _S396;
    var _S400 : f32 = frame_0.shaft_0.w;
    var _S401 : f32 = _S400 * _S400;
    var _S402 : f32 = sqrt(max(0.0f, _S401 - dot(_S399, _S399)) / _S397);
    var _S403 : f32 = max(0.0f, _S398 - _S402);
    var _S404 : f32 = (min(end_0, _S398 + _S402) - _S403) / 12.0f;
    if((_S404 <= 0.0f))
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
        var _S405 : vec3<f32> = _S394 + vec3<f32>((_S403 + (f32(j_2) + 0.5f) * _S404)) * ray_7;
        var _S406 : f32 = dot(_S405, _S393);
        var _S407 : vec3<f32> = _S405 - _S393 * vec3<f32>(_S406);
        var _S408 : Transform_std140_0 = frame_0.light_0;
        var _S409 : vec4<f32> = Transform_apply_0(&(_S408), vec4<f32>(_S405 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S409.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S409.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S407, _S407) / _S401) * smoothstep(-1.0f, 1.0f, _S406) * (1.0f - smoothstep(7.0f, 10.0f, _S406));
        j_2 = j_2 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S404) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_1 : vec3<f32>,  p_17 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_1;
    }
    var _S410 : vec3<f32> = p_17 - frame_0.eye_0.xyz;
    return c_1 + beam_0(normalize(_S410), length(_S410));
}

fn transmit_0( s_9 : Surface_0,  inside_0 : bool,  mirror_0 : bool) -> vec4<f32>
{
    var _S411 : bool;
    if(mirror_0)
    {
        _S411 = ((s_9.point_1.y) < 0.0f);
    }
    else
    {
        _S411 = false;
    }
    if(_S411)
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
    var _S412 : vec3<f32> = s_9.point_1.xyz;
    var delta_1 : vec3<f32> = eye_3 - _S412;
    var cosine_2 : f32 = dot(normalize(delta_1), normalize(s_9.normal_1.xyz));
    if((cosine_2 < 0.0f) != inside_0)
    {
        discard;
    }
    var edge_1 : f32 = pow(1.0f - saturate(abs(cosine_2)), 5.0f);
    var _S413 : f32;
    if(inside_0)
    {
        _S413 = 0.57999998331069946f;
    }
    else
    {
        _S413 = 0.31999999284744263f;
    }
    var opacity_1 : f32 = mix(_S413, 0.97000002861022949f, edge_1);
    var light_8 : vec3<f32> = mist_0(solid_0(s_9, eye_3), delta_1);
    var light_9 : vec3<f32>;
    if(!mirror_0)
    {
        light_9 = aerial_0(light_8, _S412);
    }
    else
    {
        light_9 = light_8;
    }
    if(inside_0)
    {
        _S413 = 0.23999999463558197f;
    }
    else
    {
        _S413 = 0.85000002384185791f;
    }
    return vec4<f32>(light_9 * vec3<f32>(_S413), opacity_1);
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
fn innerReflection( _S414 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S415 : Surface_0 = Surface_0( clip_3, _S414.point_9, _S414.normal_8, _S414.paint_12, _S414.station_4, _S414.transfer_3 );
    var _S416 : vec4<f32> = transmit_0(_S415, true, true);
    var _S417 : pixelOutput_2 = pixelOutput_2( _S416 );
    return _S417;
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
fn outerReflection( _S418 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S419 : Surface_0 = Surface_0( clip_4, _S418.point_10, _S418.normal_9, _S418.paint_13, _S418.station_5, _S418.transfer_4 );
    var _S420 : vec4<f32> = transmit_0(_S419, false, true);
    var _S421 : pixelOutput_3 = pixelOutput_3( _S420 );
    return _S421;
}

struct vertexInput_3
{
    @location(0) point_11 : vec4<f32>,
    @location(1) normal_10 : vec4<f32>,
    @location(2) paint_14 : vec4<f32>,
    @location(3) translation_4 : vec4<f32>,
    @location(4) right_7 : vec3<f32>,
    @location(5) up_6 : vec3<f32>,
    @location(6) forward_4 : vec3<f32>,
};

@vertex
fn projectSolid( _S422 : vertexInput_3) -> Surface_0
{
    var _S423 : Placement_0;
    _S423.translation_0 = _S422.translation_4;
    _S423.right_0 = _S422.right_7;
    _S423.up_0 = _S422.up_6;
    _S423.forward_0 = _S422.forward_4;
    var _S424 : vec4<f32> = _S422.paint_14;
    var _S425 : vec4<f32> = _S422.normal_10;
    var _S426 : vec4<f32> = _S422.point_11;
    var _S427 : Surface_0 = projectWorld_0(&(_S426), &(_S425), &(_S424), &(_S423));
    var s_10 : Surface_0 = _S427;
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
    @location(2) paint_15 : vec4<f32>,
    @location(3) station_6 : vec2<f32>,
    @location(4) transfer_5 : vec4<f32>,
};

@fragment
fn submerged( _S428 : pixelInput_4, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_4
{
    var _S429 : Surface_0 = Surface_0( clip_5, _S428.point_12, _S428.normal_11, _S428.paint_15, _S428.station_6, _S428.transfer_5 );
    var _S430 : f32 = _S428.point_12.y;
    var _S431 : bool;
    if((_S430 > 0.0f))
    {
        if(((abs(_S428.point_12.w + 4.0f)) < 0.5f))
        {
            _S431 = ((abs(_S428.station_6.x)) < 4.5999999046325684f);
        }
        else
        {
            _S431 = false;
        }
        _S431 = !_S431;
    }
    else
    {
        _S431 = false;
    }
    if(_S431)
    {
        discard;
    }
    var _S432 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S429, frame_0.eye_0.xyz), - _S430) );
    return _S432;
}

fn display_0( color_3 : vec3<f32>) -> vec4<f32>
{
    var _S433 : vec3<f32> = max(color_3, vec3<f32>(0.0f));
    var mapped_0 : vec3<f32> = saturate(_S433 * (vec3<f32>(2.5099999904632568f) * _S433 + vec3<f32>(0.029999999329447746f)) / (_S433 * (vec3<f32>(2.4300000667572021f) * _S433 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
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
    const _S434 : vec2<f32> = vec2<f32>(0.5f, -0.5f);
    var _S435 : vec2<f32> = vec2<f32>(0.5f);
    var _S436 : vec2<f32> = (ndc_0 * _S434 + _S435) * frame_0.crop_0.xy + frame_0.crop_0.zw;
    var _S437 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436), (0.0f)));
    var scene_0 : vec3<f32> = _S437.xyz;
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
        var _S438 : f32;
        if(((frame_0.optics_0.w) > 0.5f))
        {
            _S438 = _S437.w;
        }
        else
        {
            _S438 = 1.0f;
        }
        return vec4<f32>(encoded_0, _S438);
    }
    var _S439 : f32 = _S437.w;
    var _S440 : bool;
    if((_S439 > 0.0f))
    {
        _S440 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S440 = false;
    }
    if(_S440)
    {
        var _S441 : vec2<f32> = (_S436 - _S435) * vec2<f32>(2.0f, -2.0f);
        var _S442 : vec4<f32> = frame_0.camera_0.z_0;
        var along_0 : vec4<f32>;
        if(((frame_0.course_0.z) < 0.0f))
        {
            along_0 = frame_0.camera_0.x_0 * vec4<f32>(frame_0.route_0[i32(16)].z) + frame_0.camera_0.z_0 * vec4<f32>(frame_0.route_0[i32(16)].w);
        }
        else
        {
            if((frame_0.course_0.x) != 0.0f)
            {
                var _S443 : Transform_std140_0 = frame_0.inverseCamera_0;
                var _S444 : vec4<f32> = Transform_apply_0(&(_S443), vec4<f32>(_S441, 0.0f, 1.0f));
                var _S445 : vec2<f32> = frame_0.eye_0.xz + (_S444.xz - frame_0.eye_0.xz * vec2<f32>(_S444.w)) / vec2<f32>(_S439);
                var _S446 : f32 = _S445.y;
                if((_S446 > (frame_0.course_0.y)))
                {
                    var _S447 : f32 = frame_0.course_0.x;
                    along_0 = frame_0.camera_0.x_0 * vec4<f32>((_S447 * (_S446 - frame_0.course_0.y))) + frame_0.camera_0.z_0 * vec4<f32>((1.0f - _S447 * _S445.x));
                }
                else
                {
                    along_0 = _S442;
                }
            }
            else
            {
                along_0 = _S442;
            }
        }
        var _S448 : vec4<f32> = along_0 * vec4<f32>((- frame_0.motion_0.y / 120.0f));
        var _S449 : vec2<f32> = (_S448.xy - _S441 * vec2<f32>(_S448.w)) * _S434 * vec2<f32>(_S439);
        var _S450 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(-0.5f)), (0.0f)));
        var _S451 : f32 = max(_S439, 9.9999997473787516e-05f);
        var _S452 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S450.w - _S439) / _S451);
        var _S453 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(-0.375f)), (0.0f)));
        var _S454 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S453.w - _S439) / _S451);
        var _S455 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(-0.25f)), (0.0f)));
        var _S456 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S455.w - _S439) / _S451);
        var _S457 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(-0.125f)), (0.0f)));
        var _S458 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S457.w - _S439) / _S451);
        var _S459 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(0.0f) / _S451);
        var _S460 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(0.125f)), (0.0f)));
        var _S461 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S460.w - _S439) / _S451);
        var _S462 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(0.25f)), (0.0f)));
        var _S463 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S462.w - _S439) / _S451);
        var _S464 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * vec2<f32>(0.375f)), (0.0f)));
        var _S465 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S464.w - _S439) / _S451);
        var _S466 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S436 + _S449 * _S435), (0.0f)));
        var _S467 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S466.w - _S439) / _S451);
        encoded_0 = (scene_0 + _S450.xyz * vec3<f32>(_S452) + _S453.xyz * vec3<f32>(_S454) + _S455.xyz * vec3<f32>(_S456) + _S457.xyz * vec3<f32>(_S458) + scene_0 * vec3<f32>(_S459) + _S460.xyz * vec3<f32>(_S461) + _S462.xyz * vec3<f32>(_S463) + _S464.xyz * vec3<f32>(_S465) + _S466.xyz * vec3<f32>(_S467)) / vec3<f32>((1.0f + _S452 + _S454 + _S456 + _S458 + _S459 + _S461 + _S463 + _S465 + _S467));
    }
    else
    {
        encoded_0 = scene_0;
    }
    var _S468 : vec2<f32> = vec2<f32>(2.0f);
    var _S469 : vec3<f32> = vec3<f32>(0.72000002861022949f);
    var _S470 : vec3<f32> = vec3<f32>(0.0f);
    var _S471 : i32 = i32(3) - abs(i32(-2));
    var _S472 : i32 = i32(3) - abs(i32(-1));
    var _S473 : i32 = i32(3) - abs(i32(0));
    var _S474 : i32 = i32(3) - abs(i32(1));
    var _S475 : i32 = i32(3) - abs(i32(2));
    var hdr_0 : vec3<f32> = encoded_0 + (max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-2.0f, -2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S471 * _S471)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-1.0f, -2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S472 * _S471)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(0.0f, -2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S473 * _S471)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(1.0f, -2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S474 * _S471)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(2.0f, -2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S475 * _S471)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-2.0f, -1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S471 * _S472)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-1.0f, -1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S472 * _S472)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(0.0f, -1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S473 * _S472)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(1.0f, -1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S474 * _S472)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(2.0f, -1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S475 * _S472)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-2.0f, 0.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S471 * _S473)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-1.0f, 0.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S472 * _S473)) + max(scene_0 - _S469, _S470) * vec3<f32>(f32(_S473 * _S473)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(1.0f, 0.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S474 * _S473)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(2.0f, 0.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S475 * _S473)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-2.0f, 1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S471 * _S474)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-1.0f, 1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S472 * _S474)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(0.0f, 1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S473 * _S474)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S474 * _S474)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(2.0f, 1.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S475 * _S474)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-2.0f, 2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S471 * _S475)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(-1.0f, 2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S472 * _S475)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(0.0f, 2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S473 * _S475)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(1.0f, 2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S474 * _S475)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S436 + vec2<f32>(2.0f, 2.0f) * frame_0.motion_0.zw * _S468), (0.0f))).xyz - _S469, _S470) * vec3<f32>(f32(_S475 * _S475))) * vec3<f32>(0.0041975309140980244f);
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
fn finish( _S476 : pixelInput_5) -> pixelOutput_5
{
    var _S477 : pixelOutput_5 = pixelOutput_5( develop_0(_S476.ndc_1) );
    return _S477;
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
fn reveal( _S478 : pixelInput_6) -> pixelOutput_6
{
    var _S479 : f32 = frame_0.optics_0.z;
    var _S480 : vec2<f32> = (_S478.ndc_2 - frame_0.aperture_0.zw) * vec2<f32>(_S479, 1.0f);
    var radius_0 : f32 = length(_S480) * inverseSqrt(1.0f + _S479 * _S479);
    var radius_1 : f32;
    if(((frame_0.aperture_0.y) > 0.5f))
    {
        var _S481 : f32 = atan2(_S480.x, _S480.y + 1.00000001168609742e-07f);
        var _S482 : f32 = abs(_S481 - 1.2566370964050293f * round(_S481 / 1.2566370964050293f));
        radius_1 = radius_0 * (0.41999998688697815f * cos(_S482) + (1.0f - 0.41999998688697815f * cos(0.62831854820251465f)) / sin(0.62831854820251465f) * sin(_S482));
    }
    else
    {
        radius_1 = radius_0;
    }
    var _S483 : f32 = radius_1 - abs(frame_0.aperture_0.x);
    var _S484 : f32 = max((fwidth((_S483))), 9.99999997475242708e-07f);
    if(((frame_0.aperture_0.x) < 0.0f))
    {
        if((_S483 < (-4.0f * _S484)))
        {
            discard;
        }
        var _S485 : pixelOutput_6 = pixelOutput_6( develop_0(_S478.ndc_2) );
        return _S485;
    }
    if((_S483 > _S484))
    {
        discard;
    }
    var _S486 : pixelOutput_6 = pixelOutput_6( vec4<f32>(develop_0(_S478.ndc_2).xyz, 1.0f - smoothstep(- _S484, _S484, _S483)) );
    return _S486;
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
    @location(4) right_8 : vec3<f32>,
    @location(5) up_7 : vec3<f32>,
    @location(6) forward_5 : vec3<f32>,
};

@vertex
fn sunlight( _S487 : vertexInput_4) -> vertexOutput_0
{
    var _S488 : Placement_0 = Placement_0( _S487.translation_5, _S487.right_8, _S487.up_7, _S487.forward_5 );
    var _S489 : vec4<f32> = _S487.point_13;
    var _S490 : vec4<f32> = _S487.normal_12;
    posePart_0(&(_S489), &(_S490), _S488);
    place_0(&(_S489), &(_S490));
    if(water_0(_S489.w))
    {
        var _S491 : vertexOutput_0 = vertexOutput_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f) );
        return _S491;
    }
    var _S492 : Transform_std140_0 = frame_0.light_0;
    var _S493 : vec4<f32> = Transform_apply_0(&(_S492), vec4<f32>(_S489.xyz, 1.0f));
    var _S494 : vertexOutput_0 = vertexOutput_0( _S493 );
    return _S494;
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
fn innerPane( _S495 : pixelInput_7, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_7
{
    var _S496 : Surface_0 = Surface_0( clip_6, _S495.point_14, _S495.normal_13, _S495.paint_17, _S495.station_7, _S495.transfer_6 );
    var _S497 : vec4<f32> = transmit_0(_S496, true, false);
    var _S498 : pixelOutput_7 = pixelOutput_7( _S497 );
    return _S498;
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
fn outerPane( _S499 : pixelInput_8, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_8
{
    var _S500 : Surface_0 = Surface_0( clip_7, _S499.point_15, _S499.normal_14, _S499.paint_18, _S499.station_8, _S499.transfer_7 );
    var _S501 : vec4<f32> = transmit_0(_S500, false, false);
    var _S502 : pixelOutput_8 = pixelOutput_8( _S501 );
    return _S502;
}

fn seaSlope_0( q_6 : vec2<f32>,  time_0 : f32,  kx_0 : vec3<f32>,  kz_0 : vec3<f32>,  amplitude_0 : vec3<f32>,  warp_0 : vec3<f32>) -> vec2<f32>
{
    var _S503 : vec3<f32> = vec3<f32>(q_6.x) * kx_0 + vec3<f32>(q_6.y) * kz_0 + warp_0;
    var _S504 : vec3<f32> = amplitude_0 * cos(_S503 - vec3<f32>(time_0) * sqrt(vec3<f32>(9.8100004196166992f) * sqrt(kx_0 * kx_0 + kz_0 * kz_0))) * (vec3<f32>(1.0f) - smoothstep(vec3<f32>(0.55000001192092896f), vec3<f32>(2.7999999523162842f), max(abs(dpdx(_S503)), abs(dpdy(_S503)))));
    return vec2<f32>(dot(kx_0, _S504), dot(kz_0, _S504));
}

fn project_0( p_18 : vec3<f32>) -> vec2<f32>
{
    var _S505 : Transform_std140_0 = frame_0.camera_0;
    var _S506 : vec4<f32> = Transform_apply_0(&(_S505), vec4<f32>(p_18, 1.0f));
    return _S506.xy / vec2<f32>(_S506.w) * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
}

fn screenCoverage_0( uv_4 : vec2<f32>) -> f32
{
    var _S507 : vec2<f32> = min(uv_4, vec2<f32>(1.0f) - uv_4);
    return smoothstep(0.0f, 0.045000001788139343f, min(_S507.x, _S507.y));
}

fn area_0( q_7 : vec2<f32>) -> f32
{
    var _S508 : vec2<f32> = dpdx(q_7);
    var _S509 : vec2<f32> = dpdy(q_7);
    return abs(_S508.x * _S509.y - _S508.y * _S509.x);
}

fn film_0( q_8 : vec2<f32>) -> f32
{
    var _S510 : vec2<f32> = floor(q_8);
    var _S511 : vec2<f32> = fract(q_8);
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
        var i_9 : i32 = i32(0);
        loop
        {
            if((i_9 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var _S512 : vec2<f32> = vec2<f32>(f32(i_9), f32(j_3));
            var h_4 : vec3<f32> = fract((_S510 + _S512).xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
            var h_5 : vec3<f32> = h_4 + vec3<f32>(dot(h_4, h_4.yzx + vec3<f32>(33.330001831054688f)));
            var _S513 : vec2<f32> = _S512 - _S511 + vec2<f32>(0.75f) * (fract((h_5.xx + h_5.yz) * h_5.zy) - vec2<f32>(0.5f));
            var _S514 : f32 = dot(_S513, _S513);
            var _S515 : f32 = near_0.x;
            var _S516 : vec2<f32> = vec2<f32>(min(_S515, _S514), min(near_0.y, max(_S515, _S514)));
            var _S517 : i32 = i_9 + i32(1);
            near_0 = _S516;
            i_9 = _S517;
        }
        j_3 = j_3 + i32(1);
    }
    var _S518 : f32 = near_0.x;
    return 0.55000001192092896f * (1.0f - smoothstep(0.014999999664723873f, 0.18000000715255737f, near_0.y - _S518)) + 0.44999998807907104f * smoothstep(0.02500000037252903f, 0.33000001311302185f, _S518);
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
fn shade( _S519 : pixelInput_9, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_9
{
    var _S520 : Surface_0 = Surface_0( clip_8, _S519.point_16, _S519.normal_15, _S519.paint_19, _S519.station_9, _S519.transfer_8 );
    var _S521 : vec3<f32> = _S519.normal_15.xyz;
    if(((dot(_S521, _S521)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S522 : vec3<f32> = _S519.point_16.xyz;
    var _S523 : vec3<f32> = frame_0.eye_0.xyz - _S522;
    var _S524 : f32 = _S519.point_16.w;
    var bubble_0 : f32;
    if(!water_0(_S524))
    {
        var _S525 : vec3<f32> = aerial_0(mist_0(solid_0(_S520, frame_0.eye_0.xyz), _S523), _S522);
        if(((abs(_S524 - 5.0f)) < 0.5f))
        {
            bubble_0 = clip_8.w;
        }
        else
        {
            bubble_0 = 0.0f;
        }
        var _S526 : pixelOutput_9 = pixelOutput_9( vec4<f32>(_S525, bubble_0) );
        return _S526;
    }
    var _S527 : vec3<f32> = normalize(_S523);
    var _S528 : f32 = frame_0.motion_0.x;
    var _S529 : vec2<f32> = _S519.station_9 + vec2<f32>(0.0f, _S528 * frame_0.motion_0.y);
    var _S530 : f32 = max(length(dpdx(_S529)), length(dpdy(_S529)));
    var _S531 : vec2<f32> = _S529.yx;
    var _S532 : vec2<f32> = vec2<f32>(_S528);
    var _S533 : vec2<f32> = vec2<f32>(2.0f);
    var _S534 : vec2<f32> = sin(_S529 * vec2<f32>(15.0f, 23.0f) + sin(_S531 * vec2<f32>(9.0f) + _S532) + _S533 * sin(_S529 * vec2<f32>(5.0f) + _S531 * vec2<f32>(3.0f) - _S532) + vec2<f32>((2.0f * _S528)));
    var _S535 : bool;
    if((frame_0.lighting_0.vehicles_0) != u32(0))
    {
        _S535 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S535 = false;
    }
    var _S536 : bool = (_S524 < 0.93999999761581421f);
    var slope_0 : vec2<f32> = vec2<f32>(0.017999999225139618f) * _S534;
    var slope_1 : vec2<f32>;
    if(_S536)
    {
        var _S537 : vec3<f32> = sin(vec3<f32>(_S529.x) * vec3<f32>(0.62999999523162842f, -0.50999999046325684f, 0.37000000476837158f) + vec3<f32>(_S529.y) * vec3<f32>(-0.41999998688697815f, 0.8399999737739563f, 0.95999997854232788f) - vec3<f32>(_S528) * vec3<f32>(2.0f, 2.2999999523162842f, 2.5f));
        slope_1 = slope_0 * vec2<f32>((1.0f - smoothstep(0.035000000149011612f, 0.14000000059604645f, _S530))) + seaSlope_0(_S529, _S528, vec3<f32>(2.4000000953674316f, -3.0f, 10.0f), vec3<f32>(1.2000000476837158f, 6.0f, -3.0f), vec3<f32>(0.0080000003799796104f, 0.0027000000700354576f, 0.00139999995008111f), vec3<f32>(1.3999999761581421f) * _S537) + seaSlope_0(_S529, _S528, vec3<f32>(-1.3799999952316284f, 3.0799999237060547f, -4.9000000953674316f), vec3<f32>(1.1599999666213989f, -0.81999999284744263f, 2.619999885559082f), vec3<f32>(0.008999999612569809f, 0.0060000000521540642f, 0.0030000000260770321f), vec3<f32>(1.7000000476837158f) * _S537.yzx);
    }
    else
    {
        slope_1 = slope_0;
    }
    if(_S535)
    {
        var _S538 : vec2<f32> = vec2<f32>(saturate(2.0f * length(_S519.normal_15.xz) + _S519.normal_15.w)) * sin(vec2<f32>(dot(_S519.station_9, vec2<f32>(61.0f, 32.0f)), dot(_S519.station_9, vec2<f32>(-97.0f, 55.0f))) - _S532 * vec2<f32>(26.0f, 34.0f) + _S533 * sin(vec2<f32>(8.0f) * _S519.station_9.yx - vec2<f32>((_S528 * 3.0f)))) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.014000000432133675f, 0.0080000003799796104f), vec2<f32>(0.045000001788139343f, 0.028000000864267349f), vec2<f32>(_S530)));
        slope_1 = slope_1 + (vec2<f32>(0.88999998569488525f, 0.46000000834465027f) * vec2<f32>(0.061000000685453415f) * vec2<f32>(_S538.x) + vec2<f32>(-0.87000000476837158f, 0.49000000953674316f) * vec2<f32>(0.037000000476837158f) * vec2<f32>(_S538.y));
    }
    var _S539 : vec3<f32> = normalize(_S521 + vec3<f32>(slope_1.x, 0.0f, slope_1.y));
    var _S540 : vec3<f32> = - _S527;
    var _S541 : vec3<f32> = reflect(_S540, _S539);
    var _S542 : vec2<f32> = project_0(vec3<f32>(_S522.x, 0.0f, _S522.z));
    var _S543 : Transform_std140_0 = frame_0.camera_0;
    var _S544 : vec4<f32> = Transform_apply_0(&(_S543), vec4<f32>(_S539.x, 0.0f, _S539.z, 0.0f));
    var _S545 : vec2<f32> = _S542 + _S544.xy * vec2<f32>(0.028000000864267349f, -0.028000000864267349f);
    var _S546 : bool;
    if(_S535)
    {
        _S546 = true;
    }
    else
    {
        _S546 = _S536;
    }
    var mirrorUV_0 : vec2<f32>;
    if(_S546)
    {
        var _S547 : vec3<f32> = _S522 + _S541 * vec3<f32>(0.51999998092651367f);
        mirrorUV_0 = project_0(vec3<f32>(_S547.x, - _S547.y, _S547.z));
    }
    else
    {
        mirrorUV_0 = _S545;
    }
    var reflected_0 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (mirrorUV_0), (0.0f)));
    if(_S535)
    {
        _S546 = true;
    }
    else
    {
        _S546 = _S536;
    }
    var reflected_1 : vec4<f32>;
    if(_S546)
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
        transmission_1 = seaSky_0(_S541, 0.55000001192092896f, environmentClear_0(_S541, 0.0f));
    }
    else
    {
        transmission_1 = skyline_0(_S541, 0.0f);
    }
    var _S548 : f32 = reflected_1.w;
    var _S549 : vec3<f32> = reflected_1.xyz + vec3<f32>((1.0f - _S548)) * transmission_1;
    var _S550 : bool = (_S524 > 1.125f);
    if(_S550)
    {
        slope_1 = project_0(_S522);
    }
    else
    {
        slope_1 = _S542;
    }
    var _S551 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (slope_1), (0.0f)));
    var _S552 : vec3<f32> = refract(_S540, _S539, 0.75f);
    var _S553 : f32 = _S551.w + _S522.y;
    var _S554 : f32 = max(0.0f, _S553) / max(0.34999999403953552f, - _S552.y);
    var _S555 : vec2<f32> = project_0(_S522 + _S552 * vec3<f32>(_S554));
    var _S556 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (_S555), (0.0f)));
    var _S557 : vec3<f32> = refract(- frame_0.sun_0.xyz, _S539, 0.75f);
    var _S558 : vec2<f32> = _S522.xz;
    var _S559 : f32 = clamp(area_0(_S558) / max(9.99999993922529029e-09f, area_0(_S558 + _S557.xz * vec2<f32>(_S553) / vec2<f32>(max(0.30000001192092896f, - _S557.y)))), 0.15000000596046448f, 6.0f);
    var _S560 : f32 = visibility_0(_S522, _S539);
    var _S561 : vec3<f32> = vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f) * vec3<f32>((0.41999998688697815f + 0.57999998331069946f * _S560));
    var transmission_2 : vec3<f32> = mix(_S561, mix(_S551, _S556, vec4<f32>(smoothstep(0.0f, 0.045000001788139343f, _S556.w))).xyz * vec3<f32>((1.0f + 0.55000001192092896f * _S559)) + vec3<f32>((max(0.0f, _S559 - 1.0f) * _S560)) * vec3<f32>(0.054999999701976776f, 0.20999999344348907f, 0.2199999988079071f), exp(vec3<f32>(- _S554) * vec3<f32>(5.0f, 1.940000057220459f, 1.3600000143051147f)));
    if(_S535)
    {
        _S535 = true;
    }
    else
    {
        _S535 = _S536;
    }
    if(_S535)
    {
        transmission_1 = mix(_S561, transmission_2, vec3<f32>(screenCoverage_0(_S555)));
    }
    else
    {
        transmission_1 = transmission_2;
    }
    var _S562 : f32 = 1.0f - saturate(dot(_S527, _S539));
    var color_4 : vec3<f32> = mix(transmission_1, _S549, vec3<f32>(mix(0.020999999716877937f + 0.97899997234344482f * pow(_S562, 5.0f), 1.0f, 0.4699999988079071f * _S548 * _S562))) + vec3<f32>(4.0f, 2.0f, 0.80000001192092896f) * vec3<f32>((pow(saturate(dot(_S541, frame_0.sun_0.xyz)), 460.0f) * _S560));
    var color_5 : vec3<f32>;
    if(_S550)
    {
        color_5 = mix(_S551.xyz, color_4, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, _S553)));
    }
    else
    {
        color_5 = color_4;
    }
    var color_6 : vec3<f32> = mix(color_5, _S519.paint_19.xyz * vec3<f32>((0.80000001192092896f + _S560)), vec3<f32>(saturate(_S519.paint_19.w * 1.4199999570846558f)));
    var _S563 : f32 = _S519.normal_15.w;
    if((_S563 > 0.0010000000474974513f))
    {
        var _S564 : f32 = 1.0f - smoothstep(0.016000000759959221f, 0.11500000208616257f, _S530);
        if((_S564 > 0.0f))
        {
            var _S565 : f32 = frame_0.motion_0.y / 120.0f;
            var i_10 : i32 = i32(0);
            bubble_0 = 0.0f;
            loop
            {
                if((i_10 < i32(4)))
                {
                }
                else
                {
                    break;
                }
                var _S566 : vec2<f32> = _S529 + vec2<f32>(0.0f, (f32(i_10) - 1.5f) * _S565 * 0.25f);
                var filmSum_0 : f32 = bubble_0 + film_0((_S566 + vec2<f32>(0.024000000208616257f) * _S534 + vec2<f32>(0.014000000432133675f) * sin(vec2<f32>(24.0f) * _S566.yx + _S533 * _S534)) * vec2<f32>(15.0f, 8.0f));
                i_10 = i_10 + i32(1);
                bubble_0 = filmSum_0;
            }
            bubble_0 = mix(0.43000000715255737f, bubble_0 * 0.25f, _S564);
        }
        else
        {
            bubble_0 = 0.43000000715255737f;
        }
        var _S567 : f32 = saturate(_S563);
        var _S568 : f32 = smoothstep(0.15999999642372131f, 0.86000001430511475f, _S567 * (0.38999998569488525f + 1.2200000286102295f * bubble_0 + 0.11999999731779099f * _S534.x * _S564));
        color_5 = mix(color_6, mix(vec3<f32>(0.037999998778104782f, 0.34000000357627869f, 0.49000000953674316f), vec3<f32>(0.77999997138977051f, 0.97000002861022949f, 1.0f), vec3<f32>(_S568)) * vec3<f32>((0.61000001430511475f + 0.64999997615814209f * _S560 * (0.41999998688697815f + 0.57999998331069946f * saturate(dot(_S539, frame_0.sun_0.xyz))))), vec3<f32>(saturate(_S567 * 0.11999999731779099f + _S568 * 0.81000000238418579f)));
    }
    else
    {
        color_5 = color_6;
    }
    var _S569 : pixelOutput_9 = pixelOutput_9( vec4<f32>(aerial_0(mist_0(color_5, _S523), _S522), 0.0f) );
    return _S569;
}

struct ScreenPoint_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_3 : vec2<f32>,
};

@vertex
fn screen(@builtin(vertex_index) id_0 : u32) -> ScreenPoint_0
{
    var s_11 : ScreenPoint_0;
    var _S570 : vec2<f32> = vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_11.ndc_3 = _S570;
    s_11.clip_9 = vec4<f32>(_S570, 1.0f, 1.0f);
    return s_11;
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
fn sky( _S571 : pixelInput_10) -> pixelOutput_10
{
    var _S572 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S573 : vec4<f32> = Transform_apply_0(&(_S572), vec4<f32>(_S571.ndc_4, 0.5f, 1.0f));
    var _S574 : vec3<f32> = normalize(_S573.xyz - frame_0.eye_0.xyz * vec3<f32>(_S573.w));
    var _S575 : pixelOutput_10 = pixelOutput_10( vec4<f32>(skyline_0(_S574, 0.0f) + beam_0(_S574, 60.0f), 0.0f) );
    return _S575;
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
    var _S576 : Patch_0;
    _S576.beat_0 = beat_1;
    _S576.swell_0 = swell_1;
    _S576.glow_0 = glow_1;
    _S576.tension_0 = tension_1;
    return _S576;
}

fn rotate_0( p_19 : vec2<f32>,  a_0 : f32) -> vec2<f32>
{
    return p_19 * vec2<f32>(cos(a_0)) + vec2<f32>(- p_19.y, p_19.x) * vec2<f32>(sin(a_0));
}

fn jewels_0( p_20 : vec3<f32>,  c_2 : Patch_0) -> f32
{
    var _S577 : vec3<f32> = p_20;
    var _S578 : vec2<f32> = rotate_0(p_20.xz, 0.31999999284744263f * c_2.beat_0 + p_20.y * (0.72000002861022949f + 0.2800000011920929f * cos(c_2.beat_0 * 0.51999998092651367f) + 0.5f * c_2.tension_0));
    _S577.x = _S578.x;
    _S577.z = _S578.y;
    var _S579 : f32 = (_S577[i32(1)] + 0.090000003576278687f * sin(5.0f * _S577.z + 3.1415901184082031f * c_2.beat_0)) / (1.0f - 0.11999999731779099f * c_2.swell_0);
    _S577[i32(1)] = _S579;
    var bound_0 : f32 = abs(_S577.y) - 1.2899999618530273f;
    var level_0 : f32 = _S577.y / 0.37999999523162842f;
    var row_0 : f32 = round(level_0);
    _S577[i32(1)] = _S579 - row_0 * 0.37999999523162842f;
    var _S580 : vec2<f32> = rotate_0(_S577.xz, -0.6981317400932312f * round(atan2(_S577.z, _S577.x) / 0.6981317400932312f));
    _S577.x = _S580.x;
    _S577.z = _S580.y;
    _S577[i32(0)] = _S577[i32(0)] - (0.4699999988079071f + 0.065999999642372131f * cos(level_0 * 1.6000000238418579f - 1.3500000238418579f * c_2.beat_0) + 0.098999999463558197f * c_2.swell_0);
    var _S581 : vec3<f32> = abs(_S577);
    _S577 = _S581;
    var _S582 : f32 = _S581.x;
    var _S583 : f32 = _S581.y;
    var _S584 : f32 = _S581.z;
    return max(bound_0, min((_S582 + _S583 + _S584 - (0.10599999874830246f + 0.045000001788139343f * c_2.swell_0 + 0.037000000476837158f * cos(2.0f * row_0 + c_2.beat_0))) * 0.57735002040863037f, min(min(length(_S581.xy), length(_S581.xz)), length(vec2<f32>(_S582, (_S583 - _S584) * 0.7070000171661377f))) - 0.008999999612569809f));
}

fn meld_0( a_1 : f32,  b_0 : f32,  k_2 : f32) -> f32
{
    var _S585 : f32 = max(k_2 - abs(a_1 - b_0), 0.0f);
    return min(a_1, b_0) - _S585 * _S585 * 0.25f / k_2;
}

fn porcelain_0( p_21 : vec3<f32>,  c_3 : Patch_0) -> f32
{
    var _S586 : vec3<f32> = p_21;
    var _S587 : vec2<f32> = rotate_0(p_21.xz, c_3.beat_0 * 0.40999999642372131f + p_21.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_3.beat_0) + 0.47999998927116394f * c_3.tension_0));
    _S586.x = _S587.x;
    _S586.z = _S587.y;
    var _S588 : f32 = 0.085000000894069672f * c_3.swell_0;
    _S586[i32(1)] = _S586[i32(1)] * (1.059999942779541f + _S588);
    var _S589 : f32 = 0.31999999284744263f + _S588;
    var d_1 : f32 = 10.0f;
    var i_11 : i32 = i32(-1);
    loop
    {
        if((i_11 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var _S590 : f32 = f32(i_11);
        var phase_2 : f32 = 0.87000000476837158f * c_3.beat_0 + _S590 * 2.0999999046325684f;
        var _S591 : f32 = cos(phase_2);
        var _S592 : vec3<f32> = _S586 - vec3<f32>(0.0f, _S590 * 0.68000000715255737f, 0.12999999523162842f * _S591);
        var q_9 : vec3<f32> = _S592;
        var _S593 : vec2<f32> = rotate_0(_S592.xy, 0.62000000476837158f * sin(phase_2));
        q_9.x = _S593.x;
        q_9.y = _S593.y;
        q_9[i32(0)] = abs(q_9.x) - 0.28999999165534973f - 0.094999998807907104f * _S591;
        q_9[i32(1)] = q_9[i32(1)] * 0.80000001192092896f;
        var _S594 : f32 = meld_0(d_1, length(q_9) - _S589, 0.31000000238418579f);
        var _S595 : i32 = i_11 + i32(1);
        d_1 = _S594;
        i_11 = _S595;
    }
    return d_1 + 0.026000000536441803f * sin(10.0f * _S586.x + 2.0f * _S586.y) * cos(6.0f * _S586.z - c_3.beat_0 * 0.5f);
}

fn field_0( p_22 : vec3<f32>,  c_4 : Patch_0,  crystal_0 : bool) -> f32
{
    var _S596 : f32;
    if(crystal_0)
    {
        _S596 = jewels_0(p_22, c_4);
    }
    else
    {
        _S596 = porcelain_0(p_22, c_4);
    }
    return _S596;
}

fn gradient_0( p_23 : vec3<f32>,  c_5 : Patch_0,  crystal_1 : bool) -> vec3<f32>
{
    const _S597 : vec3<f32> = vec3<f32>(0.0020000000949949026f, 0.0f, 0.0f);
    const _S598 : vec3<f32> = vec3<f32>(0.0f, 0.0020000000949949026f, 0.0f);
    const _S599 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0020000000949949026f);
    return normalize(vec3<f32>(field_0(p_23 + _S597, c_5, crystal_1) - field_0(p_23 - _S597, c_5, crystal_1), field_0(p_23 + _S598, c_5, crystal_1) - field_0(p_23 - _S598, c_5, crystal_1), field_0(p_23 + _S599, c_5, crystal_1) - field_0(p_23 - _S599, c_5, crystal_1)));
}

fn material_2( p_24 : vec3<f32>,  ray_8 : vec3<f32>,  c_6 : Patch_0,  crystal_2 : bool,  mist_1 : vec3<f32>) -> vec3<f32>
{
    var n_9 : vec3<f32> = gradient_0(p_24, c_6, crystal_2);
    var key_0 : vec3<f32> = normalize(vec3<f32>(-0.64999997615814209f, 0.85000002384185791f, 0.54000002145767212f));
    var rim_0 : f32 = pow(saturate(1.0f + dot(n_9, ray_8)), 2.0f);
    var ao_0 : f32 = saturate(field_0(p_24 + n_9 * vec3<f32>(0.14000000059604645f), c_6, crystal_2) / 0.14000000059604645f);
    var n_10 : vec3<f32>;
    var col_0 : vec3<f32>;
    if(crystal_2)
    {
        var _S600 : f32 = p_24.z;
        var col_1 : vec3<f32> = mix(vec3<f32>(0.012000000104308128f, 0.68999999761581421f, 0.8399999737739563f), vec3<f32>(1.6000000238418579f, 0.34000000357627869f, 0.043999999761581421f), vec3<f32>(smoothstep(0.36000001430511475f, 0.8399999737739563f, sin(6.0f * p_24.y - c_6.beat_0 * 1.5700000524520874f + 2.0f * _S600)))) * vec3<f32>((0.054999999701976776f + 0.70999997854232788f * pow(saturate(dot(n_9, key_0) * 0.5f + 0.5f), 3.0f) + rim_0 * 1.7000000476837158f + 0.62999999523162842f * c_6.glow_0 * ao_0)) * vec3<f32>((0.47999998927116394f + 1.4500000476837158f * smoothstep(-0.40000000596046448f, 0.80000001192092896f, _S600))) + mist_1;
        n_10 = n_9;
        col_0 = col_1;
    }
    else
    {
        var n_11 : vec3<f32> = normalize(n_9 + vec3<f32>((0.043000001460313797f * cos((length(p_24.xy + vec2<f32>(0.17000000178813934f, 0.11999999731779099f)) + p_24.z * 0.2199999988079071f + 0.043999999761581421f * sin(6.0f * p_24.y + c_6.beat_0 * 0.51999998092651367f)) * 155.0f))) * vec3<f32>(1.0f, 0.37999999523162842f, 0.11999999731779099f));
        var light_10 : f32 = saturate(0.52999997138977051f + 0.56000000238418579f * dot(n_11, key_0));
        var col_2 : vec3<f32> = mix(vec3<f32>(0.27000001072883606f, 0.0060000000521540642f, 0.13699999451637268f), vec3<f32>(1.6200000047683716f, 0.51999998092651367f, 0.20999999344348907f), vec3<f32>((light_10 * light_10))) * vec3<f32>((0.18999999761581421f + 0.93000000715255737f * light_10)) * vec3<f32>((0.14000000059604645f + 0.92000001668930054f * ao_0)) + vec3<f32>(0.090000003576278687f, 0.63999998569488525f, 1.1499999761581421f) * vec3<f32>(rim_0) * vec3<f32>((0.33000001311302185f + c_6.glow_0));
        n_10 = n_11;
        col_0 = col_2;
    }
    var r_6 : vec3<f32> = reflect(ray_8, n_10);
    var _S601 : f32 = saturate(dot(r_6, key_0));
    var _S602 : f32;
    if(crystal_2)
    {
        _S602 = 16.0f;
    }
    else
    {
        _S602 = 45.0f;
    }
    return col_0 + (vec3<f32>(pow(_S601, _S602)) * vec3<f32>(2.0f, 1.8700000047683716f, 1.3999999761581421f) + vec3<f32>(pow(saturate(dot(r_6, normalize(vec3<f32>(1.0f, 0.20000000298023224f, -0.47999998927116394f)))), 13.0f)) * vec3<f32>(0.38999998569488525f, 1.0f, 1.7999999523162842f)) * vec3<f32>((0.60000002384185791f + 1.6000000238418579f * c_6.glow_0));
}

struct StudySample_0
{
    @location(0) color_7 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

@fragment
fn study(@builtin(position) position_1 : vec4<f32>, @builtin(sample_index) sample_0 : u32) -> StudySample_0
{
    var hit_1 : bool;
    var c_7 : Patch_0 = Patch_x24init_0(frame_0.patchControls_0.x, frame_0.patchControls_0.y, frame_0.patchControls_0.z, frame_0.patchControls_0.w);
    var crystal_3 : bool = ((frame_0.optics_0.x) > 1.5f);
    var _S603 : vec2<f32>;
    if((sample_0 < u32(2)))
    {
        _S603 = vec2<f32>(0.25f, 0.64999997615814209f);
    }
    else
    {
        _S603 = vec2<f32>(0.64999997615814209f, -0.25f);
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
    var ndc_5 : vec2<f32> = (floor(position_1.xy) + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f) + _S603 * vec2<f32>(distance_1) * frame_0.motion_0.zw;
    var uv_5 : vec2<f32> = ndc_5 * vec2<f32>(frame_0.optics_0.z, 1.0f) / vec2<f32>(min(frame_0.optics_0.z, 0.5625f));
    var _S604 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S605 : vec4<f32> = Transform_apply_0(&(_S604), vec4<f32>(ndc_5, 0.5f, 1.0f));
    const center_2 : vec3<f32> = vec3<f32>(0.0f, 1.6499999761581421f, 0.0f);
    const flip_0 : vec3<f32> = vec3<f32>(1.0f, 1.0f, -1.0f);
    var ro_0 : vec3<f32> = (frame_0.eye_0.xyz - center_2) * flip_0;
    var ray_9 : vec3<f32> = normalize(_S605.xyz - frame_0.eye_0.xyz * vec3<f32>(_S605.w)) * flip_0;
    var bg_0 : vec3<f32>;
    if(crystal_3)
    {
        bg_0 = vec3<f32>(0.0010000000474974513f, 0.0040000001899898052f, 0.014000000432133675f);
    }
    else
    {
        bg_0 = vec3<f32>(0.02199999988079071f, 0.0060000000521540642f, 0.032000001519918442f);
    }
    var p_25 : vec3<f32>;
    if(crystal_3)
    {
        p_25 = vec3<f32>(0.0f, 0.071999996900558472f, 0.082000002264976501f);
    }
    else
    {
        p_25 = vec3<f32>(0.18999999761581421f, 0.024000000208616257f, 0.0099999997764825821f);
    }
    var bg_1 : vec3<f32> = bg_0 + p_25 * vec3<f32>(exp(-1.5f * length(uv_5 + vec2<f32>(0.5f, -0.6600000262260437f))));
    var _S606 : f32 = length(ro_0);
    var _S607 : f32 = _S606 - 1.6499999761581421f;
    p_25 = ro_0;
    var i_12 : i32 = i32(0);
    distance_1 = _S607;
    var aura_0 : f32 = 0.0f;
    loop
    {
        var _S608 : i32;
        if(crystal_3)
        {
            _S608 = i32(160);
        }
        else
        {
            _S608 = i32(100);
        }
        if((i_12 < _S608))
        {
        }
        else
        {
            hit_1 = false;
            break;
        }
        var p_26 : vec3<f32> = ro_0 + vec3<f32>(distance_1) * ray_9;
        var d_2 : f32 = field_0(p_26, c_7, crystal_3);
        if((d_2 < 0.0010000000474974513f))
        {
            hit_1 = true;
            p_25 = p_26;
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
        var _S609 : f32;
        if(crystal_3)
        {
            _S609 = 0.46000000834465027f;
        }
        else
        {
            _S609 = 0.57999998331069946f;
        }
        var distance_2 : f32 = distance_1 + d_2 * _S609;
        if((distance_2 > (_S606 + 1.6499999761581421f)))
        {
            hit_1 = false;
            p_25 = p_26;
            aura_0 = aura_1;
            break;
        }
        var _S610 : i32 = i_12 + i32(1);
        p_25 = p_26;
        i_12 = _S610;
        distance_1 = distance_2;
        aura_0 = aura_1;
    }
    var mist_2 : vec3<f32> = vec3<f32>(aura_0) * vec3<f32>(0.019999999552965164f, 0.38999998569488525f, 0.56999999284744263f) * vec3<f32>((0.69999998807907104f + c_7.glow_0));
    var result_0 : StudySample_0;
    result_0.color_7 = vec4<f32>(bg_1 + mist_2, 0.0f);
    result_0.depth_0 = 1.0f;
    if(hit_1)
    {
        var _S611 : Transform_std140_0 = frame_0.camera_0;
        var _S612 : vec4<f32> = Transform_apply_0(&(_S611), vec4<f32>(center_2 + p_25 * flip_0, 1.0f));
        result_0.depth_0 = _S612.z / _S612.w;
        result_0.color_7 = vec4<f32>(material_2(p_25, ray_9, c_7, crystal_3, mist_2), 1.0f);
    }
    return result_0;
}
