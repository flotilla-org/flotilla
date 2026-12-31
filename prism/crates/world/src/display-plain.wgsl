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

fn placeSurface_0( point_1 : ptr<function, vec4<f32>>,  normal_1 : ptr<function, vec4<f32>>,  flex_0 : f32)
{
    place_0(&((*point_1)), &((*normal_1)));
    var _S22 : bool;
    if(((*point_1).w) == 28.0f)
    {
        _S22 = (flex_0 > 0.0f);
    }
    else
    {
        _S22 = false;
    }
    if(_S22)
    {
        var t_1 : f32 = frame_0.motion_0.x - min(2.5999999046325684f * flex_0, 0.18000000715255737f);
        var p_2 : vec3<f32> = (*point_1).xyz;
        var crosswind_0 : f32 = sin(dot(p_2, vec3<f32>(-1.4299999475479126f, 0.9100000262260437f, 1.8200000524520874f)) - 2.809999942779541f * t_1);
        var flutter_0 : f32 = sin(dot(p_2, vec3<f32>(-3.309999942779541f, 4.5100002288818359f, 2.2699999809265137f)) - 6.7300000190734863f * t_1);
        var bend_0 : vec2<f32> = vec2<f32>(0.86000001430511475f, 0.50999999046325684f) * vec2<f32>((0.85000002384185791f * (0.49000000953674316f * sin(dot(p_2, vec3<f32>(0.95999997854232788f, 0.18999999761581421f, 0.5899999737739563f)) - 1.3700000047683716f * t_1) + 0.36000001430511475f * sin(dot(p_2, vec3<f32>(1.2300000190734863f, -0.37000000476837158f, -1.940000057220459f)) - 3.7899999618530273f * t_1) + 0.15000000596046448f * crosswind_0))) + vec2<f32>(-0.50999999046325684f, 0.86000001430511475f) * vec2<f32>((0.33000001311302185f * crosswind_0 + 0.18000000715255737f * flutter_0));
        var _S23 : vec2<f32> = (*point_1).xz + vec2<f32>(flex_0) * bend_0;
        (*point_1).x = _S23.x;
        (*point_1).z = _S23.y;
        (*point_1)[i32(1)] = (*point_1)[i32(1)] + flex_0 * (0.27000001072883606f * flutter_0 - 0.2199999988079071f * dot(bend_0, bend_0));
        var turn_0 : vec2<f32> = bend_0 * vec2<f32>(min(flex_0 * 2.5999999046325684f, 0.12999999523162842f));
        var _S24 : vec3<f32> = normalize((*normal_1).xyz + vec3<f32>(turn_0.x * (*normal_1).y, - dot(turn_0, (*normal_1).xz), turn_0.y * (*normal_1).y));
        (*normal_1).x = _S24.x;
        (*normal_1).y = _S24.y;
        (*normal_1).z = _S24.z;
    }
    return;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_3 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_3.x) + (*this_0).y_0 * vec4<f32>(p_3.y) + (*this_0).z_0 * vec4<f32>(p_3.z) + (*this_0).w_0 * vec4<f32>(p_3.w);
}

struct Surface_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) point_2 : vec4<f32>,
    @location(1) normal_2 : vec4<f32>,
    @location(2) paint_0 : vec4<f32>,
    @location(3) station_1 : vec2<f32>,
    @location(4) transfer_0 : vec4<f32>,
};

fn projectWorld_0( point_3 : ptr<function, vec4<f32>>,  normal_3 : ptr<function, vec4<f32>>,  paint_1 : ptr<function, vec4<f32>>,  pose_2 : ptr<function, Placement_0>) -> Surface_0
{
    var _S25 : vec4<f32> = (*point_3);
    var _S26 : vec4<f32> = (*normal_3);
    var _S27 : vec4<f32> = (*paint_1);
    posePart_0(&(_S25), &(_S26), (*pose_2));
    var s_1 : Surface_0;
    s_1.station_1 = _S25.xz;
    s_1.transfer_0 = vec4<f32>(0.0f);
    if(((_S26.w) <= -128.0f))
    {
        var code_0 : u32 = u32(- _S26.w - 128.0f);
        _S26[i32(3)] = f32((code_0 & (u32(255)))) * 0.0099999997764825821f;
        var light_1 : vec3<f32> = vec3<f32>(f32((((code_0 >> (u32(14)))) & (u32(7)))), f32((((code_0 >> (u32(11)))) & (u32(7)))), f32((((code_0 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_1.transfer_0 = vec4<f32>(light_1 * light_1, f32((code_0 >> (u32(17)))) / 127.0f);
    }
    var _S28 : bool;
    if((_S25.w) == 20.0f)
    {
        _S28 = true;
    }
    else
    {
        _S28 = (_S25.w) == 52.0f;
    }
    if(_S28)
    {
        s_1.station_1 = _S27.xy;
        var rgb_0 : u32 = u32(_S27.z);
        var _S29 : vec3<f32> = vec3<f32>(f32((rgb_0 & (u32(255)))), f32((((rgb_0 >> (u32(8)))) & (u32(255)))), f32((rgb_0 >> (u32(16))))) / vec3<f32>(255.0f);
        _S27.x = _S29.x;
        _S27.y = _S29.y;
        _S27.z = _S29.z;
        if(((_S27.w) < 0.5f))
        {
            if(rgb_0 == u32(16433668))
            {
                _S28 = true;
            }
            else
            {
                _S28 = rgb_0 == u32(219647);
            }
            if(_S28)
            {
                _S28 = true;
            }
            else
            {
                _S28 = rgb_0 == u32(5375999);
            }
        }
        else
        {
            _S28 = false;
        }
        if(_S28)
        {
            var _S30 : bool = rgb_0 == u32(5375999);
            var _S31 : i32;
            if(_S30)
            {
                _S31 = i32(1);
            }
            else
            {
                _S31 = i32(0);
            }
            var _S32 : vec4<f32> = frame_0.livery_0[_S31];
            if(((frame_0.livery_0[_S31].w) > 0.0f))
            {
                var _S33 : vec3<f32> = _S32.xyz;
                var _S34 : f32;
                if(_S30)
                {
                    _S34 = -2.0f;
                }
                else
                {
                    _S34 = -1.0f;
                }
                _S27 = vec4<f32>(_S33, _S34);
            }
        }
    }
    placeSurface_0(&(_S25), &(_S26), _S27.w);
    var _S35 : Transform_std140_0 = frame_0.camera_0;
    var _S36 : vec4<f32> = Transform_apply_0(&(_S35), vec4<f32>(_S25.xyz, 1.0f));
    s_1.clip_0 = _S36;
    s_1.point_2 = _S25;
    s_1.normal_2 = _S26;
    s_1.paint_0 = _S27;
    return s_1;
}

struct vertexInput_0
{
    @location(0) point_4 : vec4<f32>,
    @location(1) normal_4 : vec4<f32>,
    @location(2) paint_2 : vec4<f32>,
    @location(3) translation_1 : vec4<f32>,
    @location(4) right_2 : vec3<f32>,
    @location(5) up_1 : vec3<f32>,
    @location(6) forward_1 : vec3<f32>,
};

@vertex
fn projectWorld( _S37 : vertexInput_0) -> Surface_0
{
    var _S38 : Placement_0 = Placement_0( _S37.translation_1, _S37.right_2, _S37.up_1, _S37.forward_1 );
    var _S39 : vec4<f32> = _S37.point_4;
    var _S40 : vec4<f32> = _S37.normal_4;
    var _S41 : vec4<f32> = _S37.paint_2;
    posePart_0(&(_S39), &(_S40), _S38);
    var s_2 : Surface_0;
    s_2.station_1 = _S39.xz;
    s_2.transfer_0 = vec4<f32>(0.0f);
    if(((_S40.w) <= -128.0f))
    {
        var code_1 : u32 = u32(- _S40.w - 128.0f);
        _S40[i32(3)] = f32((code_1 & (u32(255)))) * 0.0099999997764825821f;
        var light_2 : vec3<f32> = vec3<f32>(f32((((code_1 >> (u32(14)))) & (u32(7)))), f32((((code_1 >> (u32(11)))) & (u32(7)))), f32((((code_1 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_2.transfer_0 = vec4<f32>(light_2 * light_2, f32((code_1 >> (u32(17)))) / 127.0f);
    }
    var _S42 : bool;
    if((_S39.w) == 20.0f)
    {
        _S42 = true;
    }
    else
    {
        _S42 = (_S39.w) == 52.0f;
    }
    if(_S42)
    {
        s_2.station_1 = _S41.xy;
        var rgb_1 : u32 = u32(_S41.z);
        var _S43 : vec3<f32> = vec3<f32>(f32((rgb_1 & (u32(255)))), f32((((rgb_1 >> (u32(8)))) & (u32(255)))), f32((rgb_1 >> (u32(16))))) / vec3<f32>(255.0f);
        _S41.x = _S43.x;
        _S41.y = _S43.y;
        _S41.z = _S43.z;
        if(((_S41.w) < 0.5f))
        {
            if(rgb_1 == u32(16433668))
            {
                _S42 = true;
            }
            else
            {
                _S42 = rgb_1 == u32(219647);
            }
            if(_S42)
            {
                _S42 = true;
            }
            else
            {
                _S42 = rgb_1 == u32(5375999);
            }
        }
        else
        {
            _S42 = false;
        }
        if(_S42)
        {
            var _S44 : bool = rgb_1 == u32(5375999);
            var _S45 : i32;
            if(_S44)
            {
                _S45 = i32(1);
            }
            else
            {
                _S45 = i32(0);
            }
            var _S46 : vec4<f32> = frame_0.livery_0[_S45];
            if(((frame_0.livery_0[_S45].w) > 0.0f))
            {
                var _S47 : vec3<f32> = _S46.xyz;
                var _S48 : f32;
                if(_S44)
                {
                    _S48 = -2.0f;
                }
                else
                {
                    _S48 = -1.0f;
                }
                _S41 = vec4<f32>(_S47, _S48);
            }
        }
    }
    placeSurface_0(&(_S39), &(_S40), _S41.w);
    var _S49 : Transform_std140_0 = frame_0.camera_0;
    var _S50 : vec4<f32> = Transform_apply_0(&(_S49), vec4<f32>(_S39.xyz, 1.0f));
    s_2.clip_0 = _S50;
    s_2.point_2 = _S39;
    s_2.normal_2 = _S40;
    s_2.paint_0 = _S41;
    return s_2;
}

fn water_0( kind_0 : f32) -> bool
{
    return ((abs(kind_0 - 1.0f)) < 0.5f);
}

fn laneAt_0( p_4 : vec3<f32>) -> u32
{
    var _S51 : u32;
    if(((dot(frame_0.lateral_0.xyz, p_4 - vec3<f32>(0.5f) * (frame_0.centers_0[i32(0)].xyz + frame_0.centers_0[i32(1)].xyz))) > 0.0f))
    {
        _S51 = u32(1);
    }
    else
    {
        _S51 = u32(0);
    }
    return _S51;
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
    @location(0) point_5 : vec4<f32>,
    @location(1) normal_5 : vec4<f32>,
    @location(2) paint_3 : vec4<f32>,
    @location(3) translation_2 : vec4<f32>,
    @location(4) right_3 : vec3<f32>,
    @location(5) up_2 : vec3<f32>,
    @location(6) forward_2 : vec3<f32>,
};

@vertex
fn projectFacing( _S52 : vertexInput_1) -> Surface_0
{
    var _S53 : Placement_0;
    _S53.translation_0 = _S52.translation_2;
    _S53.right_0 = _S52.right_3;
    _S53.up_0 = _S52.up_2;
    _S53.forward_0 = _S52.forward_2;
    var _S54 : vec4<f32> = _S52.paint_3;
    var _S55 : vec4<f32> = _S52.normal_5;
    var _S56 : vec4<f32> = _S52.point_5;
    var _S57 : Surface_0 = projectWorld_0(&(_S56), &(_S55), &(_S54), &(_S53));
    var s_3 : Surface_0 = _S57;
    var _S58 : vec3<f32> = s_3.point_2.xyz;
    var _S59 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S59 = water_0(s_3.point_2.w);
    }
    else
    {
        _S59 = false;
    }
    if(_S59)
    {
        s_3.clip_0 = vec4<f32>(_S58.x / 8.0f, - _S58.z / 8.0f, 0.5f - _S58.y * 0.125f, 1.0f);
        return s_3;
    }
    var lane_1 : u32 = laneAt_0(_S58);
    var local_1 : vec3<f32> = _S58 - frame_0.centers_0[lane_1].xyz;
    var _S60 : vec2<f32> = flankUV_0(local_1, lane_1);
    var _S61 : f32 = dot(local_1, frame_0.lateral_0.xyz);
    var _S62 : f32;
    if(lane_1 == u32(0))
    {
        _S62 = 1.0f;
    }
    else
    {
        _S62 = -1.0f;
    }
    s_3.clip_0 = vec4<f32>(2.0f * _S60.x - 1.0f, 1.0f - 2.0f * _S60.y, 0.5f - _S61 * _S62 * 0.25f, 1.0f);
    return s_3;
}

fn aggregateNoise_0( q_0 : vec2<f32>) -> f32
{
    var _S63 : vec2<i32> = vec2<i32>(floor(q_0));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S63.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S63.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var value_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var _S64 : vec2<f32> = smoothstep(vec2<f32>(0.0f), vec2<f32>(1.0f), fract(q_0));
    var _S65 : f32 = _S64.x;
    return mix(mix(value_0.x, value_0.y, _S65), mix(value_0.z, value_0.w, _S65), _S64.y) - 0.5f;
}

fn mineralSurface_0( p_5 : vec3<f32>,  footprint_0 : f32,  rock_0 : bool,  paint_4 : ptr<function, vec3<f32>>,  n_1 : ptr<function, vec3<f32>>,  rough_0 : ptr<function, f32>)
{
    var _S66 : f32 = p_5.x;
    var _S67 : f32 = p_5.y;
    var _S68 : f32 = p_5.z;
    var a_0 : vec2<f32> = vec2<f32>(_S66 + 0.37000000476837158f * _S67, _S68 - 0.8399999737739563f * _S67);
    var b_0 : vec2<f32> = vec2<f32>(_S67 - 0.27000001072883606f * _S66, _S66 + 0.67000001668930054f * _S68);
    var strata_0 : f32 = aggregateNoise_0(b_0 * vec2<f32>(3.2000000476837158f)) + 0.55000001192092896f * aggregateNoise_0(a_0 * vec2<f32>(8.0f));
    var uv_0 : vec2<f32> = a_0 * vec2<f32>(1.0f, 1.2300000190734863f) + vec2<f32>((strata_0 * 0.035000000149011612f));
    var grit_0 : vec2<f32> = vec2<f32>(aggregateNoise_0(uv_0 * vec2<f32>(81.0f)), aggregateNoise_0(b_0 * vec2<f32>(103.0f))) * vec2<f32>((1.0f - smoothstep(0.0030000000260770321f, 0.014000000432133675f, footprint_0)));
    var chips_0 : vec2<f32> = vec2<f32>(0.62999999523162842f) * (vec2<f32>(aggregateNoise_0(uv_0 * vec2<f32>(17.0f)), aggregateNoise_0(b_0 * vec2<f32>(23.0f))) * vec2<f32>((1.0f - smoothstep(0.014000000432133675f, 0.064999997615814209f, footprint_0)))) + vec2<f32>(0.75999999046325684f) * grit_0 + vec2<f32>(0.57999998331069946f) * (vec2<f32>(aggregateNoise_0(a_0 * vec2<f32>(326.0f)), aggregateNoise_0(b_0 * vec2<f32>(452.0f))) * vec2<f32>((1.0f - smoothstep(0.000699999975040555f, 0.0035000001080334187f, footprint_0))));
    var _S69 : f32 = chips_0.x;
    var _S70 : f32 = chips_0.y;
    var change_0 : vec3<f32> = vec3<f32>(_S69, _S70 - _S69 * 0.40000000596046448f, _S70);
    var seam_0 : f32 = (1.0f - smoothstep(0.019999999552965164f, 0.23999999463558197f, abs(sin((_S67 - 0.18999999761581421f * _S66 + 0.12999999523162842f * _S68) * 44.0f + strata_0 * 2.7999999523162842f + _S70 * 0.64999997615814209f)))) * (1.0f - smoothstep(0.0060000000521540642f, 0.039999999105930328f, footprint_0));
    if(rock_0)
    {
        change_0[i32(1)] = change_0[i32(1)] + 0.18999999761581421f * seam_0;
        var _S71 : vec3<f32> = (*paint_4) * vec3<f32>((1.0f - 0.37999999523162842f * seam_0));
        (*paint_4) = _S71;
        (*paint_4) = _S71 + vec3<f32>(0.18999999761581421f, 0.15999999642372131f, 0.11999999731779099f) * vec3<f32>(smoothstep(0.27000001072883606f, 0.55000001192092896f, strata_0 + grit_0.y * 0.36000001430511475f)) * vec3<f32>(saturate((*n_1).y + 0.30000001192092896f));
    }
    var _S72 : vec3<f32> = (*n_1);
    var _S73 : vec3<f32> = change_0 - (*n_1) * vec3<f32>(dot((*n_1), change_0));
    var _S74 : f32;
    if(rock_0)
    {
        _S74 = 0.55000001192092896f;
    }
    else
    {
        _S74 = 0.72000002861022949f;
    }
    (*n_1) = normalize(_S72 + _S73 * vec3<f32>(_S74));
    (*paint_4) = (*paint_4) * vec3<f32>(clamp(0.81999999284744263f + 0.38999998569488525f * strata_0 + 0.8399999737739563f * _S69 + 0.55000001192092896f * _S70, 0.18000000715255737f, 1.6799999475479126f));
    (*rough_0) = clamp((*rough_0) + 0.23000000417232513f * _S70, 0.51999998092651367f, 0.99000000953674316f);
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
        var _S75 : vec2<f32> = position_0 - vehicles_1[i_0].center_0.xz;
        var _S76 : RoadVehicle_std430_0 = vehicles_1[i_0];
        var _S77 : vec2<f32> = abs(vec2<f32>(dot(_S75, _S76.axle_0.xy), dot(_S75, vec2<f32>(- _S76.axle_0.y, _S76.axle_0.x)))) - _S76.axle_0.zw;
        var _S78 : vec2<f32> = max(_S77 - vec2<f32>(0.0f, 0.31999999284744263f), vec2<f32>(0.0f));
        var _S79 : vec2<f32> = _S77 * vec2<f32>(5.5f, 4.4000000953674316f);
        var sky_2 : f32 = sky_1 * (1.0f - 0.76999998092651367f * exp2(-7.0f * dot(_S78, _S78))) * (1.0f - 0.92000001668930054f * exp2(- dot(_S79, _S79)));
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
    var _S80 : f32 = u_1.x;
    return mix(mix(h_3.x, h_3.y, _S80), mix(h_3.z, h_3.w, _S80), u_1.y) - 0.5f;
}

fn visibility_0( p_6 : vec3<f32>,  n_2 : vec3<f32>) -> f32
{
    var _S81 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S82 : f32 = dot(n_2, frame_0.sun_0.xyz);
    var _S83 : bool;
    if(_S81)
    {
        _S83 = (_S82 < 0.0f);
    }
    else
    {
        _S83 = false;
    }
    var _S84 : vec3<f32>;
    if(_S83)
    {
        _S84 = - n_2;
    }
    else
    {
        _S84 = n_2;
    }
    var _S85 : Transform_std140_0 = frame_0.light_0;
    var _S86 : vec4<f32> = Transform_apply_0(&(_S85), vec4<f32>(p_6 + vec3<f32>(0.018999999389052391f) * _S84, 1.0f));
    var _S87 : vec2<f32> = _S86.xy;
    var _S88 : vec2<f32> = _S87 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S87)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S83 = true;
    }
    else
    {
        _S83 = ((_S86.z) <= 0.0f);
    }
    if(_S83)
    {
        _S83 = true;
    }
    else
    {
        _S83 = ((_S86.z) >= 1.0f);
    }
    if(_S83)
    {
        return 1.0f;
    }
    var _S89 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S81)
    {
        var _S90 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S91 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S84, _S90), - dot(_S84, _S91)) / vec2<f32>(dot(_S90, _S90), dot(_S91, _S91)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S82))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S89;
    }
    var _S92 : f32 = _S86.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S88), (_S92 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn normalVariance_0( n_3 : vec3<f32>,  scale_1 : f32,  limit_0 : f32) -> f32
{
    var _S93 : vec3<f32> = dpdx(n_3);
    var _S94 : vec3<f32> = dpdy(n_3);
    return min(limit_0, scale_1 * (dot(_S93, _S93) + dot(_S94, _S94)));
}

fn environmentClear_0( ray_0 : vec3<f32>,  roughness_0 : f32) -> vec3<f32>
{
    var _S95 : f32 = - abs(ray_0.y);
    var _S96 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S95 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S95 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S96 * _S96 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S96)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn seaSky_0( ray_1 : vec3<f32>,  rough_1 : f32,  clear_0 : vec3<f32>,  pixelHeight_0 : f32) -> vec3<f32>
{
    var _S97 : f32 = ray_1.y;
    if((_S97 <= 0.0099999997764825821f))
    {
        return clear_0;
    }
    var _S98 : f32 = _S97 + 0.14000000059604645f;
    var p_7 : vec2<f32> = ray_1.xz * vec2<f32>(2.7000000476837158f, 6.0f) / vec2<f32>(_S98);
    var _S99 : f32 = max(rough_1 * 0.02199999988079071f, pixelHeight_0) / _S98;
    var p_8 : vec2<f32> = p_7 + vec2<f32>(1.2999999523162842f) * vec2<f32>(aggregateNoise_0(p_7 * vec2<f32>(0.36000001430511475f)), aggregateNoise_0(p_7 * vec2<f32>(0.40999999642372131f) + vec2<f32>(39.0f)));
    if((rough_1 >= 0.47999998927116394f))
    {
        return mix(clear_0, vec3<f32>(0.18999999761581421f, 0.10199999809265137f, 0.15399999916553497f) + vec3<f32>(0.75999999046325684f, 0.31000000238418579f, 0.14000000059604645f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)), vec3<f32>((0.46000000834465027f * smoothstep(0.035000000149011612f, 0.31999999284744263f, _S97) * smoothstep(-0.36000001430511475f, 0.4699999988079071f, aggregateNoise_0(p_8)))));
    }
    var _S100 : vec2<f32> = vec2<f32>(2.2300000190734863f);
    var _S101 : vec2<f32> = vec2<f32>(31.0f);
    var density_0 : f32 = aggregateNoise_0(p_8) + 0.56999999284744263f * aggregateNoise_0(p_8 * _S100 + _S101);
    var _S102 : vec2<f32> = p_8 + frame_0.sun_0.xz * vec2<f32>(0.15999999642372131f);
    var edge_0 : f32 = aggregateNoise_0(_S102) + 0.56999999284744263f * aggregateNoise_0(_S102 * _S100 + _S101) - density_0;
    var q_2 : vec2<f32> = p_8 * vec2<f32>(4.4499998092651367f);
    var i_1 : i32 = i32(0);
    var weight_0 : f32 = 0.31000000238418579f;
    var footprint_1 : f32 = _S99;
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
        var _S103 : f32 = q_2.x;
        var _S104 : f32 = q_2.y;
        var _S105 : vec2<f32> = vec2<f32>(_S103 * 0.80000001192092896f - _S104 * 0.60000002384185791f, _S104 * 0.80000001192092896f + _S103 * 0.60000002384185791f) * vec2<f32>(2.119999885559082f);
        var footprint_2 : f32 = footprint_1 * 2.0f;
        var weight_1 : f32 = weight_0 * 0.51999998092651367f;
        var _S106 : i32 = i_1 + i32(1);
        q_2 = _S105;
        i_1 = _S106;
        weight_0 = weight_1;
        footprint_1 = footprint_2;
        density_1 = density_2;
    }
    var _S107 : f32 = rough_1 * 0.40000000596046448f;
    var _S108 : vec3<f32> = vec3<f32>(saturate(0.41999998688697815f - 1.7000000476837158f * edge_0 - 0.51999998092651367f * density_1));
    return mix(clear_0, mix(vec3<f32>(0.064999997615814209f, 0.048999998718500137f, 0.13400000333786011f), vec3<f32>(0.52999997138977051f, 0.2199999988079071f, 0.18000000715255737f), _S108) + vec3<f32>(1.7999999523162842f, 0.68000000715255737f, 0.25999999046325684f) * vec3<f32>(pow(saturate(dot(ray_1, frame_0.sun_0.xyz)), 5.0f)) * _S108, vec3<f32>((smoothstep(0.004999999888241291f, 0.18999999761581421f, _S97) * smoothstep(0.004999999888241291f - _S107, 0.36000001430511475f + _S107, density_1) * 0.82999998331069946f)));
}

fn submergedField_0( ray_2 : vec3<f32>) -> vec3<f32>
{
    var up_3 : f32 = 0.5f + 0.5f * ray_2.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_3 * up_3 * up_3)));
}

fn environment_0( ray_3 : vec3<f32>,  roughness_1 : f32,  pixelHeight_1 : f32) -> vec3<f32>
{
    var _S109 : vec3<f32> = environmentClear_0(ray_3, roughness_1);
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        return mix(vec3<f32>(0.045000001788139343f, 0.17000000178813934f, 0.43999999761581421f), vec3<f32>(0.68999999761581421f, 0.86000001430511475f, 1.0399999618530273f), vec3<f32>(exp(-4.5999999046325684f * abs(ray_3.y)))) + vec3<f32>(1.3500000238418579f, 1.0199999809265137f, 0.62000000476837158f) * vec3<f32>(pow(saturate(dot(ray_3, frame_0.sun_0.xyz)), 9.0f)) + vec3<f32>(0.14000000059604645f, 0.10000000149011612f, 0.059999998658895493f) * _S109;
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        return seaSky_0(ray_3, roughness_1, _S109, pixelHeight_1);
    }
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return submergedField_0(ray_3);
    }
    return _S109;
}

fn matter_0( s_4 : Surface_0,  n_4 : vec3<f32>,  v_0 : vec3<f32>,  l_0 : vec3<f32>,  shadow_0 : f32,  pixelHeight_2 : f32) -> vec3<f32>
{
    var _S110 : f32 = s_4.point_2.w;
    var _S111 : bool = (_S110 > 7.5f);
    var _S112 : f32;
    if(_S111)
    {
        _S112 = saturate(_S110 - 8.0f);
    }
    else
    {
        _S112 = 0.0f;
    }
    var _S113 : f32;
    if(_S111)
    {
        _S113 = 0.0f;
    }
    else
    {
        _S113 = saturate(_S110 - 6.0f);
    }
    var _S114 : f32 = saturate(s_4.paint_0.w);
    var _S115 : f32 = saturate(1.0f - _S113 - _S114 - _S112);
    var _S116 : f32 = s_4.normal_2.w;
    var _S117 : vec3<f32>;
    if(((abs(n_4.z)) < 0.99900001287460327f))
    {
        _S117 = vec3<f32>(0.0f, 0.0f, 1.0f);
    }
    else
    {
        _S117 = vec3<f32>(0.0f, 1.0f, 0.0f);
    }
    var _S118 : vec3<f32> = normalize(cross(n_4, _S117));
    var _S119 : vec3<f32> = cross(_S118, n_4);
    var _S120 : vec3<f32> = normalize(v_0 + l_0);
    var _S121 : f32 = dot(n_4, l_0);
    var _S122 : f32 = saturate(_S121);
    var _S123 : f32 = max(0.0010000000474974513f, dot(n_4, v_0));
    var _S124 : f32 = saturate(dot(n_4, _S120));
    var _S125 : vec2<f32> = mix(vec2<f32>((_S116 * _S116)) * mix(vec2<f32>(1.0f), vec2<f32>(0.51999998092651367f, 1.8500000238418579f), vec2<f32>(_S113)), vec2<f32>(0.054999999701976776f, 0.23000000417232513f) + vec2<f32>(_S116) * vec2<f32>(0.10000000149011612f, 0.31000000238418579f), vec2<f32>(_S112));
    var _S126 : vec2<f32> = sqrt(_S125 * _S125 + vec2<f32>(normalVariance_0(n_4, 0.079999998211860657f, 0.02500000037252903f)));
    var _S127 : f32 = dot(_S120, _S119);
    var _S128 : vec2<f32> = vec2<f32>(_S127, dot(_S120, _S118)) / _S126;
    var _S129 : f32 = max(0.0010000000474974513f, dot(_S128, _S128) + _S124 * _S124);
    var _S130 : f32 = 0.045000001788139343f + 0.95499998331069946f * pow(1.0f - saturate(dot(_S120, v_0)), 5.0f);
    var _S131 : vec3<f32> = s_4.paint_0.xyz;
    var _S132 : f32 = 1.0f - _S123;
    return vec3<f32>(shadow_0) * vec3<f32>(1.6499999761581421f, 1.3200000524520874f, 1.1499999761581421f) * (vec3<f32>((1.0f - _S130)) * _S131 * vec3<f32>(mix(_S122, max(0.0f, _S121 + 0.55000001192092896f) / 2.4024999141693115f, 0.74000000953674316f * _S115)) + vec3<f32>((_S122 * min(5.0f, 3.1400001049041748f * (1.0f / (3.1415929794311523f * _S126.x * _S126.y * _S129 * _S129) * _S130 * 0.5f / max(9.9999997473787516e-05f, _S123 * length(vec3<f32>(_S126 * vec2<f32>(dot(l_0, _S119), dot(l_0, _S118)), _S122)) + _S122 * length(vec3<f32>(_S126 * vec2<f32>(dot(v_0, _S119), dot(v_0, _S118)), _S123)))))))) + environment_0(reflect(- v_0, n_4), _S116, pixelHeight_2) * vec3<f32>((0.039999999105930328f + 0.95999997854232788f * pow(_S132, 5.0f))) * vec3<f32>((0.2199999988079071f + 0.77999997138977051f * _S114)) + sqrt(_S131) * vec3<f32>((0.059999998658895493f + 0.34000000357627869f * _S112 + 0.47999998927116394f * (max(_S112, _S113) * _S132 * _S132 * (1.0f - abs(_S127))) + 0.15999999642372131f * _S115 * (1.0f - _S122))) * vec3<f32>((0.44999998807907104f + 0.55000001192092896f * shadow_0)) + _S131 * vec3<f32>((0.15999999642372131f + 0.23999999463558197f * saturate(n_4.y)));
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S133 : Reflectance_0;
    _S133.f0_0 = f0_1;
    _S133.diffuse_0 = diffuse_1;
    return _S133;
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

fn skyline_0( ray_4 : vec3<f32>,  blur_0 : f32,  pixelHeight_3 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_4, blur_0, pixelHeight_3);
    var _S134 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S134 = true;
    }
    else
    {
        _S134 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S134)
    {
        _S134 = true;
    }
    else
    {
        _S134 = ((ray_4.y) > 0.31999999284744263f);
    }
    if(_S134)
    {
        _S134 = true;
    }
    else
    {
        _S134 = ((ray_4.y) < -0.090000003576278687f);
    }
    if(_S134)
    {
        return color_0;
    }
    var _S135 : f32 = atan2(ray_4.x, ray_4.z);
    var _S136 : f32 = exp(-4.0f * length(ray_4 - frame_0.sun_0.xyz));
    var _S137 : f32 = pixelHeight_3 + 0.18000000715255737f * blur_0;
    var _S138 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S135 + 0.64999997615814209f * sin(8.0f * _S135))) + 0.028000000864267349f * abs(sin(17.0f * _S135))) - 0.017999999225139618f * abs(sin(69.0f * _S135 + 0.89999997615814209f * sin(31.0f * _S135))) - 0.008999999612569809f * abs(sin(180.0f * _S135 + 1.3999999761581421f * sin(113.0f * _S135)));
    var _S139 : f32 = ray_4.y;
    var _S140 : f32 = max(0.0f, _S138 - _S139);
    var _S141 : f32 = 31.0f * _S139;
    var _S142 : f32 = _S135 + _S140 * (0.37999999523162842f * sin(9.0f * _S135) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S135 + _S141);
    const _S143 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S144 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S145 : f32 = 0.31999999284744263f * _S136;
    var _S146 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S139);
    var _S147 : f32 = _S135 + 1.7359999418258667f;
    var _S148 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S147 + 0.64999997615814209f * sin(8.0f * _S147))) + 0.028000000864267349f * abs(sin(17.0f * _S147))) - 0.017999999225139618f * abs(sin(69.0f * _S147 + 0.89999997615814209f * sin(31.0f * _S147))) - 0.008999999612569809f * abs(sin(180.0f * _S147 + 1.3999999761581421f * sin(113.0f * _S147)));
    var _S149 : f32 = max(0.0f, _S148 - _S139);
    var _S150 : f32 = _S147 + _S149 * (0.37999999523162842f * sin(9.0f * _S147) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S147 + _S141);
    return mix(mix(color_0, mix(_S143, _S144, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S142 + 0.64999997615814209f * sin(83.0f * _S142)) + 0.49000000953674316f * sin(138.0f * _S142 - 62.0f * _S140) + 0.20999999344348907f * sin(351.0f * _S142 + 93.0f * _S140)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S145 + 1.9500000476837158f * _S140)) * (1.0f - smoothstep(_S138 - _S137, _S138 + _S137, _S139)) * _S146))), mix(_S143, _S144, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S150 + 0.64999997615814209f * sin(83.0f * _S150)) + 0.49000000953674316f * sin(138.0f * _S150 - 62.0f * _S149) + 0.20999999344348907f * sin(351.0f * _S150 + 93.0f * _S149)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S145 + 1.9500000476837158f * _S149)) * (1.0f - smoothstep(_S148 - _S137, _S148 + _S137, _S139)) * _S146)));
}

fn localLighting_0( p_9 : vec3<f32>,  n_5 : vec3<f32>,  r_0 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_1 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S151 : vec3<f32> = vec3<f32>(0.0f);
    var i_2 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S151;
    loop
    {
        if((i_2 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S152 : StripLight_std430_0 = strips_1[i_2];
        var _S153 : bool;
        if(generalOnly_0)
        {
            _S153 = (_S152.radiance_0.w) == 0.0f;
        }
        else
        {
            _S153 = false;
        }
        if(_S153)
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S154 : vec3<f32> = _S152.center_1.xyz - p_9;
        var _S155 : f32 = dot(_S154, _S154);
        var _S156 : f32 = max(_S155, 0.0099999997764825821f);
        var _S157 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S156);
        if((_S157 <= 0.0f))
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        if((_S152.radiance_0.w) == 2.0f)
        {
            var _S158 : vec3<f32> = _S154 * vec3<f32>(inverseSqrt(max(_S155, 1.00000001335143196e-10f)));
            var _S159 : f32 = _S152.across_0.w;
            var _S160 : f32 = _S159 * _S159;
            var _S161 : f32 = max(max(_S155, _S160), 9.99999993922529029e-09f);
            var _S162 : f32 = blur_1 * blur_1 + _S160 / _S161;
            var _S163 : f32 = _S162 + (1.0f - saturate(dot(r_0, _S158)));
            sum_0 = sum_0 + _S152.radiance_0.xyz * vec3<f32>((_S157 * saturate(dot(n_5, _S158)) * 0.31830999255180359f / _S161)) * (albedo_0 + vec3<f32>((0.5f * fresnel_0 * (_S162 / (_S163 * _S163)))));
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S164 : f32 = _S154.y;
        if((_S164 <= 0.0f))
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S165 : f32 = _S152.center_1.w;
        var _S166 : f32 = _S152.across_0.w;
        var _S167 : vec2<f32> = vec2<f32>(_S165, _S166);
        var light_3 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_5, _S154) * _S164 / _S156) * (4.0f * _S165 * _S166 / _S156) * 0.31830999255180359f));
        var _S168 : f32 = r_0.y;
        var light_4 : vec3<f32>;
        if((_S168 > 0.10000000149011612f))
        {
            var _S169 : f32 = _S164 / _S168;
            var _S170 : vec3<f32> = r_0 * vec3<f32>(_S169) - _S154;
            var _S171 : vec3<f32> = _S152.across_0.xyz;
            var _S172 : vec2<f32> = vec2<f32>(dot(_S170, _S171), dot(_S170, cross(_S171, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S173 : f32 = max(0.035000000149011612f, _S169 * blur_1);
            var _S174 : vec2<f32> = vec2<f32>(- _S173);
            var _S175 : vec2<f32> = vec2<f32>(_S173);
            var _S176 : vec2<f32> = smoothstep(_S174, _S175, _S172 + _S167) - smoothstep(_S174, _S175, _S172 - _S167);
            light_4 = light_3 + vec3<f32>((fresnel_0 * _S176.x * _S176.y));
        }
        else
        {
            light_4 = light_3;
        }
        sum_0 = sum_0 + light_4 * _S152.radiance_0.xyz * vec3<f32>(_S157);
        i_2 = i_2 + u32(1);
    }
    return sum_0;
}

fn shadeMaterial_0( s_5 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>,  pixelHeight_4 : f32) -> vec3<f32>
{
    var _S177 : vec3<f32> = s_5.point_2.xyz;
    var _S178 : vec3<f32> = eye_1 - _S177;
    var _S179 : vec3<f32> = normalize(_S178);
    var _S180 : vec3<f32> = frame_0.sun_0.xyz;
    var _S181 : vec3<f32> = normalize(s_5.normal_2.xyz);
    var n_6 : vec3<f32> = _S181;
    if(((dot(_S181, _S179)) < 0.0f))
    {
        n_6 = - n_6;
    }
    var _S182 : f32 = s_5.point_2.w;
    var _S183 : f32 = s_5.normal_2.w;
    var rough_2 : f32 = clamp(_S183, 0.11999999731779099f, 1.0f);
    var paint_5 : vec3<f32> = s_5.paint_0.xyz;
    var _S184 : f32 = 1.0f - s_5.transfer_0.w;
    if(((abs(_S182 - 24.5f)) < 0.75f))
    {
        mineralSurface_0(_S177, pixelHeight_4 / max(9.9999997473787516e-06f, s_5.clip_0.w * max(0.15000000596046448f, dot(n_6, _S179))), (_S182 > 24.5f), &(paint_5), &(n_6), &(rough_2));
    }
    var _S185 : bool;
    if(((abs(_S182 + 4.5f)) < 0.75f))
    {
        _S185 = ((abs(s_5.station_1.x)) < 4.5f);
    }
    else
    {
        _S185 = false;
    }
    var _S186 : vec2<f32>;
    var access_0 : f32;
    var grit_1 : f32;
    if(_S185)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S186 = _S177.xz;
            }
            else
            {
                _S186 = s_5.station_1;
            }
            access_0 = roadSky_0(_S186);
        }
        else
        {
            access_0 = _S184;
        }
        var _S187 : f32 = s_5.station_1.x;
        var _S188 : vec2<f32> = vec2<f32>(_S187, s_5.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S189 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S189 < 0.02199999988079071f))
        {
            grit_1 = aggregateNoise_0(_S188 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S189));
        }
        else
        {
            grit_1 = 0.0f;
        }
        var _S190 : f32 = abs(_S187);
        var _S191 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S190 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S192 : f32 = grit_1 + 0.62000000476837158f * aggregateNoise_0(_S188 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S188 * vec2<f32>(5.0f, 2.0f));
        var _S193 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_2) * (1.0f - smoothstep(4.0f, 4.5f, _S190));
        paint_5 = paint_5 * vec3<f32>((1.0f + _S193 * (0.47999998927116394f * _S192 - 0.14000000059604645f * _S191)));
        rough_2 = clamp(rough_2 + _S193 * (0.25f * _S192 - 0.20999999344348907f * _S191), 0.11999999731779099f, 1.0f);
    }
    else
    {
        access_0 = _S184;
    }
    if(((abs(_S182 + 4.0f)) < 0.5f))
    {
        _S185 = ((abs(s_5.station_1.x)) > 4.5f);
    }
    else
    {
        _S185 = false;
    }
    if(_S185)
    {
        var z_1 : f32 = s_5.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_5.station_1.x);
        var _S194 : f32 = _S177.y;
        var layer_0 : f32 = _S194 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_1 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_1 - 2.0f * across_1);
        var uv_1 : vec2<f32> = vec2<f32>(z_1 + 0.40000000596046448f * across_1, _S194 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_1 * vec2<f32>(4.3000001907348633f));
        var phase_0 : f32 = layer_0 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S178));
        var shelf_0 : f32 = sin(phase_0 + 0.34000000357627869f * sin(phase_0 * 2.0f));
        var seam_1 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_1 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_0 * 3.7000000476837158f + sin(5.0f * z_1)) * detail_1;
        var exposed_0 : f32 = smoothstep(4.5f, 6.1875f, across_1) * (1.0f - saturate(s_5.paint_0.w * 2.0f));
        var _S195 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S196 : f32 = _S195 * _S183;
        var _S197 : f32 = 1.0f - 0.88999998569488525f * _S196;
        var _S198 : f32 = aggregateNoise_0(uv_1 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S199 : f32 = 0.37999999523162842f * _S198;
        var _S200 : vec3<f32> = vec3<f32>(exposed_0);
        paint_5 = mix(paint_5, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_0 * 5.0f + _S198 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * n_6.y + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S199))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, n_6.y + _S199 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S196) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S194 + 1.6000000238418579f * _S198)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_1)), _S200);
        rough_2 = mix(mix(rough_2, 0.72000002861022949f, _S195), 0.62000000476837158f + 0.20000000298023224f * seam_1 + 0.2800000011920929f * chip_0, exposed_0);
        n_6 = normalize(n_6 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_6 * vec3<f32>(n_6.y)) * _S200 * vec3<f32>((0.12999999523162842f * cos(phase_0) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        access_0 = _S197;
    }
    var _S201 : f32 = visibility_0(_S177, n_6);
    if((_S182 > 5.5f))
    {
        _S185 = (_S182 < 9.5f);
    }
    else
    {
        _S185 = false;
    }
    if(_S185)
    {
        return matter_0(s_5, n_6, _S179, _S180, _S201, pixelHeight_4);
    }
    if(((abs(_S182 - 23.0f)) < 0.5f))
    {
        return paint_5 * (vec3<f32>(s_5.paint_0.w) * frame_0.skyLight_0.xyz + vec3<f32>((_S201 * saturate(dot(n_6, _S180)))) * frame_0.directLight_0.xyz);
    }
    var _S202 : bool = ((abs(_S182 - 20.0f)) < 0.5f);
    var _S203 : bool = ((abs(_S182 - 21.0f)) < 0.5f);
    if(_S202)
    {
        _S185 = ((s_5.paint_0.w) < -0.5f);
    }
    else
    {
        _S185 = false;
    }
    var _S204 : f32 = s_5.paint_0.w;
    var _S205 : i32;
    if((_S204 < -1.5f))
    {
        _S205 = i32(1);
    }
    else
    {
        _S205 = i32(0);
    }
    var _S206 : vec4<f32>;
    if(_S185)
    {
        _S206 = frame_0.surface_0[_S205];
    }
    else
    {
        _S206 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S185)
    {
        _S186 = frame_0.detail_0[_S205].xy;
    }
    else
    {
        _S186 = vec2<f32>(0.0f, 1.0f);
    }
    if(((abs(_S182 - 3.0f)) < 0.5f))
    {
        grit_1 = 0.81999999284744263f;
    }
    else
    {
        if(_S202)
        {
            grit_1 = _S206.y;
        }
        else
        {
            grit_1 = 0.0f;
        }
    }
    var _S207 : bool = ((abs(_S182 - 2.0f)) < 0.5f);
    var _S208 : bool = ((abs(_S182 - 28.0f)) < 0.5f);
    var _S209 : bool;
    if(((abs(_S182 - 26.0f)) < 0.5f))
    {
        _S209 = true;
    }
    else
    {
        _S209 = _S208;
    }
    var _S210 : f32;
    if(_S209)
    {
        _S210 = 0.5f + 0.5f * n_6.y;
    }
    else
    {
        _S210 = saturate(n_6.y * 0.68999999761581421f + 0.31000000238418579f);
    }
    var _S211 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S201)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(_S210));
    var _S212 : f32 = saturate(dot(n_6, _S180));
    var _S213 : f32 = saturate(dot(n_6, _S179));
    var _S214 : vec3<f32> = normalize(_S179 + _S180);
    var _S215 : bool;
    if(_S202)
    {
        var _S216 : f32 = _S213 * _S213;
        paint_5 = paint_5 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S216)) + vec3<f32>((0.041999999433755875f * (1.0f - _S216))) * sqrt(paint_5);
        rough_2 = max(rough_2, 0.31999999284744263f);
        var _S217 : f32 = smoothstep(470.0f, 1800.0f, _S213 * s_5.clip_0.w / max(pixelHeight_4, 9.9999997473787516e-06f));
        if(_S185)
        {
            rough_2 = _S206.x;
        }
        var _S218 : f32 = _S206.w;
        if((_S218 > 0.0f))
        {
            var _S219 : f32 = s_5.station_1.x;
            var _S220 : f32 = _S219 + 0.023000000044703484f * sin(s_5.station_1.y * 5.0f + _S219 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_5.station_1 * vec2<f32>(6.0f));
            paint_5 = paint_5 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S220 + 2.0f * sin(37.0f * _S220))) + _S217 * 0.47999998927116394f * aggregateNoise_0(s_5.station_1 * vec2<f32>(390.0f, 14.0f)), _S218));
        }
        var _S221 : f32 = _S186.x;
        if((_S221 > 0.0f))
        {
            paint_5 = mix(paint_5, paint_5.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S213) * 0.86000001430511475f * _S221)));
        }
        if((_S217 > 0.0f))
        {
            _S215 = ((_S186.y) > 0.0f);
        }
        else
        {
            _S215 = false;
        }
        if(_S215)
        {
            var _S222 : f32 = aggregateNoise_0(s_5.station_1 * vec2<f32>(485.0f));
            var _S223 : f32 = aggregateNoise_0(s_5.station_1 * vec2<f32>(-297.0f, 321.0f));
            var _S224 : f32 = _S217 * _S186.y;
            paint_5 = paint_5 * vec3<f32>((1.0f + _S224 * (0.41999998688697815f * _S222 + 0.18999999761581421f * _S223)));
            rough_2 = clamp(rough_2 + _S224 * (0.11999999731779099f * _S223 - 0.079999998211860657f * _S222), 0.11999999731779099f, 1.0f);
        }
    }
    var _S225 : f32 = saturate(dot(n_6, _S214));
    var _S226 : f32 = rough_2 * rough_2;
    var _S227 : f32 = _S226 * _S226;
    var _S228 : f32 = _S225 * _S225;
    var _S229 : f32 = 1.0f - _S228 * (1.0f - _S227);
    var _S230 : f32 = (rough_2 + 1.0f) * (rough_2 + 1.0f) * 0.125f;
    var _S231 : f32 = _S227 / (_S229 * _S229 * 4.0f * mix(_S212, 1.0f, _S230) * mix(_S213, 1.0f, _S230));
    var _S232 : Reflectance_0 = metallicWorkflow_0(paint_5, grit_1);
    var _S233 : vec3<f32> = reflectedRay_0(_S232, saturate(dot(_S214, _S179)));
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S215 = ((abs(_S182 - 24.0f)) < 0.5f);
    }
    else
    {
        _S215 = false;
    }
    var _S234 : vec3<f32> = _S232.diffuse_0 * _S211 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_5.transfer_0.xyz);
    var _S235 : vec3<f32> = paint_5;
    if(_S185)
    {
        _S185 = true;
    }
    else
    {
        _S185 = _S215;
    }
    if(_S185)
    {
        _S185 = true;
    }
    else
    {
        _S185 = _S208;
    }
    if(_S185)
    {
        grit_1 = 0.0f;
    }
    else
    {
        grit_1 = _S204;
    }
    var color_1 : vec3<f32> = _S234 + _S235 * vec3<f32>(grit_1);
    if(_S215)
    {
        grit_1 = clamp(1.0f + 4.0f * _S204, 0.15000000596046448f, 4.0f);
    }
    else
    {
        grit_1 = 1.0f;
    }
    var _S236 : vec3<f32> = vec3<f32>(_S201);
    var _S237 : vec3<f32> = vec3<f32>(1.0f) - _S233;
    var color_2 : vec3<f32> = color_1 + frame_0.directLight_0.xyz * _S236 * vec3<f32>(_S212) * vec3<f32>(grit_1) * (_S237 * _S232.diffuse_0 + _S233 * vec3<f32>(min(_S231, 80.0f)));
    var color_3 : vec3<f32>;
    if(_S209)
    {
        color_3 = color_2 + frame_0.directLight_0.xyz * _S236 * vec3<f32>((max(0.0f, dot(n_6, _S180) + 0.34999999403953552f) / 1.8225001096725464f - _S212)) * _S237 * _S232.diffuse_0;
    }
    else
    {
        color_3 = color_2;
    }
    if(_S208)
    {
        color_3 = color_3 + paint_5 * vec3<f32>(0.31999999284744263f, 0.40999999642372131f, 0.15999999642372131f) * (vec3<f32>((0.34000000357627869f * access_0)) * frame_0.skyLight_0.xyz * vec3<f32>((1.0f - _S210)) + _S236 * frame_0.directLight_0.xyz * vec3<f32>(saturate(- dot(n_6, _S180))));
    }
    var _S238 : vec3<f32> = reflect(- _S179, n_6);
    var _S239 : vec3<f32> = normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f));
    var _S240 : f32 = saturate(dot(_S238, _S239));
    var _S241 : vec3<f32> = bounce_0.xyz;
    var _S242 : vec3<f32> = vec3<f32>(bounce_0.w);
    var _S243 : vec3<f32> = vec3<f32>(access_0) * mix(environment_0(_S238, rough_2, pixelHeight_4) + frame_0.rimLight_0.xyz * vec3<f32>(pow(_S240, 10.0f)), _S241, _S242) * reflectedRay_0(_S232, _S213) * vec3<f32>((1.0f - 0.87999999523162842f * rough_2));
    if(_S208)
    {
        grit_1 = 0.11999999731779099f;
    }
    else
    {
        grit_1 = 1.0f;
    }
    var color_4 : vec3<f32> = color_3 + _S243 * vec3<f32>(grit_1);
    if(_S202)
    {
        _S185 = ((_S206.z) > 0.0f);
    }
    else
    {
        _S185 = false;
    }
    if(_S185)
    {
        _S185 = true;
    }
    else
    {
        _S185 = _S203;
    }
    if(_S185)
    {
        var _S244 : f32 = pow(1.0f - _S213, 5.0f);
        var _S245 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S244;
        var _S246 : vec3<f32> = mix(skyline_0(_S238, 0.11999999731779099f, pixelHeight_4), _S241, _S242);
        if(_S203)
        {
            grit_1 = 0.18999999761581421f + 0.81000000238418579f * _S244;
        }
        else
        {
            grit_1 = _S245;
        }
        var _S247 : vec3<f32> = n_6;
        if(_S203)
        {
            color_3 = vec3<f32>(0.0f);
        }
        else
        {
            color_3 = _S232.diffuse_0;
        }
        if(_S203)
        {
            _S210 = 0.023000000044703484f;
        }
        else
        {
            _S210 = 0.046999998390674591f;
        }
        var _S248 : vec3<f32> = localLighting_0(_S177, _S247, _S238, color_3, grit_1, _S210, false);
        var _S249 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S228 * 0.99984002113342285f, 2.0f));
        if(_S203)
        {
            color_3 = paint_5 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            color_3 = color_4;
        }
        var _S250 : vec3<f32> = color_3 * vec3<f32>((1.0f - _S245)) + _S246 * vec3<f32>(grit_1) * vec3<f32>(access_0) + _S248 + vec3<f32>((_S201 * _S212 * min(_S249, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S251 : f32 = _S206.z;
        if(_S251 == 1.0f)
        {
            color_3 = _S250;
        }
        else
        {
            color_3 = mix(color_3, _S250, vec3<f32>(_S251));
        }
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            color_3 = color_4 + localLighting_0(_S177, n_6, _S238, _S232.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_2 * 0.23000000417232513f), true);
        }
        else
        {
            color_3 = color_4;
        }
    }
    if(((abs(_S182 - 27.0f)) < 0.5f))
    {
        var _S252 : vec3<f32> = normalize(cross(_S239, vec3<f32>(0.0f, 1.0f, 0.0f)));
        var _S253 : vec2<f32> = vec2<f32>(dot(_S238, _S252), dot(_S238, cross(_S252, _S239))) / (vec2<f32>(0.097999997437000275f, 0.061000000685453415f) + vec2<f32>((rough_2 * rough_2 * 0.31000000238418579f)));
        color_3 = color_3 + vec3<f32>((access_0 * (_S240 * exp(- dot(_S253, _S253))))) * (frame_0.skyLight_0.xyz + vec3<f32>(0.25f) * frame_0.rimLight_0.xyz) * vec3<f32>((1.0f - rough_2));
    }
    if(_S207)
    {
        color_3 = vec3<f32>(0.37999999523162842f) * color_3 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S213, 3.0f)));
    }
    return color_3;
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) point_6 : vec4<f32>,
    @location(1) normal_6 : vec4<f32>,
    @location(2) paint_6 : vec4<f32>,
    @location(3) station_2 : vec2<f32>,
    @location(4) transfer_1 : vec4<f32>,
};

@fragment
fn captureFacing( _S254 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S255 : Surface_0 = Surface_0( clip_1, _S254.point_6, _S254.normal_6, _S254.paint_6, _S254.station_2, _S254.transfer_1 );
    var _S256 : vec3<f32> = _S254.point_6.xyz;
    var lane_2 : u32 = laneAt_0(_S256);
    var _S257 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S257 = water_0(_S254.point_6.w);
    }
    else
    {
        _S257 = false;
    }
    if(_S257)
    {
        var _S258 : pixelOutput_0 = pixelOutput_0( vec4<f32>(normalize(_S254.normal_6.xyz).xz, _S256.y, _S254.paint_6.w) );
        return _S258;
    }
    var _S259 : vec3<f32> = frame_0.lateral_0.xyz;
    var _S260 : f32;
    if(lane_2 == u32(0))
    {
        _S260 = 1.0f;
    }
    else
    {
        _S260 = -1.0f;
    }
    var toward_0 : vec3<f32> = _S259 * vec3<f32>(_S260);
    var _S261 : pixelOutput_0 = pixelOutput_0( vec4<f32>(shadeMaterial_0(_S255, _S256 + toward_0 * vec3<f32>(4.0f), vec4<f32>(0.0f), 0.0015625000232830644f), 2.0f + dot(toward_0, _S256 - frame_0.centers_0[lane_2].xyz)) );
    return _S261;
}

fn waterline_0() -> f32
{
    return frame_0.waterPlane_0.x;
}

struct vertexInput_2
{
    @location(0) point_7 : vec4<f32>,
    @location(1) normal_7 : vec4<f32>,
    @location(2) paint_7 : vec4<f32>,
    @location(3) translation_3 : vec4<f32>,
    @location(4) right_4 : vec3<f32>,
    @location(5) up_4 : vec3<f32>,
    @location(6) forward_3 : vec3<f32>,
};

@vertex
fn projectMirror( _S262 : vertexInput_2) -> Surface_0
{
    var _S263 : Placement_0;
    _S263.translation_0 = _S262.translation_3;
    _S263.right_0 = _S262.right_4;
    _S263.up_0 = _S262.up_4;
    _S263.forward_0 = _S262.forward_3;
    var _S264 : vec4<f32> = _S262.paint_7;
    var _S265 : vec4<f32> = _S262.normal_7;
    var _S266 : vec4<f32> = _S262.point_7;
    var _S267 : Surface_0 = projectWorld_0(&(_S266), &(_S265), &(_S264), &(_S263));
    var s_6 : Surface_0 = _S267;
    var _S268 : Transform_std140_0 = frame_0.camera_0;
    var _S269 : vec4<f32> = Transform_apply_0(&(_S268), vec4<f32>(s_6.point_2.x, 2.0f * waterline_0() - s_6.point_2.y, s_6.point_2.z, 1.0f));
    s_6.clip_0 = _S269;
    if(water_0(s_6.point_2.w))
    {
        s_6.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_6;
}

fn captured_0( uv_2 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S270 : vec2<f32> = uv_2;
    _S270[i32(1)] = clamp(uv_2.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S270), (0.0f)));
}

fn wakeBounce_0( p_10 : vec3<f32>,  ray_5 : vec3<f32>,  rough_3 : f32) -> vec4<f32>
{
    var _S271 : f32 = ray_5.y;
    if((_S271 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S272 : f32 = - _S271;
    var _S273 : f32 = max(0.035000000149011612f, _S272);
    var _S274 : f32 = p_10.y;
    var t_2 : f32 = max(0.0f, _S274) / _S273;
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
        var _S275 : f32 = mix(t_2, max(0.0f, _S274 - captured_0(vec2<f32>(0.5f) + (p_10.xz + ray_5.xz * vec2<f32>(t_2)) / vec2<f32>(16.0f), 0.5f).z) / _S273, 0.67000001668930054f);
        var _S276 : i32 = i_3 + i32(1);
        t_2 = _S275;
        i_3 = _S276;
    }
    var q_3 : vec2<f32> = p_10.xz + ray_5.xz * vec2<f32>(t_2);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S272) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_3.x), abs(q_3.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_3 : vec2<f32> = vec2<f32>(0.5f) + q_3 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_2 * rough_3 * rough_3 * 0.017999999225139618f), 0.0f);
    var _S277 : vec2<f32> = w_1.yx;
    var water_1 : vec4<f32> = (captured_0(uv_3, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_3 + w_1, 0.5f) + captured_0(uv_3 - w_1, 0.5f)) + (captured_0(uv_3 + _S277, 0.5f) + captured_0(uv_3 - _S277, 0.5f))) * vec4<f32>(0.125f);
    var _S278 : vec2<f32> = water_1.xy;
    var n_7 : vec3<f32> = vec3<f32>(water_1.x, sqrt(saturate(1.0f - dot(_S278, _S278))), water_1.y);
    var r_1 : vec3<f32> = reflect(ray_5, n_7);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_1, rough_3, frame_0.motion_0.w), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_7, ray_5)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_1, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_1.w * 1.4199999570846558f))), mask_0);
}

fn otherVehicle_0( p_11 : vec3<f32>,  ray_6 : vec3<f32>,  rough_4 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_11);
    var _S279 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S279 * vec3<f32>(farDepth_0);
    var cosine_1 : f32 = - dot(inward_0, ray_6);
    if((cosine_1 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_11 - frame_0.centers_0[target_0].xyz;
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
    var _S280 : f32 = distance_0 - farDepth_0;
    var _S281 : vec3<f32> = step_0 * vec3<f32>(_S280);
    var _S282 : vec2<f32> = flankUV_0(offset_1 + _S281, target_0);
    var transmission_0 : f32;
    var j_0 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S283 : vec3<f32> = p_11 + _S281;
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
            var point_8 : vec3<f32> = mix(p_11, _S283, vec3<f32>((f32(j_0) * 0.25f)));
            var _S284 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_8.y - captured_0(vec2<f32>(0.5f) + point_8.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S285 : i32 = j_0 + i32(1);
            transmission_0 = _S284;
            j_0 = _S285;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S286 : f32 = clamp(0.026000000536441803f * rough_4 * rough_4 * _S280 / cosine_1, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S287 : vec4<f32> = vec4<f32>(0.0f);
    j_0 = i32(-1);
    var sum_1 : vec4<f32> = _S287;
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
            var tap_0 : vec4<f32> = captured_0(_S282 + vec2<f32>(f32(j_0), f32(k_1)) * vec2<f32>(_S286), 0.0f);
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
    var _S288 : f32 = sum_1.w;
    return vec4<f32>(sum_1.xyz / vec3<f32>(max(1.0f, _S288)), transmission_0 * _S288 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_1));
}

fn solid_0( s_7 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S289 : f32 = s_7.point_2.w;
    if(((abs(_S289 - 30.0f)) < 0.5f))
    {
        return (textureSampleLevel((displayMap_0), (facingFilter_0), (s_7.paint_0.xy), (0.0f))).xyz;
    }
    var _S290 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        if(((abs(_S289 - 3.0f)) < 0.5f))
        {
            _S290 = true;
        }
        else
        {
            if((_S289 > 19.5f))
            {
                _S290 = (_S289 < 21.5f);
            }
            else
            {
                _S290 = false;
            }
        }
    }
    else
    {
        _S290 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S290)
    {
        var _S291 : vec3<f32> = s_7.point_2.xyz;
        var _S292 : vec3<f32> = reflect(normalize(_S291 - eye_2), normalize(s_7.normal_2.xyz));
        var _S293 : f32 = s_7.normal_2.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S291, _S292, _S293);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S291, _S292, _S293);
            var coverage_0 : f32 = hull_0.w * frame_0.centers_0[i32(0)].w;
            var remaining_0 : f32 = bounce_2.w * (1.0f - coverage_0);
            var opacity_0 : f32 = coverage_0 + remaining_0;
            bounce_1 = vec4<f32>((hull_0.xyz * vec3<f32>(coverage_0) + bounce_2.xyz * vec3<f32>(remaining_0)) / vec3<f32>(max(opacity_0, 9.9999997473787516e-06f)), opacity_0);
        }
        else
        {
            bounce_1 = bounce_2;
        }
        return shadeMaterial_0(s_7, eye_2, bounce_1, frame_0.motion_0.w);
    }
    var _S294 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S290 = (_S289 > 19.5f);
    }
    else
    {
        _S290 = false;
    }
    if(_S290)
    {
        _S290 = (_S289 < 21.5f);
    }
    else
    {
        _S290 = false;
    }
    if(_S290)
    {
        var _S295 : vec3<f32> = s_7.point_2.xyz;
        bounce_1 = otherVehicle_0(_S295, reflect(normalize(_S295 - eye_2), normalize(s_7.normal_2.xyz)), s_7.normal_2.w);
    }
    else
    {
        bounce_1 = _S294;
    }
    return shadeMaterial_0(s_7, eye_2, bounce_1, frame_0.motion_0.w);
}

fn downwelling_1( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn atmosphere_0( ray_7 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_7, 0.0f, frame_0.motion_0.w);
}

fn mist_0( color_5 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return color_5 * downwelling_1(frame_0.eye_0.y - delta_0.y, frame_0.downwelling_0);
    }
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        var _S296 : f32 = length(delta_0);
        return mix(atmosphere_0(- normalize(delta_0)), color_5, exp(vec3<f32>(- _S296) * vec3<f32>(0.012000000104308128f, 0.008999999612569809f, 0.0060000000521540642f) * vec3<f32>((1.0f - exp(-0.045000001788139343f * _S296)))));
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_5, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) point_9 : vec4<f32>,
    @location(1) normal_8 : vec4<f32>,
    @location(2) paint_8 : vec4<f32>,
    @location(3) station_3 : vec2<f32>,
    @location(4) transfer_2 : vec4<f32>,
};

@fragment
fn mirrored( _S297 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S298 : Surface_0 = Surface_0( clip_2, _S297.point_9, _S297.normal_8, _S297.paint_8, _S297.station_3, _S297.transfer_2 );
    var _S299 : f32 = waterline_0();
    if(((_S297.point_9.y) < _S299))
    {
        discard;
    }
    var _S300 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f) + vec3<f32>(0.0f, 2.0f * _S299, 0.0f);
    var _S301 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mist_0(solid_0(_S298, _S300), _S300 - _S297.point_9.xyz), 1.0f) );
    return _S301;
}

fn beam_0( ray_8 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S302 : vec3<f32> = frame_0.sun_0.xyz;
    var _S303 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S304 : vec3<f32> = _S303 - _S302 * vec3<f32>(dot(_S303, _S302));
    var _S305 : vec3<f32> = ray_8 - _S302 * vec3<f32>(dot(ray_8, _S302));
    var _S306 : f32 = max(dot(_S305, _S305), 9.9999997473787516e-06f);
    var _S307 : f32 = - dot(_S304, _S305) / _S306;
    var _S308 : vec3<f32> = _S304 + vec3<f32>(_S307) * _S305;
    var _S309 : f32 = frame_0.shaft_0.w;
    var _S310 : f32 = _S309 * _S309;
    var _S311 : f32 = sqrt(max(0.0f, _S310 - dot(_S308, _S308)) / _S306);
    var _S312 : f32 = max(0.0f, _S307 - _S311);
    var _S313 : f32 = (min(end_0, _S307 + _S311) - _S312) / 12.0f;
    if((_S313 <= 0.0f))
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
        var _S314 : vec3<f32> = _S303 + vec3<f32>((_S312 + (f32(j_1) + 0.5f) * _S313)) * ray_8;
        var _S315 : f32 = dot(_S314, _S302);
        var _S316 : vec3<f32> = _S314 - _S302 * vec3<f32>(_S315);
        var _S317 : Transform_std140_0 = frame_0.light_0;
        var _S318 : vec4<f32> = Transform_apply_0(&(_S317), vec4<f32>(_S314 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S318.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S318.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S316, _S316) / _S310) * smoothstep(-1.0f, 1.0f, _S315) * (1.0f - smoothstep(7.0f, 10.0f, _S315));
        j_1 = j_1 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S313) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_1 : vec3<f32>,  p_12 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_1;
    }
    var _S319 : vec3<f32> = p_12 - frame_0.eye_0.xyz;
    return c_1 + beam_0(normalize(_S319), length(_S319));
}

fn transmit_0( s_8 : Surface_0,  inside_0 : bool,  mirror_0 : bool) -> vec4<f32>
{
    var _S320 : bool;
    if(mirror_0)
    {
        _S320 = ((s_8.point_2.y) < 0.0f);
    }
    else
    {
        _S320 = false;
    }
    if(_S320)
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
    var _S321 : vec3<f32> = s_8.point_2.xyz;
    var delta_1 : vec3<f32> = eye_3 - _S321;
    var cosine_2 : f32 = dot(normalize(delta_1), normalize(s_8.normal_2.xyz));
    if((cosine_2 < 0.0f) != inside_0)
    {
        discard;
    }
    var edge_1 : f32 = pow(1.0f - saturate(abs(cosine_2)), 5.0f);
    var _S322 : f32;
    if(inside_0)
    {
        _S322 = 0.57999998331069946f;
    }
    else
    {
        _S322 = 0.31999999284744263f;
    }
    var opacity_1 : f32 = mix(_S322, 0.97000002861022949f, edge_1);
    var light_5 : vec3<f32> = mist_0(solid_0(s_8, eye_3), delta_1);
    var light_6 : vec3<f32>;
    if(!mirror_0)
    {
        light_6 = aerial_0(light_5, _S321);
    }
    else
    {
        light_6 = light_5;
    }
    if(inside_0)
    {
        _S322 = 0.23999999463558197f;
    }
    else
    {
        _S322 = 0.85000002384185791f;
    }
    return vec4<f32>(light_6 * vec3<f32>(_S322), opacity_1);
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) point_10 : vec4<f32>,
    @location(1) normal_9 : vec4<f32>,
    @location(2) paint_9 : vec4<f32>,
    @location(3) station_4 : vec2<f32>,
    @location(4) transfer_3 : vec4<f32>,
};

@fragment
fn innerReflection( _S323 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S324 : Surface_0 = Surface_0( clip_3, _S323.point_10, _S323.normal_9, _S323.paint_9, _S323.station_4, _S323.transfer_3 );
    var _S325 : vec4<f32> = transmit_0(_S324, true, true);
    var _S326 : pixelOutput_2 = pixelOutput_2( _S325 );
    return _S326;
}

struct pixelOutput_3
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) point_11 : vec4<f32>,
    @location(1) normal_10 : vec4<f32>,
    @location(2) paint_10 : vec4<f32>,
    @location(3) station_5 : vec2<f32>,
    @location(4) transfer_4 : vec4<f32>,
};

@fragment
fn outerReflection( _S327 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S328 : Surface_0 = Surface_0( clip_4, _S327.point_11, _S327.normal_10, _S327.paint_10, _S327.station_5, _S327.transfer_4 );
    var _S329 : vec4<f32> = transmit_0(_S328, false, true);
    var _S330 : pixelOutput_3 = pixelOutput_3( _S329 );
    return _S330;
}

struct vertexInput_3
{
    @location(0) point_12 : vec4<f32>,
    @location(1) normal_11 : vec4<f32>,
    @location(2) paint_11 : vec4<f32>,
    @location(3) translation_4 : vec4<f32>,
    @location(4) right_5 : vec3<f32>,
    @location(5) up_5 : vec3<f32>,
    @location(6) forward_4 : vec3<f32>,
};

@vertex
fn projectSolid( _S331 : vertexInput_3) -> Surface_0
{
    var _S332 : Placement_0;
    _S332.translation_0 = _S331.translation_4;
    _S332.right_0 = _S331.right_5;
    _S332.up_0 = _S331.up_5;
    _S332.forward_0 = _S331.forward_4;
    var _S333 : vec4<f32> = _S331.paint_11;
    var _S334 : vec4<f32> = _S331.normal_11;
    var _S335 : vec4<f32> = _S331.point_12;
    var _S336 : Surface_0 = projectWorld_0(&(_S335), &(_S334), &(_S333), &(_S332));
    var s_9 : Surface_0 = _S336;
    if(water_0(s_9.point_2.w))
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
    @location(0) point_13 : vec4<f32>,
    @location(1) normal_12 : vec4<f32>,
    @location(2) paint_12 : vec4<f32>,
    @location(3) station_6 : vec2<f32>,
    @location(4) transfer_5 : vec4<f32>,
};

@fragment
fn submerged( _S337 : pixelInput_4, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_4
{
    var _S338 : Surface_0 = Surface_0( clip_5, _S337.point_13, _S337.normal_12, _S337.paint_12, _S337.station_6, _S337.transfer_5 );
    var _S339 : f32 = _S337.point_13.y;
    var _S340 : f32 = waterline_0() - _S339;
    var _S341 : bool;
    if(((frame_0.waterPlane_0.z) > 0.0f))
    {
        _S341 = true;
    }
    else
    {
        _S341 = ((frame_0.waterPlane_0.y) > 0.0f);
    }
    if(_S341)
    {
        if((_S340 < (- frame_0.waterPlane_0.y)))
        {
            discard;
        }
        var _S342 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S338, frame_0.eye_0.xyz), _S340) );
        return _S342;
    }
    if((_S339 > 0.0f))
    {
        if(((abs(_S337.point_13.w + 4.0f)) < 0.5f))
        {
            _S341 = ((abs(_S337.station_6.x)) < 4.5999999046325684f);
        }
        else
        {
            _S341 = false;
        }
        _S341 = !_S341;
    }
    else
    {
        _S341 = false;
    }
    if(_S341)
    {
        discard;
    }
    var _S343 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S338, frame_0.eye_0.xyz), - _S339) );
    return _S343;
}

fn celLight_0( color_6 : vec3<f32>) -> vec3<f32>
{
    var _S344 : f32 = max(dot(color_6, vec3<f32>(0.2125999927520752f, 0.71520000696182251f, 0.072200000286102295f)), 0.0f);
    const _S345 : vec4<f32> = vec4<f32>(0.045000001788139343f, 0.13500000536441803f, 0.31000000238418579f, 0.68000000715255737f);
    var _S346 : vec4<f32> = vec4<f32>(clamp(0.55000001192092896f * (fwidth((_S344))), 0.004999999888241291f, 0.15999999642372131f));
    var _S347 : vec4<f32> = smoothstep(_S345 - _S346, _S345 + _S346, vec4<f32>(_S344));
    return mix(color_6, color_6 * vec3<f32>(((0.016000000759959221f + dot(_S347, vec4<f32>(0.063000001013278961f, 0.12700000405311584f, 0.23399999737739563f, 0.49000000953674316f))) / max(_S344, 0.016000000759959221f))) * mix(vec3<f32>(0.47999998927116394f, 0.72000002861022949f, 1.0f), vec3<f32>(1.0f), vec3<f32>(_S347.y)), vec3<f32>((0.87000000476837158f * (1.0f - smoothstep(0.94999998807907104f, 1.7000000476837158f, _S344)))));
}

fn silhouette_0( uv_4 : vec2<f32>,  center_2 : f32) -> f32
{
    var _S348 : vec2<f32> = vec2<f32>(frame_0.motion_0.z * 1.2000000476837158f, 0.0f);
    var _S349 : vec2<f32> = vec2<f32>(0.0f, frame_0.motion_0.w * 1.2000000476837158f);
    var lo_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_4 - _S348), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_4 - _S349), (0.0f))).w));
    var hi_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_4 + _S348), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_4 + _S349), (0.0f))).w));
    var _S350 : vec2<f32> = max(max(lo_0, hi_0), vec2<f32>(max(center_2, 9.9999997473787516e-05f)));
    var _S351 : vec2<f32> = abs(lo_0 + hi_0 - vec2<f32>((2.0f * center_2))) / _S350;
    var _S352 : f32 = smoothstep(0.0070000002160668373f, 0.14000000059604645f, max(_S351.x, _S351.y)) * smoothstep(0.0010000000474974513f, 0.008999999612569809f, max(_S350.x, _S350.y));
    var _S353 : f32;
    if((center_2 > 0.0f))
    {
        _S353 = 0.93999999761581421f;
    }
    else
    {
        _S353 = 0.60000002384185791f;
    }
    return _S352 * _S353;
}

fn display_0( color_7 : vec3<f32>) -> vec4<f32>
{
    var _S354 : vec3<f32> = max(color_7, vec3<f32>(0.0f));
    var mapped_0 : vec3<f32> = saturate(_S354 * (vec3<f32>(2.5099999904632568f) * _S354 + vec3<f32>(0.029999999329447746f)) / (_S354 * (vec3<f32>(2.4300000667572021f) * _S354 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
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
    var _S355 : vec3<u32> = vec3<u32>(u32(pixel_0.x), u32(pixel_0.y), (bitcast<u32>((frame_0.motion_0.x)))) * vec3<u32>(u32(1664525)) + vec3<u32>(u32(1013904223));
    var h_4 : vec3<u32> = _S355;
    h_4[i32(0)] = h_4[i32(0)] + _S355.y * _S355.z;
    h_4[i32(1)] = h_4[i32(1)] + h_4.z * h_4.x;
    h_4[i32(2)] = h_4[i32(2)] + h_4.x * h_4.y;
    var _S356 : vec3<u32> = vec3<u32>(u32(16));
    var _S357 : vec3<u32> = (h_4 ^ (((h_4 >> (_S356)))));
    h_4 = _S357;
    h_4[i32(0)] = h_4[i32(0)] + _S357.y * _S357.z;
    h_4[i32(1)] = h_4[i32(1)] + h_4.z * h_4.x;
    h_4[i32(2)] = h_4[i32(2)] + h_4.x * h_4.y;
    var _S358 : vec3<f32> = vec3<f32>(65535.0f);
    var a_1 : vec3<f32> = vec3<f32>((h_4 & (vec3<u32>(u32(65535))))) / _S358;
    var b_1 : vec3<f32> = vec3<f32>((h_4 >> (_S356))) / _S358;
    var _S359 : vec3<f32> = vec3<f32>(1.0f);
    var slope_0 : vec3<f32>;
    if(((frame_0.eye_0.w) > 0.5f))
    {
        slope_0 = max(vec3<f32>(2.274899959564209f) * pow(max(c_2, vec3<f32>(0.0f)), vec3<f32>(0.58332997560501099f)), vec3<f32>(0.077399380505084991f));
    }
    else
    {
        slope_0 = _S359;
    }
    return max(c_2 + (a_1 - b_1) * slope_0 / vec3<f32>(255.0f), vec3<f32>(0.0f));
}

fn develop_0( ndc_0 : vec2<f32>,  cel_0 : bool) -> vec4<f32>
{
    const _S360 : vec2<f32> = vec2<f32>(0.5f, -0.5f);
    var _S361 : vec2<f32> = vec2<f32>(0.5f);
    var _S362 : vec2<f32> = (ndc_0 * _S360 + _S361) * frame_0.crop_0.xy + frame_0.crop_0.zw;
    var _S363 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362), (0.0f)));
    var scene_0 : vec3<f32> = _S363.xyz;
    var c_3 : vec3<f32>;
    var _S364 : f32;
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
            _S364 = _S363.w;
        }
        else
        {
            _S364 = 1.0f;
        }
        return vec4<f32>(c_3, _S364);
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
            _S364 = _S363.w;
        }
        else
        {
            _S364 = 1.0f;
        }
        return vec4<f32>(c_3, _S364);
    }
    var _S365 : f32 = _S363.w;
    var _S366 : bool;
    if((_S365 > 0.0f))
    {
        _S366 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S366 = false;
    }
    if(_S366)
    {
        var _S367 : vec2<f32> = (_S362 - _S361) * vec2<f32>(2.0f, -2.0f);
        var _S368 : vec4<f32> = frame_0.camera_0.z_0;
        var along_0 : vec4<f32>;
        if(((frame_0.course_0.z) < 0.0f))
        {
            along_0 = frame_0.camera_0.x_0 * vec4<f32>(frame_0.route_0[i32(16)].z) + frame_0.camera_0.z_0 * vec4<f32>(frame_0.route_0[i32(16)].w);
        }
        else
        {
            if((frame_0.course_0.x) != 0.0f)
            {
                var _S369 : Transform_std140_0 = frame_0.inverseCamera_0;
                var _S370 : vec4<f32> = Transform_apply_0(&(_S369), vec4<f32>(_S367, 0.0f, 1.0f));
                var _S371 : vec2<f32> = frame_0.eye_0.xz + (_S370.xz - frame_0.eye_0.xz * vec2<f32>(_S370.w)) / vec2<f32>(_S365);
                var _S372 : f32 = _S371.y;
                if((_S372 > (frame_0.course_0.y)))
                {
                    var _S373 : f32 = frame_0.course_0.x;
                    along_0 = frame_0.camera_0.x_0 * vec4<f32>((_S373 * (_S372 - frame_0.course_0.y))) + frame_0.camera_0.z_0 * vec4<f32>((1.0f - _S373 * _S371.x));
                }
                else
                {
                    along_0 = _S368;
                }
            }
            else
            {
                along_0 = _S368;
            }
        }
        var _S374 : vec4<f32> = along_0 * vec4<f32>((- frame_0.motion_0.y / 120.0f));
        var _S375 : vec2<f32> = (_S374.xy - _S367 * vec2<f32>(_S374.w)) * _S360 * vec2<f32>(_S365);
        var _S376 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(-0.5f)), (0.0f)));
        var _S377 : f32 = max(_S365, 9.9999997473787516e-05f);
        var _S378 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S376.w - _S365) / _S377);
        var _S379 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(-0.375f)), (0.0f)));
        var _S380 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S379.w - _S365) / _S377);
        var _S381 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(-0.25f)), (0.0f)));
        var _S382 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S381.w - _S365) / _S377);
        var _S383 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(-0.125f)), (0.0f)));
        var _S384 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S383.w - _S365) / _S377);
        var _S385 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(0.0f) / _S377);
        var _S386 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(0.125f)), (0.0f)));
        var _S387 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S386.w - _S365) / _S377);
        var _S388 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(0.25f)), (0.0f)));
        var _S389 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S388.w - _S365) / _S377);
        var _S390 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * vec2<f32>(0.375f)), (0.0f)));
        var _S391 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S390.w - _S365) / _S377);
        var _S392 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S362 + _S375 * _S361), (0.0f)));
        var _S393 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S392.w - _S365) / _S377);
        c_3 = (scene_0 + _S376.xyz * vec3<f32>(_S378) + _S379.xyz * vec3<f32>(_S380) + _S381.xyz * vec3<f32>(_S382) + _S383.xyz * vec3<f32>(_S384) + scene_0 * vec3<f32>(_S385) + _S386.xyz * vec3<f32>(_S387) + _S388.xyz * vec3<f32>(_S389) + _S390.xyz * vec3<f32>(_S391) + _S392.xyz * vec3<f32>(_S393)) / vec3<f32>((1.0f + _S378 + _S380 + _S382 + _S384 + _S385 + _S387 + _S389 + _S391 + _S393));
    }
    else
    {
        c_3 = scene_0;
    }
    var _S394 : vec3<f32> = vec3<f32>(0.0f);
    var glow_0 : vec3<f32>;
    if(((frame_0.detail_0[i32(1)].w) < 0.5f))
    {
        var _S395 : vec2<f32> = vec2<f32>(2.0f);
        var _S396 : vec3<f32> = vec3<f32>(0.72000002861022949f);
        var _S397 : i32 = i32(3) - abs(i32(-2));
        var _S398 : i32 = i32(3) - abs(i32(-1));
        var _S399 : i32 = i32(3) - abs(i32(0));
        var _S400 : i32 = i32(3) - abs(i32(1));
        var _S401 : i32 = i32(3) - abs(i32(2));
        glow_0 = max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-2.0f, -2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S397 * _S397)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-1.0f, -2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S398 * _S397)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(0.0f, -2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S399 * _S397)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(1.0f, -2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S400 * _S397)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(2.0f, -2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S401 * _S397)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-2.0f, -1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S397 * _S398)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-1.0f, -1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S398 * _S398)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(0.0f, -1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S399 * _S398)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(1.0f, -1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S400 * _S398)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(2.0f, -1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S401 * _S398)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-2.0f, 0.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S397 * _S399)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-1.0f, 0.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S398 * _S399)) + max(scene_0 - _S396, _S394) * vec3<f32>(f32(_S399 * _S399)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(1.0f, 0.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S400 * _S399)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(2.0f, 0.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S401 * _S399)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-2.0f, 1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S397 * _S400)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-1.0f, 1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S398 * _S400)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(0.0f, 1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S399 * _S400)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S400 * _S400)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(2.0f, 1.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S401 * _S400)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-2.0f, 2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S397 * _S401)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(-1.0f, 2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S398 * _S401)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(0.0f, 2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S399 * _S401)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(1.0f, 2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S400 * _S401)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S362 + vec2<f32>(2.0f, 2.0f) * frame_0.motion_0.zw * _S395), (0.0f))).xyz - _S396, _S394) * vec3<f32>(f32(_S401 * _S401));
    }
    else
    {
        glow_0 = _S394;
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
        hdr_1 = mix(hdr_1, vec3<f32>(0.004999999888241291f, 0.0040000001899898052f, 0.013000000268220901f), vec3<f32>(silhouette_0(_S362, abs(_S365))));
    }
    var _S402 : vec4<f32> = display_0(hdr_1);
    return vec4<f32>(dither_0(_S402.xyz, _S362 / frame_0.motion_0.zw), _S402.w);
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
fn finish( _S403 : pixelInput_5) -> pixelOutput_5
{
    var _S404 : pixelOutput_5 = pixelOutput_5( develop_0(_S403.ndc_1, false) );
    return _S404;
}

fn apertureView_0( ndc_2 : vec2<f32>,  cel_1 : bool) -> vec4<f32>
{
    var _S405 : f32 = frame_0.optics_0.z;
    var _S406 : vec2<f32> = (ndc_2 - frame_0.aperture_0.zw) * vec2<f32>(_S405, 1.0f);
    var radius_0 : f32 = length(_S406) * inverseSqrt(1.0f + _S405 * _S405);
    var radius_1 : f32;
    if(((frame_0.aperture_0.y) > 0.5f))
    {
        var _S407 : f32 = atan2(_S406.x, _S406.y + 1.00000001168609742e-07f);
        var _S408 : f32 = abs(_S407 - 1.2566370964050293f * round(_S407 / 1.2566370964050293f));
        radius_1 = radius_0 * (0.41999998688697815f * cos(_S408) + (1.0f - 0.41999998688697815f * cos(0.62831854820251465f)) / sin(0.62831854820251465f) * sin(_S408));
    }
    else
    {
        radius_1 = radius_0;
    }
    var _S409 : f32 = radius_1 - abs(frame_0.aperture_0.x);
    var _S410 : f32 = max((fwidth((_S409))), 9.99999997475242708e-07f);
    if(((frame_0.aperture_0.x) < 0.0f))
    {
        if((_S409 < (-4.0f * _S410)))
        {
            discard;
        }
        return develop_0(ndc_2, cel_1);
    }
    if((_S409 > _S410))
    {
        discard;
    }
    return vec4<f32>(develop_0(ndc_2, cel_1).xyz, 1.0f - smoothstep(- _S410, _S410, _S409));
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
fn reveal( _S411 : pixelInput_6) -> pixelOutput_6
{
    var _S412 : vec4<f32> = apertureView_0(_S411.ndc_3, false);
    var _S413 : pixelOutput_6 = pixelOutput_6( _S412 );
    return _S413;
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
fn finishCel( _S414 : pixelInput_7) -> pixelOutput_7
{
    var _S415 : pixelOutput_7 = pixelOutput_7( develop_0(_S414.ndc_4, true) );
    return _S415;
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
fn revealCel( _S416 : pixelInput_8) -> pixelOutput_8
{
    var _S417 : vec4<f32> = apertureView_0(_S416.ndc_5, true);
    var _S418 : pixelOutput_8 = pixelOutput_8( _S417 );
    return _S418;
}

struct vertexOutput_0
{
    @builtin(position) output_9 : vec4<f32>,
};

struct vertexInput_4
{
    @location(0) point_14 : vec4<f32>,
    @location(1) normal_13 : vec4<f32>,
    @location(2) paint_13 : vec4<f32>,
    @location(3) translation_5 : vec4<f32>,
    @location(4) right_6 : vec3<f32>,
    @location(5) up_6 : vec3<f32>,
    @location(6) forward_5 : vec3<f32>,
};

@vertex
fn sunlight( _S419 : vertexInput_4) -> vertexOutput_0
{
    var _S420 : Placement_0 = Placement_0( _S419.translation_5, _S419.right_6, _S419.up_6, _S419.forward_5 );
    var _S421 : vec4<f32> = _S419.point_14;
    var _S422 : vec4<f32> = _S419.normal_13;
    posePart_0(&(_S421), &(_S422), _S420);
    placeSurface_0(&(_S421), &(_S422), _S419.paint_13.w);
    if(water_0(_S421.w))
    {
        var _S423 : vertexOutput_0 = vertexOutput_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f) );
        return _S423;
    }
    var _S424 : Transform_std140_0 = frame_0.light_0;
    var _S425 : vec4<f32> = Transform_apply_0(&(_S424), vec4<f32>(_S421.xyz, 1.0f));
    var _S426 : vertexOutput_0 = vertexOutput_0( _S425 );
    return _S426;
}

struct pixelOutput_9
{
    @location(0) output_10 : vec4<f32>,
};

struct pixelInput_9
{
    @location(0) point_15 : vec4<f32>,
    @location(1) normal_14 : vec4<f32>,
    @location(2) paint_14 : vec4<f32>,
    @location(3) station_7 : vec2<f32>,
    @location(4) transfer_6 : vec4<f32>,
};

@fragment
fn innerPane( _S427 : pixelInput_9, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_9
{
    var _S428 : Surface_0 = Surface_0( clip_6, _S427.point_15, _S427.normal_14, _S427.paint_14, _S427.station_7, _S427.transfer_6 );
    var _S429 : vec4<f32> = transmit_0(_S428, true, false);
    var _S430 : pixelOutput_9 = pixelOutput_9( _S429 );
    return _S430;
}

struct pixelOutput_10
{
    @location(0) output_11 : vec4<f32>,
};

struct pixelInput_10
{
    @location(0) point_16 : vec4<f32>,
    @location(1) normal_15 : vec4<f32>,
    @location(2) paint_15 : vec4<f32>,
    @location(3) station_8 : vec2<f32>,
    @location(4) transfer_7 : vec4<f32>,
};

@fragment
fn outerPane( _S431 : pixelInput_10, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_10
{
    var _S432 : Surface_0 = Surface_0( clip_7, _S431.point_16, _S431.normal_15, _S431.paint_15, _S431.station_8, _S431.transfer_7 );
    var _S433 : vec4<f32> = transmit_0(_S432, false, false);
    var _S434 : pixelOutput_10 = pixelOutput_10( _S433 );
    return _S434;
}

fn publishesDepth_0() -> bool
{
    var _S435 : bool;
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        _S435 = true;
    }
    else
    {
        _S435 = (frame_0.lighting_0.sky_0) == u32(4);
    }
    return _S435;
}

fn seaSlope_0( q_4 : vec2<f32>,  time_0 : f32,  kx_0 : vec3<f32>,  kz_0 : vec3<f32>,  amplitude_0 : vec3<f32>,  warp_0 : vec3<f32>) -> vec2<f32>
{
    var _S436 : vec3<f32> = vec3<f32>(q_4.x) * kx_0 + vec3<f32>(q_4.y) * kz_0 + warp_0;
    var _S437 : vec3<f32> = amplitude_0 * cos(_S436 - vec3<f32>(time_0) * sqrt(vec3<f32>(9.8100004196166992f) * sqrt(kx_0 * kx_0 + kz_0 * kz_0))) * (vec3<f32>(1.0f) - smoothstep(vec3<f32>(0.55000001192092896f), vec3<f32>(2.7999999523162842f), max(abs(dpdx(_S436)), abs(dpdy(_S436)))));
    return vec2<f32>(dot(kx_0, _S437), dot(kz_0, _S437));
}

fn project_0( p_13 : vec3<f32>) -> vec2<f32>
{
    var _S438 : Transform_std140_0 = frame_0.camera_0;
    var _S439 : vec4<f32> = Transform_apply_0(&(_S438), vec4<f32>(p_13, 1.0f));
    return _S439.xy / vec2<f32>(_S439.w) * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
}

fn screenCoverage_0( uv_5 : vec2<f32>) -> f32
{
    var _S440 : vec2<f32> = min(uv_5, vec2<f32>(1.0f) - uv_5);
    return smoothstep(0.0f, 0.045000001788139343f, min(_S440.x, _S440.y));
}

fn area_0( q_5 : vec2<f32>) -> f32
{
    var _S441 : vec2<f32> = dpdx(q_5);
    var _S442 : vec2<f32> = dpdy(q_5);
    return abs(_S441.x * _S442.y - _S441.y * _S442.x);
}

fn cellHash_0( cell_0 : vec2<i32>) -> u32
{
    var h_5 : u32 = ((u32(cell_0.x) * u32(2654435769)) ^ ((u32(cell_0.y) * u32(2246822507))));
    var h_6 : u32 = ((h_5 ^ (((h_5 >> (u32(16))))))) * u32(2146121005);
    var h_7 : u32 = ((h_6 ^ (((h_6 >> (u32(15))))))) * u32(2221713035);
    return (h_7 ^ (((h_7 >> (u32(16))))));
}

fn film_0( q_6 : vec2<f32>) -> f32
{
    var _S443 : vec2<i32> = vec2<i32>(floor(q_6));
    var _S444 : vec2<f32> = fract(q_6);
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
            var _S445 : u32 = cellHash_0(_S443 + vec2<i32>(i_5, j_2));
            var _S446 : vec2<f32> = vec2<f32>(f32(i_5), f32(j_2)) - _S444 + vec2<f32>(0.75f) * (vec2<f32>(f32((_S445 & (u32(65535)))), f32((_S445 >> (u32(16))))) / vec2<f32>(6.5536e+04f) - vec2<f32>(0.5f));
            var _S447 : f32 = dot(_S446, _S446);
            var _S448 : f32 = near_0.x;
            var _S449 : vec2<f32> = vec2<f32>(min(_S448, _S447), min(near_0.y, max(_S448, _S447)));
            var _S450 : i32 = i_5 + i32(1);
            near_0 = _S449;
            i_5 = _S450;
        }
        j_2 = j_2 + i32(1);
    }
    var _S451 : f32 = near_0.x;
    return 0.55000001192092896f * (1.0f - smoothstep(0.014999999664723873f, 0.18000000715255737f, near_0.y - _S451)) + 0.44999998807907104f * smoothstep(0.02500000037252903f, 0.33000001311302185f, _S451);
}

fn shadeWater_0( s_10 : Surface_0,  ford_0 : bool) -> vec4<f32>
{
    var _S452 : vec3<f32> = s_10.point_2.xyz;
    var _S453 : vec3<f32> = frame_0.eye_0.xyz - _S452;
    var _S454 : vec3<f32> = normalize(_S453);
    var rayVariance_0 : f32;
    if(ford_0)
    {
        rayVariance_0 = s_10.paint_0.x;
    }
    else
    {
        rayVariance_0 = frame_0.motion_0.x;
    }
    var _S455 : vec2<f32> = s_10.station_1 + vec2<f32>(0.0f, rayVariance_0 * frame_0.motion_0.y);
    var _S456 : f32 = max(length(dpdx(_S455)), length(dpdy(_S455)));
    var aeration_0 : f32;
    if(ford_0)
    {
        aeration_0 = 0.78539818525314331f * rayVariance_0;
    }
    else
    {
        aeration_0 = rayVariance_0;
    }
    var _S457 : vec2<f32> = _S455.yx;
    var _S458 : vec2<f32> = vec2<f32>(2.0f);
    var _S459 : vec2<f32> = _S455 * vec2<f32>(15.0f, 23.0f) + sin(_S457 * vec2<f32>(9.0f) + vec2<f32>(aeration_0)) + _S458 * sin(_S455 * vec2<f32>(5.0f) + _S457 * vec2<f32>(3.0f) - vec2<f32>(aeration_0)) + vec2<f32>((2.0f * aeration_0));
    var _S460 : vec2<f32> = sin(_S459);
    var _S461 : bool;
    if((frame_0.lighting_0.vehicles_0) != u32(0))
    {
        _S461 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S461 = false;
    }
    var _S462 : f32 = s_10.point_2.w;
    var _S463 : bool = (_S462 < 0.93999999761581421f);
    var _S464 : vec2<f32> = vec2<f32>(0.017999999225139618f) * _S460;
    var slope_1 : vec2<f32>;
    if(ford_0)
    {
        slope_1 = vec2<f32>(0.008999999612569809f) * _S460 * vec2<f32>((1.0f - smoothstep(0.039999999105930328f, 0.15000000596046448f, _S456))) + vec2<f32>((0.012000000104308128f + 0.026000000536441803f * s_10.normal_2.w)) * sin(vec2<f32>(dot(_S455, vec2<f32>(65.0f, 43.0f)), dot(_S455, vec2<f32>(-122.0f, 87.0f))) + vec2<f32>(-17.0f, 27.0f) * vec2<f32>((rayVariance_0 * 0.78539818525314331f)) + _S460) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.008999999612569809f, 0.004999999888241291f), vec2<f32>(0.041999999433755875f, 0.019999999552965164f), vec2<f32>(_S456)));
    }
    else
    {
        slope_1 = _S464;
    }
    if(_S463)
    {
        var _S465 : vec3<f32> = sin(vec3<f32>(_S455.x) * vec3<f32>(0.62999999523162842f, -0.50999999046325684f, 0.37000000476837158f) + vec3<f32>(_S455.y) * vec3<f32>(-0.41999998688697815f, 0.8399999737739563f, 0.95999997854232788f) - vec3<f32>(rayVariance_0) * vec3<f32>(2.0f, 2.2999999523162842f, 2.5f));
        slope_1 = slope_1 * vec2<f32>((1.0f - smoothstep(0.035000000149011612f, 0.14000000059604645f, _S456))) + seaSlope_0(_S455, rayVariance_0, vec3<f32>(2.4000000953674316f, -3.0f, 10.0f), vec3<f32>(1.2000000476837158f, 6.0f, -3.0f), vec3<f32>(0.0080000003799796104f, 0.0027000000700354576f, 0.00139999995008111f), vec3<f32>(1.3999999761581421f) * _S465) + seaSlope_0(_S455, rayVariance_0, vec3<f32>(-1.3799999952316284f, 3.0799999237060547f, -4.9000000953674316f), vec3<f32>(1.1599999666213989f, -0.81999999284744263f, 2.619999885559082f), vec3<f32>(0.008999999612569809f, 0.0060000000521540642f, 0.0030000000260770321f), vec3<f32>(1.7000000476837158f) * _S465.yzx);
    }
    if(_S461)
    {
        var _S466 : vec2<f32> = vec2<f32>(saturate(2.0f * length(s_10.normal_2.xz) + s_10.normal_2.w)) * sin(vec2<f32>(dot(s_10.station_1, vec2<f32>(61.0f, 32.0f)), dot(s_10.station_1, vec2<f32>(-97.0f, 55.0f))) - vec2<f32>(rayVariance_0) * vec2<f32>(26.0f, 34.0f) + _S458 * sin(vec2<f32>(8.0f) * s_10.station_1.yx - vec2<f32>((rayVariance_0 * 3.0f)))) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.014000000432133675f, 0.0080000003799796104f), vec2<f32>(0.045000001788139343f, 0.028000000864267349f), vec2<f32>(_S456)));
        slope_1 = slope_1 + (vec2<f32>(0.88999998569488525f, 0.46000000834465027f) * vec2<f32>(0.061000000685453415f) * vec2<f32>(_S466.x) + vec2<f32>(-0.87000000476837158f, 0.49000000953674316f) * vec2<f32>(0.037000000476837158f) * vec2<f32>(_S466.y));
    }
    var _S467 : vec3<f32> = s_10.normal_2.xyz;
    var _S468 : vec3<f32> = normalize(_S467 + vec3<f32>(slope_1.x, 0.0f, slope_1.y));
    var _S469 : bool;
    if(((frame_0.detail_0[i32(0)].z) > 0.0f))
    {
        _S469 = true;
    }
    else
    {
        _S469 = ((frame_0.waterPlane_0.w) > 0.0f);
    }
    if(_S469)
    {
        _S469 = !_S463;
    }
    else
    {
        _S469 = false;
    }
    if(_S469)
    {
        _S469 = !_S461;
    }
    else
    {
        _S469 = false;
    }
    if(_S469)
    {
        _S469 = (_S462 <= 1.125f);
    }
    else
    {
        _S469 = false;
    }
    var specularNormal_0 : vec3<f32>;
    if(_S469)
    {
        var _S470 : vec2<f32> = dpdx(_S459);
        var _S471 : vec2<f32> = dpdy(_S459);
        var _S472 : vec2<f32> = exp(- (_S470 * _S470 + _S471 * _S471) / vec2<f32>(24.0f));
        var _S473 : vec2<f32> = slope_1 * _S472;
        var _S474 : f32 = 0.00032399996416643262f * max(0.0f, 2.0f - dot(_S472, _S472));
        specularNormal_0 = normalize(_S467 + vec3<f32>(_S473.x, 0.0f, _S473.y));
        rayVariance_0 = _S474;
    }
    else
    {
        specularNormal_0 = _S468;
        rayVariance_0 = 0.0f;
    }
    var _S475 : vec3<f32> = - _S454;
    var _S476 : vec3<f32> = reflect(_S475, specularNormal_0);
    var _S477 : f32 = waterline_0();
    var _S478 : vec2<f32> = project_0(vec3<f32>(_S452.x, _S477, _S452.z));
    var _S479 : Transform_std140_0 = frame_0.camera_0;
    var _S480 : vec4<f32> = Transform_apply_0(&(_S479), vec4<f32>(specularNormal_0.x, 0.0f, specularNormal_0.z, 0.0f));
    var _S481 : vec2<f32> = _S478 + _S480.xy * vec2<f32>(0.028000000864267349f, -0.028000000864267349f);
    var _S482 : f32 = frame_0.waterPlane_0.w;
    if(_S461)
    {
        _S469 = true;
    }
    else
    {
        _S469 = _S463;
    }
    if(_S469)
    {
        _S469 = true;
    }
    else
    {
        _S469 = ford_0;
    }
    if(_S469)
    {
        _S469 = true;
    }
    else
    {
        _S469 = (_S482 > 0.0f);
    }
    var mirrorUV_0 : vec2<f32>;
    if(_S469)
    {
        var _S483 : f32 = mix(0.25f + 0.37999999523162842f * saturate(_S454.y), 1.0f, smoothstep(0.059999998658895493f, 0.34999999403953552f, length(s_10.normal_2.xz) + s_10.normal_2.w));
        if((_S482 > 0.0f))
        {
            aeration_0 = _S482 * _S483;
        }
        else
        {
            aeration_0 = 0.51999998092651367f;
        }
        var _S484 : vec3<f32> = _S452 + _S476 * vec3<f32>(aeration_0);
        mirrorUV_0 = project_0(vec3<f32>(_S484.x, 2.0f * _S477 - _S484.y, _S484.z));
    }
    else
    {
        mirrorUV_0 = _S481;
    }
    var reflected_0 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (mirrorUV_0), (0.0f)));
    if(_S461)
    {
        _S469 = true;
    }
    else
    {
        _S469 = _S463;
    }
    if(_S469)
    {
        _S469 = true;
    }
    else
    {
        _S469 = ford_0;
    }
    if(_S469)
    {
        _S469 = true;
    }
    else
    {
        _S469 = (_S482 > 0.0f);
    }
    var reflected_1 : vec4<f32>;
    if(_S469)
    {
        reflected_1 = reflected_0 * vec4<f32>(screenCoverage_0(mirrorUV_0));
    }
    else
    {
        reflected_1 = reflected_0;
    }
    if((_S482 > 0.0f))
    {
        var _S485 : vec2<f32> = dpdx(mirrorUV_0);
        var _S486 : vec2<f32> = dpdy(mirrorUV_0);
        if(((dot(_S485, _S485)) > (dot(_S486, _S486))))
        {
            slope_1 = _S485;
        }
        else
        {
            slope_1 = _S486;
        }
        var _S487 : vec2<f32> = slope_1 * vec2<f32>(min(0.34999999403953552f, 0.004999999888241291f / max(9.99999997475242708e-07f, length(slope_1))));
        var _S488 : vec2<f32> = mirrorUV_0 - _S487;
        var _S489 : vec2<f32> = mirrorUV_0 + _S487;
        reflected_1 = vec4<f32>(0.40000000596046448f) * reflected_1 + vec4<f32>(0.30000001192092896f) * ((textureSampleLevel((image_0), (linearClamp_0), (_S488), (0.0f))) * vec4<f32>(screenCoverage_0(_S488)) + (textureSampleLevel((image_0), (linearClamp_0), (_S489), (0.0f))) * vec4<f32>(screenCoverage_0(_S489)));
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        specularNormal_0 = seaSky_0(_S476, 0.55000001192092896f, environmentClear_0(_S476, 0.0f), frame_0.motion_0.w);
    }
    else
    {
        specularNormal_0 = skyline_0(_S476, sqrt(rayVariance_0), frame_0.motion_0.w);
    }
    var _S490 : vec3<f32> = reflected_1.xyz;
    var _S491 : f32 = reflected_1.w;
    var _S492 : f32 = 1.0f - _S491;
    if(ford_0)
    {
        specularNormal_0 = environment_0(_S476, 0.10000000149011612f, frame_0.motion_0.w);
    }
    var _S493 : vec3<f32> = _S490 + vec3<f32>(_S492) * specularNormal_0;
    var _S494 : bool = (_S462 > 1.125f);
    if(!ford_0)
    {
        _S469 = ((frame_0.waterPlane_0.y) > 0.0f);
    }
    else
    {
        _S469 = false;
    }
    var _S495 : bool;
    if(_S494)
    {
        _S495 = true;
    }
    else
    {
        _S495 = _S469;
    }
    if(_S495)
    {
        slope_1 = project_0(_S452);
    }
    else
    {
        slope_1 = _S478;
    }
    var _S496 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (slope_1), (0.0f)));
    var _S497 : f32 = _S496.w;
    var _S498 : vec3<f32> = _S496.xyz;
    if((any(((_S498 > vec3<f32>(0.0f))))))
    {
        _S495 = true;
    }
    else
    {
        _S495 = _S497 != 0.0f;
    }
    var _S499 : bool;
    if(_S463)
    {
        _S499 = _S469;
    }
    else
    {
        _S499 = false;
    }
    if(_S499)
    {
        _S495 = !_S495;
    }
    else
    {
        _S495 = false;
    }
    if(_S495)
    {
        aeration_0 = 4.0f;
    }
    else
    {
        aeration_0 = _S497 + (_S452.y - _S477);
    }
    var _S500 : vec3<f32> = refract(_S475, _S468, 0.75f);
    var _S501 : f32 = max(0.34999999403953552f, - _S500.y);
    var _S502 : f32 = max(0.0f, aeration_0);
    var distanceInWater_0 : f32 = _S502 / _S501;
    if(_S463)
    {
        _S495 = _S469;
    }
    else
    {
        _S495 = false;
    }
    var distanceInWater_1 : f32;
    if(_S495)
    {
        var _S503 : vec2<f32> = project_0(_S452 + _S500 * vec3<f32>(distanceInWater_0));
        var _S504 : f32 = (textureSampleLevel((bottom_0), (linearClamp_0), (_S503), (0.0f))).w + _S452.y - _S477;
        distanceInWater_1 = distanceInWater_0 + 0.69999998807907104f * (screenCoverage_0(_S503) * smoothstep(0.0f, 0.059999998658895493f, _S504)) * clamp(_S504 - aeration_0, -0.5f * _S502, 0.5f * _S502) / _S501;
    }
    else
    {
        distanceInWater_1 = distanceInWater_0;
    }
    var _S505 : vec2<f32> = project_0(_S452 + _S500 * vec3<f32>(distanceInWater_1));
    var _S506 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (_S505), (0.0f)));
    var _S507 : f32 = _S506.w;
    var bubble_0 : f32;
    if(_S469)
    {
        bubble_0 = _S452.y - _S477;
    }
    else
    {
        bubble_0 = 0.0f;
    }
    var _S508 : vec4<f32> = mix(_S496, _S506, vec4<f32>(smoothstep(0.0f, 0.045000001788139343f, _S507 + bubble_0)));
    var _S509 : vec3<f32> = refract(- frame_0.sun_0.xyz, _S468, 0.75f);
    var _S510 : vec2<f32> = _S452.xz;
    var _S511 : vec2<f32> = _S509.xz;
    var _S512 : vec2<f32> = vec2<f32>(max(0.30000001192092896f, - _S509.y));
    var _S513 : vec2<f32> = _S510 + _S511 * vec2<f32>(aeration_0) / _S512;
    if(_S463)
    {
        _S495 = _S469;
    }
    else
    {
        _S495 = false;
    }
    if(_S495)
    {
        bubble_0 = clamp(aeration_0, 0.0f, 2.0f);
    }
    else
    {
        bubble_0 = 0.0f;
    }
    var _S514 : vec2<f32> = _S511 / _S512;
    var _S515 : vec2<f32> = dpdx(_S510) + dpdx(_S514) * vec2<f32>(bubble_0);
    var _S516 : vec2<f32> = dpdy(_S510) + dpdy(_S514) * vec2<f32>(bubble_0);
    if(_S463)
    {
        _S495 = _S469;
    }
    else
    {
        _S495 = false;
    }
    if(_S495)
    {
        bubble_0 = abs(_S515.x * _S516.y - _S515.y * _S516.x);
    }
    else
    {
        bubble_0 = area_0(_S513);
    }
    var _S517 : f32 = clamp(area_0(_S510) / max(9.99999993922529029e-09f, bubble_0), 0.15000000596046448f, 6.0f);
    var _S518 : f32 = visibility_0(_S452, _S468);
    var _S519 : vec3<f32> = vec3<f32>(- distanceInWater_1);
    var _S520 : vec3<f32> = exp(_S519 * vec3<f32>(5.0f, 1.940000057220459f, 1.3600000143051147f));
    var _S521 : vec3<f32> = vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f) * vec3<f32>((0.41999998688697815f + 0.57999998331069946f * _S518));
    var _S522 : vec3<f32> = vec3<f32>((max(0.0f, _S517 - 1.0f) * _S518)) * vec3<f32>(0.054999999701976776f, 0.20999999344348907f, 0.2199999988079071f);
    var _S523 : vec3<f32> = _S508.xyz;
    var _S524 : vec3<f32> = vec3<f32>((1.0f + 0.55000001192092896f * _S517));
    var transmission_1 : vec3<f32> = mix(_S521, _S523 * _S524 + _S522, _S520);
    if(_S461)
    {
        _S461 = true;
    }
    else
    {
        _S461 = _S463;
    }
    var transmission_2 : vec3<f32>;
    if(_S461)
    {
        if(_S463)
        {
            _S461 = _S469;
        }
        else
        {
            _S461 = false;
        }
        if(_S461)
        {
            specularNormal_0 = mix(_S521, _S498 * _S524 + _S522, _S520);
        }
        else
        {
            specularNormal_0 = _S521;
        }
        transmission_2 = mix(specularNormal_0, transmission_1, vec3<f32>(screenCoverage_0(_S505)));
    }
    else
    {
        transmission_2 = transmission_1;
    }
    var _S525 : f32 = 1.0f - saturate(dot(_S454, _S468));
    var _S526 : f32 = mix(0.020999999716877937f + 0.97899997234344482f * pow(_S525, 5.0f), 1.0f, 0.4699999988079071f * _S491 * _S525);
    var _S527 : f32 = 460.0f / (1.0f + 460.0f * rayVariance_0);
    var _S528 : vec3<f32> = vec3<f32>((pow(saturate(dot(_S476, frame_0.sun_0.xyz)), _S527) * _S518 * ((_S527 + 1.0f) / 461.0f)));
    var color_8 : vec3<f32> = mix(transmission_2, _S493, vec3<f32>(_S526)) + vec3<f32>(4.0f, 2.0f, 0.80000001192092896f) * _S528;
    var color_9 : vec3<f32>;
    if(_S494)
    {
        color_9 = mix(_S498, color_8, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, _S497 + _S452.y)));
    }
    else
    {
        color_9 = color_8;
    }
    if(_S469)
    {
        color_9 = mix(_S498, color_9, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, aeration_0)));
    }
    if(ford_0)
    {
        var _S529 : vec3<f32> = vec3<f32>(0.012000000104308128f, 0.14800000190734863f, 0.14200000464916229f) * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S518));
        if(((s_10.paint_0.y) > 0.5f))
        {
            rayVariance_0 = 1.0f;
        }
        else
        {
            rayVariance_0 = 1.0f + 0.36000001430511475f * (min(_S517, 3.0f) - 1.0f) * _S518;
        }
        color_9 = mix(mix(_S498 * vec3<f32>(0.81000000238418579f), mix(_S529, _S523 * vec3<f32>((0.74000000953674316f * rayVariance_0)), exp(_S519 * vec3<f32>(15.0f, 6.0f, 5.0f))), vec3<f32>((screenCoverage_0(_S505) * smoothstep(0.0f, 0.023000000044703484f, aeration_0)))), _S493, vec3<f32>(((0.11999999731779099f + 0.87999999523162842f * _S526) * smoothstep(-0.0030000000260770321f, 0.012000000104308128f, aeration_0)))) + vec3<f32>(3.2000000476837158f, 2.7999999523162842f, 2.25f) * _S528;
    }
    else
    {
        color_9 = mix(color_9, s_10.paint_0.xyz * vec3<f32>((0.80000001192092896f + _S518)), vec3<f32>(saturate(s_10.paint_0.w * 1.4199999570846558f)));
    }
    var aeration_1 : f32 = s_10.normal_2.w;
    if(_S463)
    {
        _S461 = _S469;
    }
    else
    {
        _S461 = false;
    }
    if(_S461)
    {
        aeration_0 = max(aeration_1, (1.0f - smoothstep(0.039999999105930328f, 0.15999999642372131f, _S456)) * (smoothstep(0.0f, 0.02500000037252903f, aeration_0) * (1.0f - smoothstep(0.039999999105930328f, 0.20999999344348907f, aeration_0))) * (0.34000000357627869f + 0.36000001430511475f * saturate(0.5f + 0.5f * (_S452.y - _S477) / frame_0.waterPlane_0.y) + 0.12999999523162842f * _S460.y + 0.079999998211860657f * _S460.x));
    }
    else
    {
        aeration_0 = aeration_1;
    }
    if((aeration_0 > 0.0010000000474974513f))
    {
        var _S530 : f32 = 1.0f - smoothstep(0.016000000759959221f, 0.11500000208616257f, _S456);
        if((_S530 > 0.0f))
        {
            var _S531 : f32 = frame_0.motion_0.y / 120.0f;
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
                var _S532 : vec2<f32> = _S455 + vec2<f32>(0.0f, (f32(i_6) - 1.5f) * _S531 * 0.25f);
                var filmSum_0 : f32 = bubble_0 + film_0((_S532 + vec2<f32>(0.024000000208616257f) * _S460 + vec2<f32>(0.014000000432133675f) * sin(vec2<f32>(24.0f) * _S532.yx + _S458 * _S460)) * vec2<f32>(15.0f, 8.0f));
                i_6 = i_6 + i32(1);
                bubble_0 = filmSum_0;
            }
            bubble_0 = mix(0.43000000715255737f, bubble_0 * 0.25f, _S530);
        }
        else
        {
            bubble_0 = 0.43000000715255737f;
        }
        var _S533 : f32 = saturate(aeration_0);
        var _S534 : f32 = smoothstep(0.15999999642372131f, 0.86000001430511475f, _S533 * (0.38999998569488525f + 1.2200000286102295f * bubble_0 + 0.11999999731779099f * _S460.x * _S530));
        color_9 = mix(color_9, mix(vec3<f32>(0.037999998778104782f, 0.34000000357627869f, 0.49000000953674316f), vec3<f32>(0.77999997138977051f, 0.97000002861022949f, 1.0f), vec3<f32>(_S534)) * vec3<f32>((0.61000001430511475f + 0.64999997615814209f * _S518 * (0.41999998688697815f + 0.57999998331069946f * saturate(dot(_S468, frame_0.sun_0.xyz))))), vec3<f32>(saturate(_S533 * 0.11999999731779099f + _S534 * 0.81000000238418579f)));
    }
    return vec4<f32>(aerial_0(mist_0(color_9, _S453), _S452), 0.0f);
}

struct pixelOutput_11
{
    @location(0) output_12 : vec4<f32>,
};

struct pixelInput_11
{
    @location(0) point_17 : vec4<f32>,
    @location(1) normal_16 : vec4<f32>,
    @location(2) paint_16 : vec4<f32>,
    @location(3) station_9 : vec2<f32>,
    @location(4) transfer_8 : vec4<f32>,
};

@fragment
fn shade( _S535 : pixelInput_11, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_11
{
    var _S536 : Surface_0 = Surface_0( clip_8, _S535.point_17, _S535.normal_16, _S535.paint_16, _S535.station_9, _S535.transfer_8 );
    var _S537 : vec3<f32> = _S535.normal_16.xyz;
    if(((dot(_S537, _S537)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S538 : vec3<f32> = _S535.point_17.xyz;
    var _S539 : vec3<f32> = frame_0.eye_0.xyz - _S538;
    var _S540 : f32 = _S535.point_17.w;
    if(!water_0(_S540))
    {
        var _S541 : f32;
        if(((abs(_S540 - 5.0f)) < 0.5f))
        {
            _S541 = clip_8.w;
        }
        else
        {
            if(publishesDepth_0())
            {
                _S541 = - clip_8.w;
            }
            else
            {
                _S541 = 0.0f;
            }
        }
        var _S542 : bool;
        if(((frame_0.optics_0.y) > 2.5f))
        {
            _S542 = ((abs(_S540 - 30.0f)) < 0.5f);
        }
        else
        {
            _S542 = false;
        }
        if(_S542)
        {
            var _S543 : pixelOutput_11 = pixelOutput_11( vec4<f32>(solid_0(_S536, frame_0.eye_0.xyz), _S541) );
            return _S543;
        }
        var _S544 : pixelOutput_11 = pixelOutput_11( vec4<f32>(aerial_0(mist_0(solid_0(_S536, frame_0.eye_0.xyz), _S539), _S538), _S541) );
        return _S544;
    }
    var _S545 : pixelOutput_11 = pixelOutput_11( shadeWater_0(_S536, ((frame_0.waterPlane_0.z) > 0.0f)) );
    return _S545;
}

struct ScreenPoint_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_6 : vec2<f32>,
};

fn screen_0( id_0 : ptr<function, u32>) -> ScreenPoint_0
{
    var s_11 : ScreenPoint_0;
    var _S546 : vec2<f32> = vec2<f32>(f32(((((*id_0) << (u32(1)))) & (u32(2)))), f32(((*id_0) & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_11.ndc_6 = _S546;
    s_11.clip_9 = vec4<f32>(_S546, 1.0f, 1.0f);
    return s_11;
}

@vertex
fn screen(@builtin(vertex_index) id_1 : u32) -> ScreenPoint_0
{
    var s_12 : ScreenPoint_0;
    var _S547 : vec2<f32> = vec2<f32>(f32((((id_1 << (u32(1)))) & (u32(2)))), f32((id_1 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_12.ndc_6 = _S547;
    s_12.clip_9 = vec4<f32>(_S547, 1.0f, 1.0f);
    return s_12;
}

@vertex
fn screenFar(@builtin(vertex_index) id_2 : u32) -> ScreenPoint_0
{
    var _S548 : u32 = id_2;
    var _S549 : ScreenPoint_0 = screen_0(&(_S548));
    var s_13 : ScreenPoint_0 = _S549;
    s_13.clip_9[i32(2)] = 0.0f;
    return s_13;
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
fn sky( _S550 : pixelInput_12) -> pixelOutput_12
{
    var _S551 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S552 : vec4<f32> = Transform_apply_0(&(_S551), vec4<f32>(_S550.ndc_7, 0.5f, 1.0f));
    var _S553 : vec3<f32> = normalize(_S552.xyz - frame_0.eye_0.xyz * vec3<f32>(_S552.w));
    var _S554 : pixelOutput_12 = pixelOutput_12( vec4<f32>(skyline_0(_S553, 0.0f, frame_0.motion_0.w) + beam_0(_S553, 60.0f), 0.0f) );
    return _S554;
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
    var _S555 : Patch_0;
    _S555.beat_0 = beat_1;
    _S555.swell_0 = swell_1;
    _S555.glow_1 = glow_2;
    _S555.tension_0 = tension_1;
    return _S555;
}

fn rotate_0( p_14 : vec2<f32>,  a_2 : f32) -> vec2<f32>
{
    return p_14 * vec2<f32>(cos(a_2)) + vec2<f32>(- p_14.y, p_14.x) * vec2<f32>(sin(a_2));
}

fn setting_0( p_15 : vec3<f32>,  c_5 : Patch_0) -> vec2<f32>
{
    var _S556 : vec3<f32> = p_15;
    var _S557 : vec2<f32> = rotate_0(p_15.xz, 0.31999999284744263f * c_5.beat_0 + p_15.y * (0.72000002861022949f + 0.2800000011920929f * cos(c_5.beat_0 * 0.51999998092651367f) + 0.5f * c_5.tension_0));
    _S556.x = _S557.x;
    _S556.z = _S557.y;
    var _S558 : f32 = (_S556[i32(1)] + 0.090000003576278687f * sin(5.0f * _S556.z + 3.1415901184082031f * c_5.beat_0)) / (1.0f - 0.11999999731779099f * c_5.swell_0);
    _S556[i32(1)] = _S558;
    var end_1 : f32 = abs(_S556.y) - 1.1399999856948853f;
    var level_0 : f32 = _S556.y / 0.37999999523162842f;
    var row_0 : f32 = clamp(round(level_0), -3.0f, 3.0f);
    _S556[i32(1)] = _S558 - row_0 * 0.37999999523162842f;
    var _S559 : vec2<f32> = rotate_0(_S556.xz, -0.6981317400932312f * round(atan2(_S556.z, _S556.x) / 0.6981317400932312f));
    _S556.x = _S559.x;
    _S556.z = _S559.y;
    _S556[i32(0)] = _S556[i32(0)] - (0.4699999988079071f + 0.065999999642372131f * cos(level_0 * 1.6000000238418579f - 1.3500000238418579f * c_5.beat_0) + 0.098999999463558197f * c_5.swell_0);
    var _S560 : vec3<f32> = abs(_S556);
    _S556 = _S560;
    var _S561 : f32 = _S560.x;
    var _S562 : f32 = _S560.y;
    var _S563 : f32 = _S560.z;
    return vec2<f32>((_S561 + _S562 + _S563 - (0.10599999874830246f + 0.045000001788139343f * c_5.swell_0 + 0.037000000476837158f * cos(2.0f * row_0 + c_5.beat_0))) * 0.57735002040863037f, min(length(_S560.xy), max(end_1, min(length(_S560.xz), length(vec2<f32>(_S561, (_S562 - _S563) * 0.7070000171661377f))))) - 0.010999999940395355f);
}

fn jewels_0( p_16 : vec3<f32>,  c_6 : Patch_0) -> f32
{
    var pair_0 : vec2<f32> = setting_0(p_16, c_6);
    return min(pair_0.x, pair_0.y);
}

fn slipFrame_0( p_17 : vec3<f32>,  c_7 : Patch_0) -> vec3<f32>
{
    var _S564 : vec3<f32> = p_17;
    var _S565 : vec2<f32> = rotate_0(p_17.xz, c_7.beat_0 * 0.40999999642372131f + p_17.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_7.beat_0) + 0.47999998927116394f * c_7.tension_0));
    _S564.x = _S565.x;
    _S564.z = _S565.y;
    _S564[i32(1)] = _S564[i32(1)] * (1.059999942779541f + 0.085000000894069672f * c_7.swell_0);
    return _S564;
}

fn meld_0( a_3 : f32,  b_2 : f32,  k_2 : f32) -> f32
{
    var _S566 : f32 = max(k_2 - abs(a_3 - b_2), 0.0f);
    return min(a_3, b_2) - _S566 * _S566 * 0.25f / k_2;
}

fn porcelain_0( p_18 : vec3<f32>,  c_8 : Patch_0) -> f32
{
    var _S567 : vec3<f32> = slipFrame_0(p_18, c_8);
    var _S568 : f32 = 0.31999999284744263f + 0.085000000894069672f * c_8.swell_0;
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
        var _S569 : f32 = f32(i_7);
        var phase_1 : f32 = 0.87000000476837158f * c_8.beat_0 + _S569 * 2.0999999046325684f;
        var _S570 : f32 = cos(phase_1);
        var _S571 : vec3<f32> = _S567 - vec3<f32>(0.0f, _S569 * 0.68000000715255737f, 0.12999999523162842f * _S570);
        var q_7 : vec3<f32> = _S571;
        var _S572 : vec2<f32> = rotate_0(_S571.xy, 0.62000000476837158f * sin(phase_1));
        q_7.x = _S572.x;
        q_7.y = _S572.y;
        q_7[i32(0)] = abs(q_7.x) - 0.28999999165534973f - 0.094999998807907104f * _S570;
        q_7[i32(1)] = q_7[i32(1)] * 0.80000001192092896f;
        var _S573 : f32 = meld_0(d_1, length(q_7) - _S568, 0.31000000238418579f);
        var _S574 : i32 = i_7 + i32(1);
        d_1 = _S573;
        i_7 = _S574;
    }
    return d_1 + 0.026000000536441803f * sin(10.0f * _S567.x + 2.0f * _S567.y) * cos(6.0f * _S567.z - c_8.beat_0 * 0.5f);
}

fn field_0( p_19 : vec3<f32>,  c_9 : Patch_0,  crystal_0 : bool) -> f32
{
    var _S575 : f32;
    if(crystal_0)
    {
        _S575 = jewels_0(p_19, c_9);
    }
    else
    {
        _S575 = porcelain_0(p_19, c_9);
    }
    return _S575;
}

fn gradient_0( p_20 : vec3<f32>,  c_10 : Patch_0,  crystal_1 : bool) -> vec3<f32>
{
    const _S576 : vec3<f32> = vec3<f32>(0.0020000000949949026f, 0.0f, 0.0f);
    const _S577 : vec3<f32> = vec3<f32>(0.0f, 0.0020000000949949026f, 0.0f);
    const _S578 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0020000000949949026f);
    return normalize(vec3<f32>(field_0(p_20 + _S576, c_10, crystal_1) - field_0(p_20 - _S576, c_10, crystal_1), field_0(p_20 + _S577, c_10, crystal_1) - field_0(p_20 - _S577, c_10, crystal_1), field_0(p_20 + _S578, c_10, crystal_1) - field_0(p_20 - _S578, c_10, crystal_1)));
}

fn material_2( p_21 : vec3<f32>,  ray_9 : vec3<f32>,  c_11 : Patch_0,  crystal_2 : bool,  mist_1 : vec3<f32>) -> vec3<f32>
{
    var n_8 : vec3<f32> = gradient_0(p_21, c_11, crystal_2);
    var key_0 : vec3<f32> = normalize(vec3<f32>(-0.64999997615814209f, 0.85000002384185791f, 0.54000002145767212f));
    var rim_0 : f32 = pow(saturate(1.0f + dot(n_8, ray_9)), 2.0f);
    var ao_0 : f32 = saturate(field_0(p_21 + n_8 * vec3<f32>(0.14000000059604645f), c_11, crystal_2) / 0.14000000059604645f);
    var n_9 : vec3<f32>;
    var col_0 : vec3<f32>;
    if(crystal_2)
    {
        var ink_0 : vec3<f32> = mix(vec3<f32>(0.012000000104308128f, 0.68999999761581421f, 0.8399999737739563f), vec3<f32>(1.6000000238418579f, 0.34000000357627869f, 0.043999999761581421f), vec3<f32>(smoothstep(0.36000001430511475f, 0.8399999737739563f, sin(6.0f * p_21.y - c_11.beat_0 * 1.5700000524520874f + 2.0f * p_21.z))));
        var facet_0 : f32 = pow(saturate(dot(n_8, key_0) * 0.5f + 0.5f), 3.0f);
        var col_1 : vec3<f32> = ink_0 * vec3<f32>((0.054999999701976776f + 0.70999997854232788f * facet_0 + rim_0 * 1.7000000476837158f + 0.62999999523162842f * c_11.glow_1 * ao_0));
        var pair_1 : vec2<f32> = setting_0(p_21, c_11);
        var _S579 : f32 = pair_1.y;
        var _S580 : f32 = pair_1.x;
        if((_S579 < _S580))
        {
            n_9 = vec3<f32>(0.37000000476837158f, 0.49000000953674316f, 0.56000000238418579f) * vec3<f32>((0.090000003576278687f + facet_0 + 0.41999998688697815f * rim_0)) + ink_0 * vec3<f32>(0.17000000178813934f);
        }
        else
        {
            n_9 = col_1 + vec3<f32>(0.95999997854232788f, 0.63999998569488525f, 0.20999999344348907f) * vec3<f32>((1.0f - smoothstep(0.0f, 0.016000000759959221f, abs(_S580 - _S579))));
        }
        var col_2 : vec3<f32> = n_9 * vec3<f32>((0.15999999642372131f + 1.8400000333786011f * smoothstep(-0.52999997138977051f, 0.60000002384185791f, - dot(ray_9, p_21)))) + mist_1;
        n_9 = n_8;
        col_0 = col_2;
    }
    else
    {
        var q_8 : vec3<f32> = slipFrame_0(p_21, c_11);
        var _S581 : f32 = q_8.y;
        var _S582 : f32 = q_8.z;
        var _S583 : f32 = q_8.x;
        var _S584 : f32 = 7.0f * _S583 + 2.0f * _S581;
        var rings_1 : f32 = _S581 + 0.17000000178813934f * _S582 + 0.045000001788139343f * sin(_S584);
        var phase_2 : f32 = rings_1 * 123.0f + 1.2000000476837158f * sin(21.0f * rings_1);
        var _S585 : vec3<f32> = normalize(vec3<f32>(0.31999999284744263f * cos(_S584), 1.0f, 0.17000000178813934f));
        var grain_1 : vec3<f32> = _S585;
        var _S586 : vec2<f32> = rotate_0(_S585.xz, - c_11.beat_0 * 0.40999999642372131f - p_21.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_11.beat_0) + 0.47999998927116394f * c_11.tension_0));
        grain_1.x = _S586.x;
        grain_1.z = _S586.y;
        var resolve_0 : f32 = saturate(- dot(ray_9, n_8) * 1.7000000476837158f - 0.18000000715255737f);
        var n_10 : vec3<f32> = normalize(n_8 + grain_1 * vec3<f32>((0.043000001460313797f * cos(phase_2) * resolve_0 + 0.045000001788139343f * sin(rings_1 * 31.0f))));
        var light_7 : f32 = saturate(0.52999997138977051f + 0.56000000238418579f * dot(n_10, key_0));
        var slip_0 : f32 = smoothstep(0.25999999046325684f, 0.72000002861022949f, sin(8.0f * rings_1 + 0.94999998807907104f * sin(4.0f * _S583 - 3.0f * _S582)));
        var col_3 : vec3<f32> = mix(mix(vec3<f32>(0.27000001072883606f, 0.0060000000521540642f, 0.13699999451637268f), vec3<f32>(1.6200000047683716f, 0.51999998092651367f, 0.20999999344348907f), vec3<f32>((light_7 * light_7))), vec3<f32>(1.2200000286102295f, 0.73000001907348633f, 0.46000000834465027f) * vec3<f32>((0.17000000178813934f + 0.92000001668930054f * light_7)), vec3<f32>((slip_0 * 0.46000000834465027f))) * vec3<f32>((1.0f + 0.028000000864267349f * resolve_0 * sin(phase_2))) * vec3<f32>((0.18999999761581421f + 0.93000000715255737f * light_7)) * vec3<f32>((0.14000000059604645f + 0.92000001668930054f * ao_0)) + vec3<f32>(0.8399999737739563f, 0.51999998092651367f, 0.28999999165534973f) * vec3<f32>(pow(saturate(dot(reflect(ray_9, n_10), normalize(vec3<f32>(-0.2800000011920929f, 0.94999998807907104f, -0.2199999988079071f)))), 6.0f)) * vec3<f32>(ao_0) * vec3<f32>((0.34999999403953552f + 0.43999999761581421f * slip_0)) + vec3<f32>(0.090000003576278687f, 0.63999998569488525f, 1.1499999761581421f) * vec3<f32>(rim_0) * vec3<f32>((0.33000001311302185f + c_11.glow_1));
        n_9 = n_10;
        col_0 = col_3;
    }
    var r_2 : vec3<f32> = reflect(ray_9, n_9);
    var _S587 : f32 = saturate(dot(r_2, key_0));
    var _S588 : f32;
    if(crystal_2)
    {
        _S588 = 16.0f;
    }
    else
    {
        _S588 = 45.0f;
    }
    return col_0 + (vec3<f32>(pow(_S587, _S588)) * vec3<f32>(2.0f, 1.8700000047683716f, 1.3999999761581421f) + vec3<f32>(pow(saturate(dot(r_2, normalize(vec3<f32>(1.0f, 0.20000000298023224f, -0.47999998927116394f)))), 13.0f)) * vec3<f32>(0.38999998569488525f, 1.0f, 1.7999999523162842f)) * vec3<f32>((0.60000002384185791f + 1.6000000238418579f * c_11.glow_1));
}

struct StudySample_0
{
    @location(0) color_10 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

@fragment
fn study(@builtin(position) position_1 : vec4<f32>, @builtin(sample_index) sample_0 : u32) -> StudySample_0
{
    var hit_1 : bool;
    var c_12 : Patch_0 = Patch_x24init_0(frame_0.patchControls_0.x, frame_0.patchControls_0.y, frame_0.patchControls_0.z, frame_0.patchControls_0.w);
    var crystal_3 : bool = ((frame_0.optics_0.x) > 1.5f);
    var _S589 : vec2<f32>;
    if((sample_0 < u32(2)))
    {
        _S589 = vec2<f32>(0.25f, 0.64999997615814209f);
    }
    else
    {
        _S589 = vec2<f32>(0.64999997615814209f, -0.25f);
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
    var ndc_8 : vec2<f32> = (floor(position_1.xy) + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f) + _S589 * vec2<f32>(distance_1) * frame_0.motion_0.zw;
    var uv_6 : vec2<f32> = ndc_8 * vec2<f32>(frame_0.optics_0.z, 1.0f) / vec2<f32>(min(frame_0.optics_0.z, 0.5625f));
    var _S590 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S591 : vec4<f32> = Transform_apply_0(&(_S590), vec4<f32>(ndc_8, 0.5f, 1.0f));
    const center_3 : vec3<f32> = vec3<f32>(0.0f, 1.6499999761581421f, 0.0f);
    const flip_0 : vec3<f32> = vec3<f32>(1.0f, 1.0f, -1.0f);
    var ro_0 : vec3<f32> = (frame_0.eye_0.xyz - center_3) * flip_0;
    var ray_10 : vec3<f32> = normalize(_S591.xyz - frame_0.eye_0.xyz * vec3<f32>(_S591.w)) * flip_0;
    var bg_0 : vec3<f32>;
    if(crystal_3)
    {
        bg_0 = vec3<f32>(0.0010000000474974513f, 0.0040000001899898052f, 0.014000000432133675f);
    }
    else
    {
        bg_0 = vec3<f32>(0.02199999988079071f, 0.0060000000521540642f, 0.032000001519918442f);
    }
    var p_22 : vec3<f32>;
    if(crystal_3)
    {
        p_22 = vec3<f32>(0.0f, 0.071999996900558472f, 0.082000002264976501f);
    }
    else
    {
        p_22 = vec3<f32>(0.18999999761581421f, 0.024000000208616257f, 0.0099999997764825821f);
    }
    var bg_1 : vec3<f32> = bg_0 + p_22 * vec3<f32>(exp(-1.5f * length(uv_6 + vec2<f32>(0.5f, -0.6600000262260437f))));
    var nearest_0 : f32 = - dot(ro_0, ray_10);
    var foot_0 : vec3<f32> = ro_0 + vec3<f32>(nearest_0) * ray_10;
    var span2_0 : f32 = 2.7224998474121094f - dot(foot_0, foot_0);
    var halfChord_0 : f32 = sqrt(max(0.0f, span2_0));
    var _S592 : f32 = nearest_0 - halfChord_0;
    p_22 = ro_0;
    var i_8 : i32 = i32(0);
    distance_1 = _S592;
    var aura_0 : f32 = 0.0f;
    loop
    {
        if((span2_0 >= 0.0f))
        {
            var _S593 : i32;
            if(crystal_3)
            {
                _S593 = i32(160);
            }
            else
            {
                _S593 = i32(100);
            }
            hit_1 = (i_8 < _S593);
        }
        else
        {
            hit_1 = false;
        }
        if(hit_1)
        {
        }
        else
        {
            hit_1 = false;
            break;
        }
        var p_23 : vec3<f32> = ro_0 + vec3<f32>(distance_1) * ray_10;
        var d_2 : f32 = field_0(p_23, c_12, crystal_3);
        if((d_2 < 0.0010000000474974513f))
        {
            hit_1 = true;
            p_22 = p_23;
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
        var _S594 : f32;
        if(crystal_3)
        {
            _S594 = 0.46000000834465027f;
        }
        else
        {
            _S594 = 0.57999998331069946f;
        }
        var distance_2 : f32 = distance_1 + d_2 * _S594;
        if((distance_2 > (nearest_0 + halfChord_0)))
        {
            hit_1 = false;
            p_22 = p_23;
            aura_0 = aura_1;
            break;
        }
        var _S595 : i32 = i_8 + i32(1);
        p_22 = p_23;
        i_8 = _S595;
        distance_1 = distance_2;
        aura_0 = aura_1;
    }
    var mist_2 : vec3<f32> = vec3<f32>(aura_0) * vec3<f32>(0.019999999552965164f, 0.38999998569488525f, 0.56999999284744263f) * vec3<f32>((0.69999998807907104f + c_12.glow_1));
    var result_0 : StudySample_0;
    result_0.color_10 = vec4<f32>(bg_1 + mist_2, 0.0f);
    result_0.depth_0 = 1.0f;
    if(hit_1)
    {
        var _S596 : Transform_std140_0 = frame_0.camera_0;
        var _S597 : vec4<f32> = Transform_apply_0(&(_S596), vec4<f32>(center_3 + p_22 * flip_0, 1.0f));
        result_0.depth_0 = _S597.z / _S597.w;
        result_0.color_10 = vec4<f32>(material_2(p_22, ray_10, c_12, crystal_3, mist_2), 1.0f);
    }
    return result_0;
}

struct pixelOutput_13
{
    @location(0) output_14 : vec4<f32>,
};

struct pixelInput_13
{
    @location(0) point_18 : vec4<f32>,
    @location(1) normal_17 : vec4<f32>,
    @location(2) paint_17 : vec4<f32>,
    @location(3) station_10 : vec2<f32>,
    @location(4) transfer_9 : vec4<f32>,
};

@fragment
fn shadeTerrain( _S598 : pixelInput_13, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_13
{
    var _S599 : Surface_0;
    _S599.clip_0 = clip_10;
    _S599.point_2 = _S598.point_18;
    _S599.normal_2 = _S598.normal_17;
    _S599.paint_0 = _S598.paint_17;
    _S599.station_1 = _S598.station_10;
    _S599.transfer_0 = _S598.transfer_9;
    if(((dot(_S599.normal_2.xyz, _S599.normal_2.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S599.point_2[i32(3)] = select(24.0f, 25.0f, ((_S599.point_2.w) > 24.5f));
    var _S600 : vec3<f32> = _S599.point_2.xyz;
    var _S601 : vec3<f32> = frame_0.eye_0.xyz;
    var _S602 : pixelOutput_13 = pixelOutput_13( vec4<f32>(aerial_0(mist_0(shadeMaterial_0(_S599, _S601, vec4<f32>(0.0f), frame_0.motion_0.w), _S601 - _S600), _S600), 0.0f) );
    return _S602;
}

struct pixelOutput_14
{
    @location(0) output_15 : vec4<f32>,
};

struct pixelInput_14
{
    @location(0) point_19 : vec4<f32>,
    @location(1) normal_18 : vec4<f32>,
    @location(2) paint_18 : vec4<f32>,
    @location(3) station_11 : vec2<f32>,
    @location(4) transfer_10 : vec4<f32>,
};

@fragment
fn shadeLake( _S603 : pixelInput_14, @builtin(position) clip_11 : vec4<f32>) -> pixelOutput_14
{
    var _S604 : Surface_0;
    _S604.clip_0 = clip_11;
    _S604.point_2 = _S603.point_19;
    _S604.normal_2 = _S603.normal_18;
    _S604.paint_0 = _S603.paint_18;
    _S604.station_1 = _S603.station_11;
    _S604.transfer_0 = _S603.transfer_10;
    if(((dot(_S604.normal_2.xyz, _S604.normal_2.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S604.point_2[i32(3)] = 1.3999999761581421f;
    var _S605 : pixelOutput_14 = pixelOutput_14( shadeWater_0(_S604, true) );
    return _S605;
}

struct pixelOutput_15
{
    @location(0) output_16 : vec4<f32>,
};

struct pixelInput_15
{
    @location(0) point_20 : vec4<f32>,
    @location(1) normal_19 : vec4<f32>,
    @location(2) paint_19 : vec4<f32>,
    @location(3) station_12 : vec2<f32>,
    @location(4) transfer_11 : vec4<f32>,
};

@fragment
fn shadeDry( _S606 : pixelInput_15, @builtin(position) clip_12 : vec4<f32>) -> pixelOutput_15
{
    var _S607 : Surface_0 = Surface_0( clip_12, _S606.point_20, _S606.normal_19, _S606.paint_19, _S606.station_12, _S606.transfer_11 );
    var _S608 : vec3<f32> = _S606.normal_19.xyz;
    if(((dot(_S608, _S608)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S609 : vec3<f32> = _S606.point_20.xyz;
    var _S610 : vec3<f32> = frame_0.eye_0.xyz;
    var _S611 : bool;
    if(((frame_0.optics_0.y) > 2.5f))
    {
        _S611 = ((abs(_S606.point_20.w - 30.0f)) < 0.5f);
    }
    else
    {
        _S611 = false;
    }
    var _S612 : f32;
    if(_S611)
    {
        var _S613 : vec3<f32> = solid_0(_S607, _S610);
        if(publishesDepth_0())
        {
            _S612 = - clip_12.w;
        }
        else
        {
            _S612 = 0.0f;
        }
        var _S614 : pixelOutput_15 = pixelOutput_15( vec4<f32>(_S613, _S612) );
        return _S614;
    }
    var _S615 : vec3<f32> = aerial_0(mist_0(solid_0(_S607, _S610), _S610 - _S609), _S609);
    if(((abs(_S606.point_20.w - 5.0f)) < 0.5f))
    {
        _S612 = clip_12.w;
    }
    else
    {
        if(publishesDepth_0())
        {
            _S612 = - clip_12.w;
        }
        else
        {
            _S612 = 0.0f;
        }
    }
    var _S616 : pixelOutput_15 = pixelOutput_15( vec4<f32>(_S615, _S612) );
    return _S616;
}
