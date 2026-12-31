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
    var _S28 : bool;
    if(((*pose_2).translation_0.w) == 0.0f)
    {
        if((_S25.w) == 15.0f)
        {
            s_1.station_1[i32(0)] = (*pose_2).right_0.x;
            if(((_S27.w) < -0.5f))
            {
                _S27[i32(3)] = _S27[i32(3)] - (*pose_2).right_0.y;
            }
        }
        else
        {
            if((_S25.w) == 10.0f)
            {
                _S28 = (all((((_S27.xyz) < vec3<f32>(-0.5f)))));
            }
            else
            {
                _S28 = false;
            }
            if(_S28)
            {
                _S27[i32(3)] = _S27[i32(3)] + (*pose_2).right_0.y;
            }
        }
    }
    s_1.transfer_0 = vec4<f32>(0.0f);
    if(((_S26.w) <= -128.0f))
    {
        var code_0 : u32 = u32(- _S26.w - 128.0f);
        _S26[i32(3)] = f32((code_0 & (u32(255)))) * 0.0099999997764825821f;
        var light_1 : vec3<f32> = vec3<f32>(f32((((code_0 >> (u32(14)))) & (u32(7)))), f32((((code_0 >> (u32(11)))) & (u32(7)))), f32((((code_0 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_1.transfer_0 = vec4<f32>(light_1 * light_1, f32((code_0 >> (u32(17)))) / 127.0f);
    }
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
    var _S42 : bool;
    if((_S37.translation_1.w) == 0.0f)
    {
        if((_S39.w) == 15.0f)
        {
            s_2.station_1[i32(0)] = _S37.right_2.x;
            if(((_S41.w) < -0.5f))
            {
                _S41[i32(3)] = _S41[i32(3)] - _S37.right_2.y;
            }
        }
        else
        {
            if((_S39.w) == 10.0f)
            {
                _S42 = (all((((_S41.xyz) < vec3<f32>(-0.5f)))));
            }
            else
            {
                _S42 = false;
            }
            if(_S42)
            {
                _S41[i32(3)] = _S41[i32(3)] + _S37.right_2.y;
            }
        }
    }
    s_2.transfer_0 = vec4<f32>(0.0f);
    if(((_S40.w) <= -128.0f))
    {
        var code_1 : u32 = u32(- _S40.w - 128.0f);
        _S40[i32(3)] = f32((code_1 & (u32(255)))) * 0.0099999997764825821f;
        var light_2 : vec3<f32> = vec3<f32>(f32((((code_1 >> (u32(14)))) & (u32(7)))), f32((((code_1 >> (u32(11)))) & (u32(7)))), f32((((code_1 >> (u32(8)))) & (u32(7))))) / vec3<f32>(7.0f);
        s_2.transfer_0 = vec4<f32>(light_2 * light_2, f32((code_1 >> (u32(17)))) / 127.0f);
    }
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

fn panelContact_0( handle_0 : f32,  p_9 : vec2<f32>) -> f32
{
    var base_0 : u32 = u32(round(frame_0.equipmentFinish_0.w)) * u32(12) + u32(round(- handle_0)) - u32(1);
    var _S133 : u32 = u32(contactWords_0[base_0].x);
    var shade_0 : f32 = 0.0f;
    var i_2 : u32 = u32(0);
    loop
    {
        if((i_2 < _S133))
        {
        }
        else
        {
            break;
        }
        var _S134 : u32 = u32(2) * i_2;
        var _S135 : vec4<f32> = contactWords_0[base_0 + u32(1) + _S134];
        var _S136 : vec2<f32> = max(abs(p_9 - _S135.xy) - _S135.zw, vec2<f32>(0.0f));
        var _S137 : f32 = contactWords_0[base_0 + u32(2) + _S134].x;
        var _S138 : f32 = max(shade_0, 0.61000001430511475f * exp2(- dot(_S136, _S136) / max(1.0f, _S137 * _S137 * 0.34999999403953552f)));
        var _S139 : u32 = i_2 + u32(1);
        shade_0 = _S138;
        i_2 = _S139;
    }
    return 1.0f - shade_0;
}

fn deckContact_0( receiver_0 : u32,  p_10 : vec2<f32>,  r_0 : vec3<f32>) -> f32
{
    var _S140 : vec2<f32> = r_0.xz / vec2<f32>(max(0.25f, r_0.y));
    var _S141 : f32 = 1.0f / max(9.9999997473787516e-05f, dot(_S140, _S140));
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
        var _S142 : vec4<f32> = contactWords_0[receiver_0 * u32(12) + u32(i_3)];
        var _S143 : vec2<f32> = p_10 - _S142.xy;
        var _S144 : bool;
        if(((_S142.z) > 0.0f))
        {
            _S144 = (all((((abs(_S143)) < (_S142.zw + vec2<f32>(50.0f))))));
        }
        else
        {
            _S144 = false;
        }
        if(_S144)
        {
            var _S145 : vec2<f32> = _S142.zw;
            var _S146 : vec2<f32> = vec2<f32>(0.0f);
            var _S147 : vec2<f32> = max(abs(_S143) - _S145, _S146);
            var _S148 : vec2<f32> = max(abs(_S143 + vec2<f32>(clamp(- dot(_S143, _S140) * _S141, 4.25f, 10.350000381469727f)) * _S140) - _S145, _S146);
            shade_1 = max(shade_1, 0.20000000298023224f * exp2(- dot(_S147, _S147) / 8.0f) + 0.76999998092651367f * exp2(- dot(_S148, _S148) / 6.0f));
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
        var _S149 : vec4<f32> = contactWords_0[receiver_0 * u32(12) + u32(i32(5) + j_0)];
        var _S150 : f32 = max(0.0f, length(p_10 - _S149.xy) - _S149.z);
        var _S151 : f32 = _S149.w;
        if((_S151 > 0.0f))
        {
            shade_1 = max(shade_1, 0.34999999403953552f * exp2(- _S150 * 8.0f / _S151));
        }
        j_0 = j_0 + i32(1);
    }
    return 1.0f - shade_1;
}

fn bankContact_0( receiver_1 : u32,  p_11 : vec2<f32>) -> f32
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
        var _S152 : u32 = receiver_1 * u32(12);
        var _S153 : vec4<f32> = contactWords_0[_S152 + u32(i32(9) + i_4)];
        var _S154 : vec2<f32> = _S153.zw;
        if((all((((abs(_S154)) > vec2<f32>(0.0f))))))
        {
            var _S155 : vec2<f32>;
            if(i_4 == i32(0))
            {
                _S155 = contactWords_0[_S152 + u32(11)].xy;
            }
            else
            {
                _S155 = contactWords_0[_S152 + u32(11)].zw;
            }
            var _S156 : vec2<f32> = p_11 - _S153.xy;
            var _S157 : vec2<f32> = vec2<f32>(0.0f);
            var _S158 : vec2<f32> = max(abs(_S156 - clamp(round(_S156 / _S154), _S157, vec2<f32>(3.0f)) * _S154) - _S155, _S157);
            shade_2 = max(shade_2, 0.4699999988079071f * exp2(- dot(_S158, _S158) / 26.0f));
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
    var _S159 : LightPlane_0;
    _S159.centre_0 = centre_1;
    _S159.axis_0 = axis_1;
    _S159.right_4 = right_5;
    _S159.up_4 = up_5;
    return _S159;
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
    var _S160 : vec3<f32> = light_3.centre_2 * vec3<f32>(1.0f, 1.0f, zSign_0);
    var _S161 : vec3<f32> = normalize(_S160 - vec3<f32>(0.0f, 99.0f, 8.0f * zSign_0));
    var _S162 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S161));
    return LightPlane_x24init_0(_S160, _S161, _S162, cross(_S161, _S162));
}

fn panelFlux_0( light_4 : Panel_0,  club_1 : f32) -> vec3<f32>
{
    return mix(light_4.studio_0, light_4.club_0, vec3<f32>(club_1));
}

fn fittedPanel_0( p_12 : vec3<f32>,  r_1 : vec3<f32>,  light_5 : Panel_0,  blur_0 : f32,  club_2 : f32) -> vec3<f32>
{
    var _S163 : LightPlane_0 = panelPlane_0(light_5, -1.0f);
    var _S164 : f32 = dot(_S163.centre_0 - p_12, _S163.axis_0) / max(0.0099999997764825821f, dot(r_1, _S163.axis_0));
    var _S165 : vec3<f32> = p_12 + r_1 * vec3<f32>(_S164) - _S163.centre_0;
    var _S166 : f32 = max(1.0f, blur_0 * _S164);
    var _S167 : vec2<f32> = vec2<f32>(1.0f) - smoothstep(vec2<f32>(- _S166), vec2<f32>(_S166), abs(vec2<f32>(dot(_S165, _S163.right_4), dot(_S165, _S163.up_4))) - vec2<f32>(0.5f) * light_5.size_0);
    var _S168 : f32 = _S167.x * _S167.y * saturate(_S164 * 0.0099999997764825821f);
    if(club_2 == 0.0f)
    {
        return vec3<f32>(_S168);
    }
    return vec3<f32>(_S168) * (panelFlux_0(light_5, club_2) / light_5.studio_0);
}

fn cellHash_0( cell_0 : vec2<i32>) -> u32
{
    var h_4 : u32 = ((u32(cell_0.x) * u32(2654435769)) ^ ((u32(cell_0.y) * u32(2246822507))));
    var h_5 : u32 = ((h_4 ^ (((h_4 >> (u32(16))))))) * u32(2146121005);
    var h_6 : u32 = ((h_5 ^ (((h_5 >> (u32(15))))))) * u32(2221713035);
    return (h_6 ^ (((h_6 >> (u32(16))))));
}

fn hash2_0( p_13 : vec2<f32>) -> f32
{
    var q_3 : vec3<f32> = fract(p_13.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_4 : vec3<f32> = q_3 + vec3<f32>(dot(q_3, q_3.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_4.x + q_4.y) * q_4.z);
}

fn noise2_0( p_14 : vec2<f32>) -> f32
{
    var i_5 : vec2<f32> = floor(p_14);
    var f_0 : vec2<f32> = fract(p_14);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S169 : f32 = f_1.x;
    return mix(mix(hash2_0(i_5), hash2_0(i_5 + vec2<f32>(1.0f, 0.0f)), _S169), mix(hash2_0(i_5 + vec2<f32>(0.0f, 1.0f)), hash2_0(i_5 + vec2<f32>(1.0f)), _S169), f_1.y);
}

fn walnut_0( p_15 : vec3<f32>) -> vec4<f32>
{
    var _S170 : f32 = p_15.y;
    var x_2 : f32 = p_15.x + _S170 * 0.34999999403953552f;
    var z_1 : f32 = p_15.z + _S170 * 0.75999999046325684f;
    var r_2 : f32 = length(vec2<f32>(x_2 * 0.065999999642372131f, z_1 - 119.0f + (noise2_0(vec2<f32>(x_2 * 0.0080000003799796104f, z_1 * 0.017999999225139618f)) * 15.0f + noise2_0(vec2<f32>(x_2 * 0.024000000208616257f, z_1 * 0.05000000074505806f)) * 2.4000000953674316f)));
    var phase_0 : f32 = r_2 * 3.25f + noise2_0(vec2<f32>(x_2 * 0.05000000074505806f, z_1 * 0.25f)) * 1.2999999523162842f;
    var ring_0 : f32 = 0.5f + 0.5f * cos(phase_0) * (1.0f - smoothstep(1.2000000476837158f, 4.5f, (fwidth((phase_0)))));
    var t_2 : f32 = saturate(0.23000000417232513f + 0.4699999988079071f * noise2_0(vec2<f32>(x_2 * 0.013000000268220901f, r_2 * 0.27500000596046448f)) + 0.2199999988079071f * ring_0 - 0.18000000715255737f * pow(ring_0, 9.0f) + 0.20000000298023224f * (noise2_0(vec2<f32>(x_2 * 0.079999998211860657f, r_2 * 3.0999999046325684f)) - 0.5f));
    return vec4<f32>(mix(vec3<f32>(0.048999998718500137f, 0.012000000104308128f, 0.0060000000521540642f), vec3<f32>(0.54000002145767212f, 0.21600000560283661f, 0.061000000685453415f), vec3<f32>((t_2 * t_2))), 0.49000000953674316f - 0.2199999988079071f * t_2);
}

fn surface_1( localMM_0 : vec3<f32>,  base_1 : vec3<f32>,  weights_0 : vec2<f32>) -> vec4<f32>
{
    var grain_1 : vec4<f32> = walnut_0(localMM_0);
    var _S171 : f32 = max(base_1.x, max(base_1.y, base_1.z));
    var wood_0 : vec4<f32>;
    if((_S171 < 0.0060000000521540642f))
    {
        wood_0 = vec4<f32>(0.008999999612569809f, 0.0030000000260770321f, 0.0010000000474974513f, 0.60000002384185791f);
    }
    else
    {
        if((_S171 < 0.013000000268220901f))
        {
            wood_0 = grain_1 * vec4<f32>(0.25f, 0.2800000011920929f, 0.31000000238418579f, 1.0f);
        }
        else
        {
            if((_S171 < 0.05000000074505806f))
            {
                wood_0 = grain_1;
            }
            else
            {
                if((_S171 < 0.56000000238418579f))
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
    var _S172 : vec3<f32>;
    if((_S171 > 0.56000000238418579f))
    {
        _S172 = vec3<f32>(0.039999999105930328f, 0.72000002861022949f, 0.93999999761581421f);
    }
    else
    {
        _S172 = vec3<f32>(0.0020000000949949026f, 0.004999999888241291f, 0.017999999225139618f);
    }
    return mix(vec4<f32>(base_1, 0.5f), mix(wood_0, vec4<f32>(_S172, 0.41999998688697815f), vec4<f32>(weights_0.y)), vec4<f32>(weights_0.x));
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
    var _S173 : Reflectance_0;
    _S173.f0_0 = f0_1;
    _S173.diffuse_0 = diffuse_1;
    return _S173;
}

fn metallicWorkflow_0( base_2 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_2, vec3<f32>(metal_0)), base_2 * vec3<f32>((1.0f - metal_0)));
}

fn equipment_0( s_5 : Surface_0,  r_3 : vec3<f32>,  shadow_1 : f32,  response_0 : ptr<function, vec4<f32>>,  pixelHeight_3 : f32) -> vec3<f32>
{
    (*response_0) = vec4<f32>(0.0f, 0.0f, 0.0f, 0.11999999731779099f);
    var _S174 : f32 = s_5.point_2.w;
    var _S175 : f32 = 0.80000001192092896f + 0.20000000298023224f * shadow_1;
    var layer_0 : vec4<f32>;
    var occlusion_0 : f32;
    if((_S174 > 14.5f))
    {
        var _S176 : vec3<f32> = s_5.paint_0.xyz;
        var _S177 : f32 = s_5.paint_0.w;
        var _S178 : u32 = u32(round(s_5.station_1.x));
        if((_S177 < -0.5f))
        {
            occlusion_0 = panelContact_0(_S177, _S176.xz);
        }
        else
        {
            if((_S177 < 0.5f))
            {
                occlusion_0 = deckContact_0(_S178, _S176.xz, r_3);
            }
            else
            {
                if((_S177 < 1.5f))
                {
                    occlusion_0 = bankContact_0(_S178, _S176.xz);
                }
                else
                {
                    occlusion_0 = 1.0f;
                }
            }
        }
        var _S179 : vec3<f32>;
        if((_S177 > 1.5f))
        {
            var _S180 : f32 = saturate(s_5.normal_2.y);
            if((_S177 > 3.5f))
            {
                _S179 = vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.43999999761581421f);
            }
            else
            {
                if((_S177 > 2.5f))
                {
                    _S179 = vec3<f32>(0.020999999716877937f, 0.02199999988079071f, 0.024000000208616257f);
                }
                else
                {
                    _S179 = vec3<f32>(0.15000000596046448f, 0.15000000596046448f, 0.16300000250339508f);
                }
            }
            (*response_0) = vec4<f32>(_S179 * vec3<f32>(occlusion_0), 0.12999999523162842f);
            var _S181 : f32 = frame_0.equipmentFinish_0.z;
            var _S182 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
            var _S183 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
            var _S184 : Panel_0 = Panel_0( _S182, _S183, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
            return vec3<f32>((_S175 * occlusion_0 * (0.2800000011920929f + 0.72000002861022949f * _S180))) * (_S179 + vec3<f32>(0.14000000059604645f) * fittedPanel_0(_S176, r_3, _S184, 0.54000002145767212f, _S181));
        }
        var _S185 : f32 = f32(((cellHash_0(vec2<i32>(i32(floor(_S176.z * 4.0f)), i32(0)))) >> (u32(8)))) / 1.6777216e+07f;
        var _S186 : f32 = smoothstep(0.079999998211860657f, 0.34999999403953552f, s_5.clip_0.w * 0.0010000000474974513f / pixelHeight_3);
        var _S187 : vec2<f32> = frame_0.equipmentFinish_0.xy;
        var _S188 : f32 = _S187.x;
        var _S189 : f32 = _S187.y;
        var _S190 : f32 = max(_S188, _S189);
        var _S191 : bool = (_S177 > 0.5f);
        if(_S191)
        {
            _S179 = vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f);
        }
        else
        {
            _S179 = vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f);
        }
        var _S192 : vec4<f32> = vec4<f32>(_S179, 0.5f);
        var _S193 : bool = (_S190 > 0.0f);
        if(_S193)
        {
            layer_0 = surface_1(_S176, _S179, vec2<f32>(_S190, _S189));
        }
        else
        {
            layer_0 = _S192;
        }
        var _S194 : f32 = mix(0.8399999737739563f * s_5.normal_2.w + 0.054999999701976776f * (_S185 - 0.5f) * _S186, layer_0.w, _S188);
        var _S195 : vec3<f32> = layer_0.xyz;
        (*response_0) = vec4<f32>(_S195 * vec3<f32>(occlusion_0), max(0.035000000149011612f, _S194 * 0.20000000298023224f));
        var _S196 : f32 = frame_0.equipmentFinish_0.z;
        var _S197 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S198 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S199 : Panel_0 = Panel_0( _S197, _S198, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S200 : vec3<f32> = fittedPanel_0(_S176, r_3, _S199, _S194, _S196);
        var _S201 : f32 = frame_0.equipmentFinish_0.z;
        var _S202 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S203 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S204 : Panel_0 = Panel_0( _S202, _S203, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S205 : vec3<f32> = fittedPanel_0(_S176, r_3, _S204, _S194, _S201);
        var _S206 : f32 = frame_0.equipmentFinish_0.z;
        var _S207 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S208 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S209 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S210 : Panel_0 = Panel_0( _S207, _S208, _S209, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S211 : vec3<f32> = fittedPanel_0(_S176, r_3, _S210, _S194, _S206);
        var _S212 : f32 = frame_0.equipmentFinish_0.z;
        var _S213 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S214 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S215 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S216 : Panel_0 = Panel_0( _S213, _S214, _S215, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S217 : vec3<f32> = fittedPanel_0(_S176, r_3, _S216, _S194, _S212);
        if(_S193)
        {
            if(_S191)
            {
                _S179 = vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S200 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S205 + vec3<f32>(0.47999998927116394f) * _S211 + vec3<f32>(0.090000003576278687f) * _S217;
            }
            else
            {
                _S179 = vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S200 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S205 + vec3<f32>(0.9100000262260437f) * _S211 + vec3<f32>(0.10999999940395355f) * _S217;
            }
            var _S218 : vec3<f32> = vec3<f32>(1.0f);
            return vec3<f32>((_S175 * occlusion_0)) * (_S195 + _S179 * mix(_S218, vec3<f32>(0.37000000476837158f, 0.27000001072883606f, 0.18000000715255737f), vec3<f32>(_S188)) * mix(_S218, vec3<f32>(0.11999999731779099f, 0.75f, 1.0f), vec3<f32>(_S189)));
        }
        if(_S191)
        {
            return vec3<f32>((_S175 * occlusion_0)) * (vec3<f32>(0.041999999433755875f, 0.046000000089406967f, 0.048999998718500137f) + vec3<f32>(0.1550000011920929f, 0.14000000059604645f, 0.11999999731779099f) * _S200 + vec3<f32>(0.47999998927116394f, 0.54000002145767212f, 0.61000001430511475f) * _S205 + vec3<f32>(0.47999998927116394f) * _S211 + vec3<f32>(0.090000003576278687f) * _S217);
        }
        return vec3<f32>((_S175 * occlusion_0)) * (vec3<f32>(0.020999999716877937f, 0.024000000208616257f, 0.027000000700354576f) + vec3<f32>(0.25999999046325684f, 0.23999999463558197f, 0.20999999344348907f) * _S200 + vec3<f32>(0.87999999523162842f, 0.99000000953674316f, 1.1499999761581421f) * _S205 + vec3<f32>(0.9100000262260437f) * _S211 + vec3<f32>(0.10999999940395355f) * _S217);
    }
    var _S219 : bool = (_S174 > 13.5f);
    var _S220 : bool;
    if(_S219)
    {
        _S220 = true;
    }
    else
    {
        if((_S174 > 11.5f))
        {
            _S220 = (_S174 < 12.5f);
        }
        else
        {
            _S220 = false;
        }
    }
    if(_S220)
    {
        var _S221 : vec2<f32> = abs(s_5.paint_0.xy * vec2<f32>(2.0f) - vec2<f32>(1.0f));
        var _S222 : f32 = 1.0f - diffuserEdge_0(_S221, 0.60000002384185791f, 1.0f);
        var _S223 : f32 = saturate(s_5.normal_2.y);
        if(_S219)
        {
            var _S224 : f32 = exp(-2.0f * dot(_S221, _S221));
            var _S225 : vec3<f32> = vec3<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S223));
            (*response_0) = vec4<f32>(0.13699999451637268f, 0.15199999511241913f, 0.20499999821186066f, 0.14000000059604645f);
            return _S225 + vec3<f32>(0.054000001400709152f, 0.075000002980232239f, 0.2800000011920929f) * vec3<f32>(s_5.paint_0.w) * vec3<f32>((0.5f + 0.20999999344348907f * _S222 + 0.28999999165534973f * _S224));
        }
        var _S226 : vec3<f32> = vec3<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f) * vec3<f32>((0.94999998807907104f + 0.05000000074505806f * shadow_1)) * vec3<f32>((0.47999998927116394f + 0.51999998092651367f * _S223));
        (*response_0) = vec4<f32>(0.43999999761581421f, 0.2199999988079071f, 0.10000000149011612f, 0.15999999642372131f);
        return _S226 + vec3<f32>(0.55000001192092896f, 0.15999999642372131f, 0.070000000298023224f) * vec3<f32>(s_5.paint_0.w) * vec3<f32>((0.51999998092651367f + 0.47999998927116394f * _S222));
    }
    if((_S174 > 12.5f))
    {
        var _S227 : vec3<f32> = s_5.paint_0.xyz * vec3<f32>(0.56999999284744263f) + vec3<f32>(0.045000001788139343f);
        (*response_0) = vec4<f32>(_S227, 0.11999999731779099f);
        return vec3<f32>(_S175) * _S227 + vec3<f32>(0.85000002384185791f, 0.46000000834465027f, 0.052000001072883606f) * vec3<f32>(s_5.paint_0.w);
    }
    var _S228 : f32 = saturate(_S174 - 10.0f);
    if((_S174 > 11.0f))
    {
        var _S229 : f32 = s_5.paint_0.x;
        var _S230 : f32 = r_3.y;
        if((_S230 < 0.0f))
        {
            occlusion_0 = 177.80000305175781f - s_5.paint_0.y;
        }
        else
        {
            occlusion_0 = s_5.paint_0.y;
        }
        var _S231 : vec3<f32> = vec3<f32>(_S229, occlusion_0, s_5.paint_0.z);
        var _S232 : vec3<f32> = vec3<f32>(r_3.x, abs(_S230), r_3.z);
        var _S233 : f32 = frame_0.equipmentFinish_0.z;
        var _S234 : vec3<f32> = vec3<f32>(-280.0f, 480.0f, 130.0f);
        var _S235 : vec2<f32> = vec2<f32>(360.0f, 240.0f);
        var _S236 : Panel_0 = Panel_0( _S234, _S235, vec3<f32>(3.2000000476837158f) * vec3<f32>(1.0f, 0.9100000262260437f, 0.75999999046325684f), vec3<f32>(0.51999998092651367f) * vec3<f32>(0.2800000011920929f, 0.31999999284744263f, 1.0f) );
        var _S237 : vec3<f32> = fittedPanel_0(_S231, _S232, _S236, 0.23999999463558197f, _S233);
        var _S238 : f32 = frame_0.equipmentFinish_0.z;
        var _S239 : vec3<f32> = vec3<f32>(230.0f, 290.0f, -330.0f);
        var _S240 : vec2<f32> = vec2<f32>(460.0f, 45.0f);
        var _S241 : Panel_0 = Panel_0( _S239, _S240, vec3<f32>(3.7000000476837158f) * vec3<f32>(0.74000000953674316f, 0.86000001430511475f, 1.0f), vec3<f32>(3.7999999523162842f) * vec3<f32>(1.0f, 0.02500000037252903f, 0.12999999523162842f) );
        var _S242 : vec3<f32> = fittedPanel_0(_S231, _S232, _S241, 0.2199999988079071f, _S238);
        var _S243 : f32 = frame_0.equipmentFinish_0.z;
        var _S244 : vec3<f32> = vec3<f32>(-320.0f, 220.0f, -170.0f);
        var _S245 : vec2<f32> = vec2<f32>(320.0f, 24.0f);
        var _S246 : vec3<f32> = vec3<f32>(1.7999999523162842f);
        var _S247 : Panel_0 = Panel_0( _S244, _S245, _S246, vec3<f32>(3.5999999046325684f) * vec3<f32>(0.012000000104308128f, 0.62000000476837158f, 1.0f) );
        var _S248 : vec3<f32> = fittedPanel_0(_S231, _S232, _S247, 0.18999999761581421f, _S243);
        var _S249 : f32 = frame_0.equipmentFinish_0.z;
        var _S250 : vec3<f32> = vec3<f32>(180.0f, 290.0f, 320.0f);
        var _S251 : vec2<f32> = vec2<f32>(400.0f, 220.0f);
        var _S252 : vec3<f32> = vec3<f32>(0.85000002384185791f, 0.92000001668930054f, 1.0f);
        var _S253 : Panel_0 = Panel_0( _S250, _S251, _S252, vec3<f32>(0.55000001192092896f) * vec3<f32>(0.38999998569488525f, 0.18000000715255737f, 1.0f) );
        var _S254 : f32 = mix(0.34000000357627869f, 1.0f, smoothstep(-0.11999999731779099f, 0.11999999731779099f, _S230));
        var _S255 : vec3<f32> = vec3<f32>(1.7999999523162842f, 1.6399999856948853f, 1.3600000143051147f) * _S237 + vec3<f32>(2.2999999523162842f, 2.7000000476837158f, 3.0999999046325684f) * _S242 + vec3<f32>(1.6499999761581421f) * _S248 + vec3<f32>(0.80000001192092896f) * fittedPanel_0(_S231, _S232, _S253, 0.25999999046325684f, _S249);
        (*response_0) = vec4<f32>(0.059999998658895493f, 0.061000000685453415f, 0.063000001013278961f, 0.045000001788139343f);
        return vec3<f32>(_S175) * vec3<f32>(0.57099997997283936f, 0.58399999141693115f, 0.59700000286102295f) * (vec3<f32>(0.10499999672174454f) + vec3<f32>(_S254) * _S255);
    }
    var _S256 : f32 = s_5.normal_2.w;
    var _S257 : f32 = 0.10499999672174454f + pow(saturate(dot(r_3, normalize(vec3<f32>(-0.60000002384185791f, 0.80000001192092896f, -0.30000001192092896f)))), 10.0f) + 1.3999999761581421f * pow(saturate(dot(r_3, normalize(vec3<f32>(0.64999997615814209f, 0.5f, 0.89999997615814209f)))), 18.0f) + 0.60000002384185791f * pow(saturate(dot(r_3, normalize(vec3<f32>(0.60000002384185791f, 0.60000002384185791f, -0.89999997615814209f)))), 14.0f) + 1.7999999523162842f * pow(abs(dot(r_3, normalize(vec3<f32>(0.87000000476837158f, 0.0f, 0.5f)))), 10.0f / _S256);
    if((all((((s_5.paint_0.xyz) < vec3<f32>(-0.5f))))))
    {
        layer_0 = contactWords_0[u32(round(frame_0.equipmentFinish_0.w)) * u32(12) + u32(round(s_5.paint_0.w))];
    }
    else
    {
        layer_0 = s_5.paint_0;
    }
    var _S258 : vec3<f32> = layer_0.xyz;
    var _S259 : Reflectance_0 = metallicWorkflow_0(_S258, _S228);
    var _S260 : vec3<f32> = _S259.diffuse_0 * vec3<f32>((0.31999999284744263f + 0.62000000476837158f * saturate(s_5.normal_2.y)));
    (*response_0) = vec4<f32>(_S259.diffuse_0, max(0.039999999105930328f, _S256 * 0.23000000417232513f));
    return vec3<f32>(_S175) * (_S260 + _S259.f0_0 * vec3<f32>(_S257)) + _S258 * vec3<f32>(layer_0.w);
}

fn localLighting_0( p_16 : vec3<f32>,  n_5 : vec3<f32>,  r_4 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_1 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S261 : vec3<f32> = vec3<f32>(0.0f);
    var i_6 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S261;
    loop
    {
        if((i_6 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S262 : StripLight_std430_0 = strips_1[i_6];
        var _S263 : bool;
        if(generalOnly_0)
        {
            _S263 = (_S262.radiance_0.w) == 0.0f;
        }
        else
        {
            _S263 = false;
        }
        if(_S263)
        {
            i_6 = i_6 + u32(1);
            continue;
        }
        var _S264 : vec3<f32> = _S262.center_1.xyz - p_16;
        var _S265 : f32 = dot(_S264, _S264);
        var _S266 : f32 = max(_S265, 0.0099999997764825821f);
        var _S267 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S266);
        if((_S267 <= 0.0f))
        {
            i_6 = i_6 + u32(1);
            continue;
        }
        if((_S262.radiance_0.w) == 2.0f)
        {
            var _S268 : vec3<f32> = _S264 * vec3<f32>(inverseSqrt(max(_S265, 1.00000001335143196e-10f)));
            var _S269 : f32 = _S262.across_0.w;
            var _S270 : f32 = _S269 * _S269;
            var _S271 : f32 = max(max(_S265, _S270), 9.99999993922529029e-09f);
            var _S272 : f32 = blur_1 * blur_1 + _S270 / _S271;
            var _S273 : f32 = _S272 + (1.0f - saturate(dot(r_4, _S268)));
            sum_0 = sum_0 + _S262.radiance_0.xyz * vec3<f32>((_S267 * saturate(dot(n_5, _S268)) * 0.31830999255180359f / _S271)) * (albedo_0 + vec3<f32>((0.5f * fresnel_0 * (_S272 / (_S273 * _S273)))));
            i_6 = i_6 + u32(1);
            continue;
        }
        var _S274 : f32 = _S264.y;
        if((_S274 <= 0.0f))
        {
            i_6 = i_6 + u32(1);
            continue;
        }
        var _S275 : f32 = _S262.center_1.w;
        var _S276 : f32 = _S262.across_0.w;
        var _S277 : vec2<f32> = vec2<f32>(_S275, _S276);
        var light_6 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_5, _S264) * _S274 / _S266) * (4.0f * _S275 * _S276 / _S266) * 0.31830999255180359f));
        var _S278 : f32 = r_4.y;
        var light_7 : vec3<f32>;
        if((_S278 > 0.10000000149011612f))
        {
            var _S279 : f32 = _S274 / _S278;
            var _S280 : vec3<f32> = r_4 * vec3<f32>(_S279) - _S264;
            var _S281 : vec3<f32> = _S262.across_0.xyz;
            var _S282 : vec2<f32> = vec2<f32>(dot(_S280, _S281), dot(_S280, cross(_S281, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S283 : f32 = max(0.035000000149011612f, _S279 * blur_1);
            var _S284 : vec2<f32> = vec2<f32>(- _S283);
            var _S285 : vec2<f32> = vec2<f32>(_S283);
            var _S286 : vec2<f32> = smoothstep(_S284, _S285, _S282 + _S277) - smoothstep(_S284, _S285, _S282 - _S277);
            light_7 = light_6 + vec3<f32>((fresnel_0 * _S286.x * _S286.y));
        }
        else
        {
            light_7 = light_6;
        }
        sum_0 = sum_0 + light_7 * _S262.radiance_0.xyz * vec3<f32>(_S267);
        i_6 = i_6 + u32(1);
    }
    return sum_0;
}

fn ringLight_0( p_17 : vec3<f32>,  n_6 : vec3<f32>) -> vec3<f32>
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
        var _S287 : vec4<f32> = frame_0.rings_0[i_7];
        var _S288 : f32 = frame_0.rings_0[i_7].w;
        if((_S288 <= 0.0f))
        {
            break;
        }
        var _S289 : f32 = length(p_17.xz - _S287.xy) - _S287.z;
        var energy_1 : f32 = energy_0 + _S288 * (1.7000000476837158f * exp2(-900.0f * _S289 * _S289) + 0.23999999463558197f * exp2(-42.0f * _S289 * _S289));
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

fn skyline_0( ray_4 : vec3<f32>,  blur_2 : f32,  pixelHeight_4 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_4, blur_2, pixelHeight_4);
    var _S290 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S290 = true;
    }
    else
    {
        _S290 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S290)
    {
        _S290 = true;
    }
    else
    {
        _S290 = ((ray_4.y) > 0.31999999284744263f);
    }
    if(_S290)
    {
        _S290 = true;
    }
    else
    {
        _S290 = ((ray_4.y) < -0.090000003576278687f);
    }
    if(_S290)
    {
        return color_0;
    }
    var _S291 : f32 = atan2(ray_4.x, ray_4.z);
    var _S292 : f32 = exp(-4.0f * length(ray_4 - frame_0.sun_0.xyz));
    var _S293 : f32 = pixelHeight_4 + 0.18000000715255737f * blur_2;
    var _S294 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S291 + 0.64999997615814209f * sin(8.0f * _S291))) + 0.028000000864267349f * abs(sin(17.0f * _S291))) - 0.017999999225139618f * abs(sin(69.0f * _S291 + 0.89999997615814209f * sin(31.0f * _S291))) - 0.008999999612569809f * abs(sin(180.0f * _S291 + 1.3999999761581421f * sin(113.0f * _S291)));
    var _S295 : f32 = ray_4.y;
    var _S296 : f32 = max(0.0f, _S294 - _S295);
    var _S297 : f32 = 31.0f * _S295;
    var _S298 : f32 = _S291 + _S296 * (0.37999999523162842f * sin(9.0f * _S291) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S291 + _S297);
    const _S299 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S300 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S301 : f32 = 0.31999999284744263f * _S292;
    var _S302 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S295);
    var _S303 : f32 = _S291 + 1.7359999418258667f;
    var _S304 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S303 + 0.64999997615814209f * sin(8.0f * _S303))) + 0.028000000864267349f * abs(sin(17.0f * _S303))) - 0.017999999225139618f * abs(sin(69.0f * _S303 + 0.89999997615814209f * sin(31.0f * _S303))) - 0.008999999612569809f * abs(sin(180.0f * _S303 + 1.3999999761581421f * sin(113.0f * _S303)));
    var _S305 : f32 = max(0.0f, _S304 - _S295);
    var _S306 : f32 = _S303 + _S305 * (0.37999999523162842f * sin(9.0f * _S303) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S303 + _S297);
    return mix(mix(color_0, mix(_S299, _S300, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S298 + 0.64999997615814209f * sin(83.0f * _S298)) + 0.49000000953674316f * sin(138.0f * _S298 - 62.0f * _S296) + 0.20999999344348907f * sin(351.0f * _S298 + 93.0f * _S296)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S301 + 1.9500000476837158f * _S296)) * (1.0f - smoothstep(_S294 - _S293, _S294 + _S293, _S295)) * _S302))), mix(_S299, _S300, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S306 + 0.64999997615814209f * sin(83.0f * _S306)) + 0.49000000953674316f * sin(138.0f * _S306 - 62.0f * _S305) + 0.20999999344348907f * sin(351.0f * _S306 + 93.0f * _S305)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S301 + 1.9500000476837158f * _S305)) * (1.0f - smoothstep(_S304 - _S293, _S304 + _S293, _S295)) * _S302)));
}

fn shadeMaterial_0( s_6 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>,  pixelHeight_5 : f32) -> vec3<f32>
{
    var _S307 : vec3<f32> = s_6.point_2.xyz;
    var _S308 : vec3<f32> = eye_1 - _S307;
    var _S309 : vec3<f32> = normalize(_S308);
    var _S310 : vec3<f32> = frame_0.sun_0.xyz;
    var _S311 : vec3<f32> = normalize(s_6.normal_2.xyz);
    var n_7 : vec3<f32> = _S311;
    if(((dot(_S311, _S309)) < 0.0f))
    {
        n_7 = - n_7;
    }
    var _S312 : f32 = s_6.point_2.w;
    var _S313 : f32 = s_6.normal_2.w;
    var rough_2 : f32 = clamp(_S313, 0.11999999731779099f, 1.0f);
    var paint_5 : vec3<f32> = s_6.paint_0.xyz;
    var _S314 : f32 = 1.0f - s_6.transfer_0.w;
    if(((abs(_S312 - 24.5f)) < 0.75f))
    {
        mineralSurface_0(_S307, pixelHeight_5 / max(9.9999997473787516e-06f, s_6.clip_0.w * max(0.15000000596046448f, dot(n_7, _S309))), (_S312 > 24.5f), &(paint_5), &(n_7), &(rough_2));
    }
    var _S315 : bool;
    if(((abs(_S312 + 4.5f)) < 0.75f))
    {
        _S315 = ((abs(s_6.station_1.x)) < 4.5f);
    }
    else
    {
        _S315 = false;
    }
    var _S316 : vec2<f32>;
    var access_0 : f32;
    var grit_1 : f32;
    if(_S315)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S316 = _S307.xz;
            }
            else
            {
                _S316 = s_6.station_1;
            }
            access_0 = roadSky_0(_S316);
        }
        else
        {
            access_0 = _S314;
        }
        var _S317 : f32 = s_6.station_1.x;
        var _S318 : vec2<f32> = vec2<f32>(_S317, s_6.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S319 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S319 < 0.02199999988079071f))
        {
            grit_1 = aggregateNoise_0(_S318 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S319));
        }
        else
        {
            grit_1 = 0.0f;
        }
        var _S320 : f32 = abs(_S317);
        var _S321 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S320 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S322 : f32 = grit_1 + 0.62000000476837158f * aggregateNoise_0(_S318 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S318 * vec2<f32>(5.0f, 2.0f));
        var _S323 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_2) * (1.0f - smoothstep(4.0f, 4.5f, _S320));
        paint_5 = paint_5 * vec3<f32>((1.0f + _S323 * (0.47999998927116394f * _S322 - 0.14000000059604645f * _S321)));
        rough_2 = clamp(rough_2 + _S323 * (0.25f * _S322 - 0.20999999344348907f * _S321), 0.11999999731779099f, 1.0f);
    }
    else
    {
        access_0 = _S314;
    }
    if(((abs(_S312 + 4.0f)) < 0.5f))
    {
        _S315 = ((abs(s_6.station_1.x)) > 4.5f);
    }
    else
    {
        _S315 = false;
    }
    if(_S315)
    {
        var z_2 : f32 = s_6.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_6.station_1.x);
        var _S324 : f32 = _S307.y;
        var layer_1 : f32 = _S324 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_2 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_2 - 2.0f * across_1);
        var uv_2 : vec2<f32> = vec2<f32>(z_2 + 0.40000000596046448f * across_1, _S324 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_2 * vec2<f32>(4.3000001907348633f));
        var phase_1 : f32 = layer_1 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S308));
        var shelf_0 : f32 = sin(phase_1 + 0.34000000357627869f * sin(phase_1 * 2.0f));
        var seam_1 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_2 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_1 * 3.7000000476837158f + sin(5.0f * z_2)) * detail_1;
        var exposed_0 : f32 = smoothstep(4.5f, 6.1875f, across_1) * (1.0f - saturate(s_6.paint_0.w * 2.0f));
        var _S325 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S326 : f32 = _S325 * _S313;
        var _S327 : f32 = 1.0f - 0.88999998569488525f * _S326;
        var _S328 : f32 = aggregateNoise_0(uv_2 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S329 : f32 = 0.37999999523162842f * _S328;
        var _S330 : vec3<f32> = vec3<f32>(exposed_0);
        paint_5 = mix(paint_5, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_1 * 5.0f + _S328 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * n_7.y + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S329))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, n_7.y + _S329 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S326) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S324 + 1.6000000238418579f * _S328)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_1)), _S330);
        rough_2 = mix(mix(rough_2, 0.72000002861022949f, _S325), 0.62000000476837158f + 0.20000000298023224f * seam_1 + 0.2800000011920929f * chip_0, exposed_0);
        n_7 = normalize(n_7 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_7 * vec3<f32>(n_7.y)) * _S330 * vec3<f32>((0.12999999523162842f * cos(phase_1) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        access_0 = _S327;
    }
    var _S331 : f32 = visibility_0(_S307, n_7);
    if((_S312 > 5.5f))
    {
        _S315 = (_S312 < 9.5f);
    }
    else
    {
        _S315 = false;
    }
    if(_S315)
    {
        return matter_0(s_6, n_7, _S309, _S310, _S331, pixelHeight_5);
    }
    if((_S312 > 9.5f))
    {
        _S315 = (_S312 < 15.5f);
    }
    else
    {
        _S315 = false;
    }
    var base_3 : vec3<f32>;
    if(_S315)
    {
        var _S332 : vec3<f32> = - _S309;
        var response_1 : vec4<f32>;
        var base_4 : vec3<f32> = equipment_0(s_6, reflect(_S332, n_7), _S331, &(response_1), pixelHeight_5);
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_3 = base_4 + localLighting_0(_S307, n_7, reflect(_S332, n_7), response_1.xyz, 0.039999999105930328f, response_1.w, true);
        }
        else
        {
            base_3 = base_4;
        }
        if(((frame_0.rings_0[i32(0)].w) > 0.0f))
        {
            return base_3 + ringLight_0(_S307, n_7);
        }
        return base_3;
    }
    if(((abs(_S312 - 23.0f)) < 0.5f))
    {
        return paint_5 * (vec3<f32>(s_6.paint_0.w) * frame_0.skyLight_0.xyz + vec3<f32>((_S331 * saturate(dot(n_7, _S310)))) * frame_0.directLight_0.xyz);
    }
    var _S333 : bool = ((abs(_S312 - 20.0f)) < 0.5f);
    var _S334 : bool = ((abs(_S312 - 21.0f)) < 0.5f);
    if(_S333)
    {
        _S315 = ((s_6.paint_0.w) < -0.5f);
    }
    else
    {
        _S315 = false;
    }
    var _S335 : f32 = s_6.paint_0.w;
    var _S336 : i32;
    if((_S335 < -1.5f))
    {
        _S336 = i32(1);
    }
    else
    {
        _S336 = i32(0);
    }
    var _S337 : vec4<f32>;
    if(_S315)
    {
        _S337 = frame_0.surface_0[_S336];
    }
    else
    {
        _S337 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S315)
    {
        _S316 = frame_0.detail_0[_S336].xy;
    }
    else
    {
        _S316 = vec2<f32>(0.0f, 1.0f);
    }
    if(((abs(_S312 - 3.0f)) < 0.5f))
    {
        grit_1 = 0.81999999284744263f;
    }
    else
    {
        if(_S333)
        {
            grit_1 = _S337.y;
        }
        else
        {
            grit_1 = 0.0f;
        }
    }
    var _S338 : bool = ((abs(_S312 - 2.0f)) < 0.5f);
    var _S339 : bool = ((abs(_S312 - 28.0f)) < 0.5f);
    var _S340 : bool;
    if(((abs(_S312 - 26.0f)) < 0.5f))
    {
        _S340 = true;
    }
    else
    {
        _S340 = _S339;
    }
    var _S341 : f32;
    if(_S340)
    {
        _S341 = 0.5f + 0.5f * n_7.y;
    }
    else
    {
        _S341 = saturate(n_7.y * 0.68999999761581421f + 0.31000000238418579f);
    }
    var _S342 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S331)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(_S341));
    var _S343 : f32 = saturate(dot(n_7, _S310));
    var _S344 : f32 = saturate(dot(n_7, _S309));
    var _S345 : vec3<f32> = normalize(_S309 + _S310);
    var _S346 : bool;
    if(_S333)
    {
        var _S347 : f32 = _S344 * _S344;
        paint_5 = paint_5 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S347)) + vec3<f32>((0.041999999433755875f * (1.0f - _S347))) * sqrt(paint_5);
        rough_2 = max(rough_2, 0.31999999284744263f);
        var _S348 : f32 = smoothstep(470.0f, 1800.0f, _S344 * s_6.clip_0.w / max(pixelHeight_5, 9.9999997473787516e-06f));
        if(_S315)
        {
            rough_2 = _S337.x;
        }
        var _S349 : f32 = _S337.w;
        if((_S349 > 0.0f))
        {
            var _S350 : f32 = s_6.station_1.x;
            var _S351 : f32 = _S350 + 0.023000000044703484f * sin(s_6.station_1.y * 5.0f + _S350 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_6.station_1 * vec2<f32>(6.0f));
            paint_5 = paint_5 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S351 + 2.0f * sin(37.0f * _S351))) + _S348 * 0.47999998927116394f * aggregateNoise_0(s_6.station_1 * vec2<f32>(390.0f, 14.0f)), _S349));
        }
        var _S352 : f32 = _S316.x;
        if((_S352 > 0.0f))
        {
            paint_5 = mix(paint_5, paint_5.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S344) * 0.86000001430511475f * _S352)));
        }
        if((_S348 > 0.0f))
        {
            _S346 = ((_S316.y) > 0.0f);
        }
        else
        {
            _S346 = false;
        }
        if(_S346)
        {
            var _S353 : f32 = aggregateNoise_0(s_6.station_1 * vec2<f32>(485.0f));
            var _S354 : f32 = aggregateNoise_0(s_6.station_1 * vec2<f32>(-297.0f, 321.0f));
            var _S355 : f32 = _S348 * _S316.y;
            paint_5 = paint_5 * vec3<f32>((1.0f + _S355 * (0.41999998688697815f * _S353 + 0.18999999761581421f * _S354)));
            rough_2 = clamp(rough_2 + _S355 * (0.11999999731779099f * _S354 - 0.079999998211860657f * _S353), 0.11999999731779099f, 1.0f);
        }
    }
    var _S356 : f32 = saturate(dot(n_7, _S345));
    var _S357 : f32 = rough_2 * rough_2;
    var _S358 : f32 = _S357 * _S357;
    var _S359 : f32 = _S356 * _S356;
    var _S360 : f32 = 1.0f - _S359 * (1.0f - _S358);
    var _S361 : f32 = (rough_2 + 1.0f) * (rough_2 + 1.0f) * 0.125f;
    var _S362 : f32 = _S358 / (_S360 * _S360 * 4.0f * mix(_S343, 1.0f, _S361) * mix(_S344, 1.0f, _S361));
    var _S363 : Reflectance_0 = metallicWorkflow_0(paint_5, grit_1);
    var _S364 : vec3<f32> = reflectedRay_0(_S363, saturate(dot(_S345, _S309)));
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S346 = ((abs(_S312 - 24.0f)) < 0.5f);
    }
    else
    {
        _S346 = false;
    }
    var _S365 : vec3<f32> = _S363.diffuse_0 * _S342 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_6.transfer_0.xyz);
    var _S366 : vec3<f32> = paint_5;
    if(_S315)
    {
        _S315 = true;
    }
    else
    {
        _S315 = _S346;
    }
    if(_S315)
    {
        _S315 = true;
    }
    else
    {
        _S315 = _S339;
    }
    if(_S315)
    {
        grit_1 = 0.0f;
    }
    else
    {
        grit_1 = _S335;
    }
    var color_1 : vec3<f32> = _S365 + _S366 * vec3<f32>(grit_1);
    if(_S346)
    {
        grit_1 = clamp(1.0f + 4.0f * _S335, 0.15000000596046448f, 4.0f);
    }
    else
    {
        grit_1 = 1.0f;
    }
    var _S367 : vec3<f32> = vec3<f32>(_S331);
    var _S368 : vec3<f32> = vec3<f32>(1.0f) - _S364;
    var color_2 : vec3<f32> = color_1 + frame_0.directLight_0.xyz * _S367 * vec3<f32>(_S343) * vec3<f32>(grit_1) * (_S368 * _S363.diffuse_0 + _S364 * vec3<f32>(min(_S362, 80.0f)));
    if(_S340)
    {
        base_3 = color_2 + frame_0.directLight_0.xyz * _S367 * vec3<f32>((max(0.0f, dot(n_7, _S310) + 0.34999999403953552f) / 1.8225001096725464f - _S343)) * _S368 * _S363.diffuse_0;
    }
    else
    {
        base_3 = color_2;
    }
    if(_S339)
    {
        base_3 = base_3 + paint_5 * vec3<f32>(0.31999999284744263f, 0.40999999642372131f, 0.15999999642372131f) * (vec3<f32>((0.34000000357627869f * access_0)) * frame_0.skyLight_0.xyz * vec3<f32>((1.0f - _S341)) + _S367 * frame_0.directLight_0.xyz * vec3<f32>(saturate(- dot(n_7, _S310))));
    }
    var _S369 : vec3<f32> = reflect(- _S309, n_7);
    var _S370 : vec3<f32> = normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f));
    var _S371 : f32 = saturate(dot(_S369, _S370));
    var _S372 : vec3<f32> = bounce_0.xyz;
    var _S373 : vec3<f32> = vec3<f32>(bounce_0.w);
    var _S374 : vec3<f32> = vec3<f32>(access_0) * mix(environment_0(_S369, rough_2, pixelHeight_5) + frame_0.rimLight_0.xyz * vec3<f32>(pow(_S371, 10.0f)), _S372, _S373) * reflectedRay_0(_S363, _S344) * vec3<f32>((1.0f - 0.87999999523162842f * rough_2));
    if(_S339)
    {
        grit_1 = 0.11999999731779099f;
    }
    else
    {
        grit_1 = 1.0f;
    }
    var color_3 : vec3<f32> = base_3 + _S374 * vec3<f32>(grit_1);
    if(_S333)
    {
        _S315 = ((_S337.z) > 0.0f);
    }
    else
    {
        _S315 = false;
    }
    if(_S315)
    {
        _S315 = true;
    }
    else
    {
        _S315 = _S334;
    }
    if(_S315)
    {
        var _S375 : f32 = pow(1.0f - _S344, 5.0f);
        var _S376 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S375;
        var _S377 : vec3<f32> = mix(skyline_0(_S369, 0.11999999731779099f, pixelHeight_5), _S372, _S373);
        if(_S334)
        {
            grit_1 = 0.18999999761581421f + 0.81000000238418579f * _S375;
        }
        else
        {
            grit_1 = _S376;
        }
        var _S378 : vec3<f32> = n_7;
        if(_S334)
        {
            base_3 = vec3<f32>(0.0f);
        }
        else
        {
            base_3 = _S363.diffuse_0;
        }
        if(_S334)
        {
            _S341 = 0.023000000044703484f;
        }
        else
        {
            _S341 = 0.046999998390674591f;
        }
        var _S379 : vec3<f32> = localLighting_0(_S307, _S378, _S369, base_3, grit_1, _S341, false);
        var _S380 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S359 * 0.99984002113342285f, 2.0f));
        if(_S334)
        {
            base_3 = paint_5 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            base_3 = color_3;
        }
        var _S381 : vec3<f32> = base_3 * vec3<f32>((1.0f - _S376)) + _S377 * vec3<f32>(grit_1) * vec3<f32>(access_0) + _S379 + vec3<f32>((_S331 * _S343 * min(_S380, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S382 : f32 = _S337.z;
        if(_S382 == 1.0f)
        {
            base_3 = _S381;
        }
        else
        {
            base_3 = mix(base_3, _S381, vec3<f32>(_S382));
        }
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            base_3 = color_3 + localLighting_0(_S307, n_7, _S369, _S363.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_2 * 0.23000000417232513f), true);
        }
        else
        {
            base_3 = color_3;
        }
    }
    if(((abs(_S312 - 27.0f)) < 0.5f))
    {
        var _S383 : vec3<f32> = normalize(cross(_S370, vec3<f32>(0.0f, 1.0f, 0.0f)));
        var _S384 : vec2<f32> = vec2<f32>(dot(_S369, _S383), dot(_S369, cross(_S383, _S370))) / (vec2<f32>(0.097999997437000275f, 0.061000000685453415f) + vec2<f32>((rough_2 * rough_2 * 0.31000000238418579f)));
        base_3 = base_3 + vec3<f32>((access_0 * (_S371 * exp(- dot(_S384, _S384))))) * (frame_0.skyLight_0.xyz + vec3<f32>(0.25f) * frame_0.rimLight_0.xyz) * vec3<f32>((1.0f - rough_2));
    }
    if(_S338)
    {
        base_3 = vec3<f32>(0.37999999523162842f) * base_3 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S344, 3.0f)));
    }
    return base_3;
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
fn captureFacing( _S385 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S386 : Surface_0 = Surface_0( clip_1, _S385.point_6, _S385.normal_6, _S385.paint_6, _S385.station_2, _S385.transfer_1 );
    var _S387 : vec3<f32> = _S385.point_6.xyz;
    var lane_2 : u32 = laneAt_0(_S387);
    var _S388 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S388 = water_0(_S385.point_6.w);
    }
    else
    {
        _S388 = false;
    }
    if(_S388)
    {
        var _S389 : pixelOutput_0 = pixelOutput_0( vec4<f32>(normalize(_S385.normal_6.xyz).xz, _S387.y, _S385.paint_6.w) );
        return _S389;
    }
    var _S390 : vec3<f32> = frame_0.lateral_0.xyz;
    var _S391 : f32;
    if(lane_2 == u32(0))
    {
        _S391 = 1.0f;
    }
    else
    {
        _S391 = -1.0f;
    }
    var toward_0 : vec3<f32> = _S390 * vec3<f32>(_S391);
    var _S392 : pixelOutput_0 = pixelOutput_0( vec4<f32>(shadeMaterial_0(_S386, _S387 + toward_0 * vec3<f32>(4.0f), vec4<f32>(0.0f), 0.0015625000232830644f), 2.0f + dot(toward_0, _S387 - frame_0.centers_0[lane_2].xyz)) );
    return _S392;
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
    @location(4) right_6 : vec3<f32>,
    @location(5) up_6 : vec3<f32>,
    @location(6) forward_3 : vec3<f32>,
};

@vertex
fn projectMirror( _S393 : vertexInput_2) -> Surface_0
{
    var _S394 : Placement_0;
    _S394.translation_0 = _S393.translation_3;
    _S394.right_0 = _S393.right_6;
    _S394.up_0 = _S393.up_6;
    _S394.forward_0 = _S393.forward_3;
    var _S395 : vec4<f32> = _S393.paint_7;
    var _S396 : vec4<f32> = _S393.normal_7;
    var _S397 : vec4<f32> = _S393.point_7;
    var _S398 : Surface_0 = projectWorld_0(&(_S397), &(_S396), &(_S395), &(_S394));
    var s_7 : Surface_0 = _S398;
    var _S399 : Transform_std140_0 = frame_0.camera_0;
    var _S400 : vec4<f32> = Transform_apply_0(&(_S399), vec4<f32>(s_7.point_2.x, 2.0f * waterline_0() - s_7.point_2.y, s_7.point_2.z, 1.0f));
    s_7.clip_0 = _S400;
    if(water_0(s_7.point_2.w))
    {
        s_7.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_7;
}

fn captured_0( uv_3 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S401 : vec2<f32> = uv_3;
    _S401[i32(1)] = clamp(uv_3.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S401), (0.0f)));
}

fn wakeBounce_0( p_18 : vec3<f32>,  ray_5 : vec3<f32>,  rough_3 : f32) -> vec4<f32>
{
    var _S402 : f32 = ray_5.y;
    if((_S402 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S403 : f32 = - _S402;
    var _S404 : f32 = max(0.035000000149011612f, _S403);
    var _S405 : f32 = p_18.y;
    var t_3 : f32 = max(0.0f, _S405) / _S404;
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
        var _S406 : f32 = mix(t_3, max(0.0f, _S405 - captured_0(vec2<f32>(0.5f) + (p_18.xz + ray_5.xz * vec2<f32>(t_3)) / vec2<f32>(16.0f), 0.5f).z) / _S404, 0.67000001668930054f);
        var _S407 : i32 = i_8 + i32(1);
        t_3 = _S406;
        i_8 = _S407;
    }
    var q_5 : vec2<f32> = p_18.xz + ray_5.xz * vec2<f32>(t_3);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S403) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_5.x), abs(q_5.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_4 : vec2<f32> = vec2<f32>(0.5f) + q_5 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_3 * rough_3 * rough_3 * 0.017999999225139618f), 0.0f);
    var _S408 : vec2<f32> = w_1.yx;
    var water_1 : vec4<f32> = (captured_0(uv_4, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_4 + w_1, 0.5f) + captured_0(uv_4 - w_1, 0.5f)) + (captured_0(uv_4 + _S408, 0.5f) + captured_0(uv_4 - _S408, 0.5f))) * vec4<f32>(0.125f);
    var _S409 : vec2<f32> = water_1.xy;
    var n_8 : vec3<f32> = vec3<f32>(water_1.x, sqrt(saturate(1.0f - dot(_S409, _S409))), water_1.y);
    var r_5 : vec3<f32> = reflect(ray_5, n_8);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_5, rough_3, frame_0.motion_0.w), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_8, ray_5)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_5, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_1.w * 1.4199999570846558f))), mask_0);
}

fn otherVehicle_0( p_19 : vec3<f32>,  ray_6 : vec3<f32>,  rough_4 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_19);
    var _S410 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S410 * vec3<f32>(farDepth_0);
    var cosine_1 : f32 = - dot(inward_0, ray_6);
    if((cosine_1 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_19 - frame_0.centers_0[target_0].xyz;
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
    var _S411 : f32 = distance_0 - farDepth_0;
    var _S412 : vec3<f32> = step_0 * vec3<f32>(_S411);
    var _S413 : vec2<f32> = flankUV_0(offset_1 + _S412, target_0);
    var transmission_0 : f32;
    var j_1 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S414 : vec3<f32> = p_19 + _S412;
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
            var point_8 : vec3<f32> = mix(p_19, _S414, vec3<f32>((f32(j_1) * 0.25f)));
            var _S415 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_8.y - captured_0(vec2<f32>(0.5f) + point_8.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S416 : i32 = j_1 + i32(1);
            transmission_0 = _S415;
            j_1 = _S416;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S417 : f32 = clamp(0.026000000536441803f * rough_4 * rough_4 * _S411 / cosine_1, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S418 : vec4<f32> = vec4<f32>(0.0f);
    j_1 = i32(-1);
    var sum_1 : vec4<f32> = _S418;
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
            var tap_0 : vec4<f32> = captured_0(_S413 + vec2<f32>(f32(j_1), f32(k_1)) * vec2<f32>(_S417), 0.0f);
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
    var _S419 : f32 = sum_1.w;
    return vec4<f32>(sum_1.xyz / vec3<f32>(max(1.0f, _S419)), transmission_0 * _S419 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_1));
}

fn solid_0( s_8 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S420 : f32 = s_8.point_2.w;
    if(((abs(_S420 - 30.0f)) < 0.5f))
    {
        return (textureSampleLevel((displayMap_0), (facingFilter_0), (s_8.paint_0.xy), (0.0f))).xyz;
    }
    var _S421 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        if(((abs(_S420 - 3.0f)) < 0.5f))
        {
            _S421 = true;
        }
        else
        {
            if((_S420 > 19.5f))
            {
                _S421 = (_S420 < 21.5f);
            }
            else
            {
                _S421 = false;
            }
        }
    }
    else
    {
        _S421 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S421)
    {
        var _S422 : vec3<f32> = s_8.point_2.xyz;
        var _S423 : vec3<f32> = reflect(normalize(_S422 - eye_2), normalize(s_8.normal_2.xyz));
        var _S424 : f32 = s_8.normal_2.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S422, _S423, _S424);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S422, _S423, _S424);
            var coverage_0 : f32 = hull_0.w * frame_0.centers_0[i32(0)].w;
            var remaining_0 : f32 = bounce_2.w * (1.0f - coverage_0);
            var opacity_0 : f32 = coverage_0 + remaining_0;
            bounce_1 = vec4<f32>((hull_0.xyz * vec3<f32>(coverage_0) + bounce_2.xyz * vec3<f32>(remaining_0)) / vec3<f32>(max(opacity_0, 9.9999997473787516e-06f)), opacity_0);
        }
        else
        {
            bounce_1 = bounce_2;
        }
        return shadeMaterial_0(s_8, eye_2, bounce_1, frame_0.motion_0.w);
    }
    var _S425 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S421 = (_S420 > 19.5f);
    }
    else
    {
        _S421 = false;
    }
    if(_S421)
    {
        _S421 = (_S420 < 21.5f);
    }
    else
    {
        _S421 = false;
    }
    if(_S421)
    {
        var _S426 : vec3<f32> = s_8.point_2.xyz;
        bounce_1 = otherVehicle_0(_S426, reflect(normalize(_S426 - eye_2), normalize(s_8.normal_2.xyz)), s_8.normal_2.w);
    }
    else
    {
        bounce_1 = _S425;
    }
    return shadeMaterial_0(s_8, eye_2, bounce_1, frame_0.motion_0.w);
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
        var _S427 : f32 = length(delta_0);
        return mix(atmosphere_0(- normalize(delta_0)), color_4, exp(vec3<f32>(- _S427) * vec3<f32>(0.012000000104308128f, 0.008999999612569809f, 0.0060000000521540642f) * vec3<f32>((1.0f - exp(-0.045000001788139343f * _S427)))));
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_4, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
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
fn mirrored( _S428 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S429 : Surface_0 = Surface_0( clip_2, _S428.point_9, _S428.normal_8, _S428.paint_8, _S428.station_3, _S428.transfer_2 );
    var _S430 : f32 = waterline_0();
    if(((_S428.point_9.y) < _S430))
    {
        discard;
    }
    var _S431 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f) + vec3<f32>(0.0f, 2.0f * _S430, 0.0f);
    var _S432 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mist_0(solid_0(_S429, _S431), _S431 - _S428.point_9.xyz), 1.0f) );
    return _S432;
}

fn beam_0( ray_8 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S433 : vec3<f32> = frame_0.sun_0.xyz;
    var _S434 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S435 : vec3<f32> = _S434 - _S433 * vec3<f32>(dot(_S434, _S433));
    var _S436 : vec3<f32> = ray_8 - _S433 * vec3<f32>(dot(ray_8, _S433));
    var _S437 : f32 = max(dot(_S436, _S436), 9.9999997473787516e-06f);
    var _S438 : f32 = - dot(_S435, _S436) / _S437;
    var _S439 : vec3<f32> = _S435 + vec3<f32>(_S438) * _S436;
    var _S440 : f32 = frame_0.shaft_0.w;
    var _S441 : f32 = _S440 * _S440;
    var _S442 : f32 = sqrt(max(0.0f, _S441 - dot(_S439, _S439)) / _S437);
    var _S443 : f32 = max(0.0f, _S438 - _S442);
    var _S444 : f32 = (min(end_0, _S438 + _S442) - _S443) / 12.0f;
    if((_S444 <= 0.0f))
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
        var _S445 : vec3<f32> = _S434 + vec3<f32>((_S443 + (f32(j_2) + 0.5f) * _S444)) * ray_8;
        var _S446 : f32 = dot(_S445, _S433);
        var _S447 : vec3<f32> = _S445 - _S433 * vec3<f32>(_S446);
        var _S448 : Transform_std140_0 = frame_0.light_0;
        var _S449 : vec4<f32> = Transform_apply_0(&(_S448), vec4<f32>(_S445 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S449.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S449.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S447, _S447) / _S441) * smoothstep(-1.0f, 1.0f, _S446) * (1.0f - smoothstep(7.0f, 10.0f, _S446));
        j_2 = j_2 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S444) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_1 : vec3<f32>,  p_20 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_1;
    }
    var _S450 : vec3<f32> = p_20 - frame_0.eye_0.xyz;
    return c_1 + beam_0(normalize(_S450), length(_S450));
}

fn transmit_0( s_9 : Surface_0,  inside_0 : bool,  mirror_0 : bool) -> vec4<f32>
{
    var _S451 : bool;
    if(mirror_0)
    {
        _S451 = ((s_9.point_2.y) < 0.0f);
    }
    else
    {
        _S451 = false;
    }
    if(_S451)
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
    var _S452 : vec3<f32> = s_9.point_2.xyz;
    var delta_1 : vec3<f32> = eye_3 - _S452;
    var cosine_2 : f32 = dot(normalize(delta_1), normalize(s_9.normal_2.xyz));
    if((cosine_2 < 0.0f) != inside_0)
    {
        discard;
    }
    var edge_1 : f32 = pow(1.0f - saturate(abs(cosine_2)), 5.0f);
    var _S453 : f32;
    if(inside_0)
    {
        _S453 = 0.57999998331069946f;
    }
    else
    {
        _S453 = 0.31999999284744263f;
    }
    var opacity_1 : f32 = mix(_S453, 0.97000002861022949f, edge_1);
    var light_8 : vec3<f32> = mist_0(solid_0(s_9, eye_3), delta_1);
    var light_9 : vec3<f32>;
    if(!mirror_0)
    {
        light_9 = aerial_0(light_8, _S452);
    }
    else
    {
        light_9 = light_8;
    }
    if(inside_0)
    {
        _S453 = 0.23999999463558197f;
    }
    else
    {
        _S453 = 0.85000002384185791f;
    }
    return vec4<f32>(light_9 * vec3<f32>(_S453), opacity_1);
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
fn innerReflection( _S454 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S455 : Surface_0 = Surface_0( clip_3, _S454.point_10, _S454.normal_9, _S454.paint_9, _S454.station_4, _S454.transfer_3 );
    var _S456 : vec4<f32> = transmit_0(_S455, true, true);
    var _S457 : pixelOutput_2 = pixelOutput_2( _S456 );
    return _S457;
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
fn outerReflection( _S458 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S459 : Surface_0 = Surface_0( clip_4, _S458.point_11, _S458.normal_10, _S458.paint_10, _S458.station_5, _S458.transfer_4 );
    var _S460 : vec4<f32> = transmit_0(_S459, false, true);
    var _S461 : pixelOutput_3 = pixelOutput_3( _S460 );
    return _S461;
}

struct vertexInput_3
{
    @location(0) point_12 : vec4<f32>,
    @location(1) normal_11 : vec4<f32>,
    @location(2) paint_11 : vec4<f32>,
    @location(3) translation_4 : vec4<f32>,
    @location(4) right_7 : vec3<f32>,
    @location(5) up_7 : vec3<f32>,
    @location(6) forward_4 : vec3<f32>,
};

@vertex
fn projectSolid( _S462 : vertexInput_3) -> Surface_0
{
    var _S463 : Placement_0;
    _S463.translation_0 = _S462.translation_4;
    _S463.right_0 = _S462.right_7;
    _S463.up_0 = _S462.up_7;
    _S463.forward_0 = _S462.forward_4;
    var _S464 : vec4<f32> = _S462.paint_11;
    var _S465 : vec4<f32> = _S462.normal_11;
    var _S466 : vec4<f32> = _S462.point_12;
    var _S467 : Surface_0 = projectWorld_0(&(_S466), &(_S465), &(_S464), &(_S463));
    var s_10 : Surface_0 = _S467;
    if(water_0(s_10.point_2.w))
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
    @location(0) point_13 : vec4<f32>,
    @location(1) normal_12 : vec4<f32>,
    @location(2) paint_12 : vec4<f32>,
    @location(3) station_6 : vec2<f32>,
    @location(4) transfer_5 : vec4<f32>,
};

@fragment
fn submerged( _S468 : pixelInput_4, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_4
{
    var _S469 : Surface_0 = Surface_0( clip_5, _S468.point_13, _S468.normal_12, _S468.paint_12, _S468.station_6, _S468.transfer_5 );
    var _S470 : f32 = _S468.point_13.y;
    var _S471 : f32 = waterline_0() - _S470;
    var _S472 : bool;
    if(((frame_0.waterPlane_0.z) > 0.0f))
    {
        _S472 = true;
    }
    else
    {
        _S472 = ((frame_0.waterPlane_0.y) > 0.0f);
    }
    if(_S472)
    {
        if((_S471 < (- frame_0.waterPlane_0.y)))
        {
            discard;
        }
        var _S473 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S469, frame_0.eye_0.xyz), _S471) );
        return _S473;
    }
    if((_S470 > 0.0f))
    {
        if(((abs(_S468.point_13.w + 4.0f)) < 0.5f))
        {
            _S472 = ((abs(_S468.station_6.x)) < 4.5999999046325684f);
        }
        else
        {
            _S472 = false;
        }
        _S472 = !_S472;
    }
    else
    {
        _S472 = false;
    }
    if(_S472)
    {
        discard;
    }
    var _S474 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S469, frame_0.eye_0.xyz), - _S470) );
    return _S474;
}

fn celLight_0( color_5 : vec3<f32>) -> vec3<f32>
{
    var _S475 : f32 = max(dot(color_5, vec3<f32>(0.2125999927520752f, 0.71520000696182251f, 0.072200000286102295f)), 0.0f);
    const _S476 : vec4<f32> = vec4<f32>(0.045000001788139343f, 0.13500000536441803f, 0.31000000238418579f, 0.68000000715255737f);
    var _S477 : vec4<f32> = vec4<f32>(clamp(0.55000001192092896f * (fwidth((_S475))), 0.004999999888241291f, 0.15999999642372131f));
    var _S478 : vec4<f32> = smoothstep(_S476 - _S477, _S476 + _S477, vec4<f32>(_S475));
    return mix(color_5, color_5 * vec3<f32>(((0.016000000759959221f + dot(_S478, vec4<f32>(0.063000001013278961f, 0.12700000405311584f, 0.23399999737739563f, 0.49000000953674316f))) / max(_S475, 0.016000000759959221f))) * mix(vec3<f32>(0.47999998927116394f, 0.72000002861022949f, 1.0f), vec3<f32>(1.0f), vec3<f32>(_S478.y)), vec3<f32>((0.87000000476837158f * (1.0f - smoothstep(0.94999998807907104f, 1.7000000476837158f, _S475)))));
}

fn silhouette_0( uv_5 : vec2<f32>,  center_2 : f32) -> f32
{
    var _S479 : vec2<f32> = vec2<f32>(frame_0.motion_0.z * 1.2000000476837158f, 0.0f);
    var _S480 : vec2<f32> = vec2<f32>(0.0f, frame_0.motion_0.w * 1.2000000476837158f);
    var lo_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_5 - _S479), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_5 - _S480), (0.0f))).w));
    var hi_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_5 + _S479), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_5 + _S480), (0.0f))).w));
    var _S481 : vec2<f32> = max(max(lo_0, hi_0), vec2<f32>(max(center_2, 9.9999997473787516e-05f)));
    var _S482 : vec2<f32> = abs(lo_0 + hi_0 - vec2<f32>((2.0f * center_2))) / _S481;
    var _S483 : f32 = smoothstep(0.0070000002160668373f, 0.14000000059604645f, max(_S482.x, _S482.y)) * smoothstep(0.0010000000474974513f, 0.008999999612569809f, max(_S481.x, _S481.y));
    var _S484 : f32;
    if((center_2 > 0.0f))
    {
        _S484 = 0.93999999761581421f;
    }
    else
    {
        _S484 = 0.60000002384185791f;
    }
    return _S483 * _S484;
}

fn display_0( color_6 : vec3<f32>) -> vec4<f32>
{
    var _S485 : vec3<f32> = max(color_6, vec3<f32>(0.0f));
    var mapped_0 : vec3<f32> = saturate(_S485 * (vec3<f32>(2.5099999904632568f) * _S485 + vec3<f32>(0.029999999329447746f)) / (_S485 * (vec3<f32>(2.4300000667572021f) * _S485 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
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
    var _S486 : vec3<u32> = vec3<u32>(u32(pixel_0.x), u32(pixel_0.y), (bitcast<u32>((frame_0.motion_0.x)))) * vec3<u32>(u32(1664525)) + vec3<u32>(u32(1013904223));
    var h_7 : vec3<u32> = _S486;
    h_7[i32(0)] = h_7[i32(0)] + _S486.y * _S486.z;
    h_7[i32(1)] = h_7[i32(1)] + h_7.z * h_7.x;
    h_7[i32(2)] = h_7[i32(2)] + h_7.x * h_7.y;
    var _S487 : vec3<u32> = vec3<u32>(u32(16));
    var _S488 : vec3<u32> = (h_7 ^ (((h_7 >> (_S487)))));
    h_7 = _S488;
    h_7[i32(0)] = h_7[i32(0)] + _S488.y * _S488.z;
    h_7[i32(1)] = h_7[i32(1)] + h_7.z * h_7.x;
    h_7[i32(2)] = h_7[i32(2)] + h_7.x * h_7.y;
    var _S489 : vec3<f32> = vec3<f32>(65535.0f);
    var a_1 : vec3<f32> = vec3<f32>((h_7 & (vec3<u32>(u32(65535))))) / _S489;
    var b_1 : vec3<f32> = vec3<f32>((h_7 >> (_S487))) / _S489;
    var _S490 : vec3<f32> = vec3<f32>(1.0f);
    var slope_0 : vec3<f32>;
    if(((frame_0.eye_0.w) > 0.5f))
    {
        slope_0 = max(vec3<f32>(2.274899959564209f) * pow(max(c_2, vec3<f32>(0.0f)), vec3<f32>(0.58332997560501099f)), vec3<f32>(0.077399380505084991f));
    }
    else
    {
        slope_0 = _S490;
    }
    return max(c_2 + (a_1 - b_1) * slope_0 / vec3<f32>(255.0f), vec3<f32>(0.0f));
}

fn develop_0( ndc_0 : vec2<f32>,  cel_0 : bool) -> vec4<f32>
{
    const _S491 : vec2<f32> = vec2<f32>(0.5f, -0.5f);
    var _S492 : vec2<f32> = vec2<f32>(0.5f);
    var _S493 : vec2<f32> = (ndc_0 * _S491 + _S492) * frame_0.crop_0.xy + frame_0.crop_0.zw;
    var _S494 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493), (0.0f)));
    var scene_0 : vec3<f32> = _S494.xyz;
    var c_3 : vec3<f32>;
    var _S495 : f32;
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
            _S495 = _S494.w;
        }
        else
        {
            _S495 = 1.0f;
        }
        return vec4<f32>(c_3, _S495);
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
            _S495 = _S494.w;
        }
        else
        {
            _S495 = 1.0f;
        }
        return vec4<f32>(c_3, _S495);
    }
    var _S496 : f32 = _S494.w;
    var _S497 : bool;
    if((_S496 > 0.0f))
    {
        _S497 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S497 = false;
    }
    if(_S497)
    {
        var _S498 : vec2<f32> = (_S493 - _S492) * vec2<f32>(2.0f, -2.0f);
        var _S499 : vec4<f32> = frame_0.camera_0.z_0;
        var along_0 : vec4<f32>;
        if(((frame_0.course_0.z) < 0.0f))
        {
            along_0 = frame_0.camera_0.x_0 * vec4<f32>(frame_0.route_0[i32(16)].z) + frame_0.camera_0.z_0 * vec4<f32>(frame_0.route_0[i32(16)].w);
        }
        else
        {
            if((frame_0.course_0.x) != 0.0f)
            {
                var _S500 : Transform_std140_0 = frame_0.inverseCamera_0;
                var _S501 : vec4<f32> = Transform_apply_0(&(_S500), vec4<f32>(_S498, 0.0f, 1.0f));
                var _S502 : vec2<f32> = frame_0.eye_0.xz + (_S501.xz - frame_0.eye_0.xz * vec2<f32>(_S501.w)) / vec2<f32>(_S496);
                var _S503 : f32 = _S502.y;
                if((_S503 > (frame_0.course_0.y)))
                {
                    var _S504 : f32 = frame_0.course_0.x;
                    along_0 = frame_0.camera_0.x_0 * vec4<f32>((_S504 * (_S503 - frame_0.course_0.y))) + frame_0.camera_0.z_0 * vec4<f32>((1.0f - _S504 * _S502.x));
                }
                else
                {
                    along_0 = _S499;
                }
            }
            else
            {
                along_0 = _S499;
            }
        }
        var _S505 : vec4<f32> = along_0 * vec4<f32>((- frame_0.motion_0.y / 120.0f));
        var _S506 : vec2<f32> = (_S505.xy - _S498 * vec2<f32>(_S505.w)) * _S491 * vec2<f32>(_S496);
        var _S507 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(-0.5f)), (0.0f)));
        var _S508 : f32 = max(_S496, 9.9999997473787516e-05f);
        var _S509 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S507.w - _S496) / _S508);
        var _S510 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(-0.375f)), (0.0f)));
        var _S511 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S510.w - _S496) / _S508);
        var _S512 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(-0.25f)), (0.0f)));
        var _S513 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S512.w - _S496) / _S508);
        var _S514 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(-0.125f)), (0.0f)));
        var _S515 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S514.w - _S496) / _S508);
        var _S516 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(0.0f) / _S508);
        var _S517 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(0.125f)), (0.0f)));
        var _S518 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S517.w - _S496) / _S508);
        var _S519 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(0.25f)), (0.0f)));
        var _S520 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S519.w - _S496) / _S508);
        var _S521 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * vec2<f32>(0.375f)), (0.0f)));
        var _S522 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S521.w - _S496) / _S508);
        var _S523 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S493 + _S506 * _S492), (0.0f)));
        var _S524 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S523.w - _S496) / _S508);
        c_3 = (scene_0 + _S507.xyz * vec3<f32>(_S509) + _S510.xyz * vec3<f32>(_S511) + _S512.xyz * vec3<f32>(_S513) + _S514.xyz * vec3<f32>(_S515) + scene_0 * vec3<f32>(_S516) + _S517.xyz * vec3<f32>(_S518) + _S519.xyz * vec3<f32>(_S520) + _S521.xyz * vec3<f32>(_S522) + _S523.xyz * vec3<f32>(_S524)) / vec3<f32>((1.0f + _S509 + _S511 + _S513 + _S515 + _S516 + _S518 + _S520 + _S522 + _S524));
    }
    else
    {
        c_3 = scene_0;
    }
    var _S525 : vec3<f32> = vec3<f32>(0.0f);
    var glow_0 : vec3<f32>;
    if(((frame_0.detail_0[i32(1)].w) < 0.5f))
    {
        var _S526 : vec2<f32> = vec2<f32>(2.0f);
        var _S527 : vec3<f32> = vec3<f32>(0.72000002861022949f);
        var _S528 : i32 = i32(3) - abs(i32(-2));
        var _S529 : i32 = i32(3) - abs(i32(-1));
        var _S530 : i32 = i32(3) - abs(i32(0));
        var _S531 : i32 = i32(3) - abs(i32(1));
        var _S532 : i32 = i32(3) - abs(i32(2));
        glow_0 = max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-2.0f, -2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S528 * _S528)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-1.0f, -2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S529 * _S528)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(0.0f, -2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S530 * _S528)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(1.0f, -2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S531 * _S528)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(2.0f, -2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S532 * _S528)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-2.0f, -1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S528 * _S529)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-1.0f, -1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S529 * _S529)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(0.0f, -1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S530 * _S529)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(1.0f, -1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S531 * _S529)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(2.0f, -1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S532 * _S529)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-2.0f, 0.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S528 * _S530)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-1.0f, 0.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S529 * _S530)) + max(scene_0 - _S527, _S525) * vec3<f32>(f32(_S530 * _S530)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(1.0f, 0.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S531 * _S530)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(2.0f, 0.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S532 * _S530)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-2.0f, 1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S528 * _S531)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-1.0f, 1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S529 * _S531)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(0.0f, 1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S530 * _S531)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S531 * _S531)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(2.0f, 1.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S532 * _S531)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-2.0f, 2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S528 * _S532)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(-1.0f, 2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S529 * _S532)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(0.0f, 2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S530 * _S532)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(1.0f, 2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S531 * _S532)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S493 + vec2<f32>(2.0f, 2.0f) * frame_0.motion_0.zw * _S526), (0.0f))).xyz - _S527, _S525) * vec3<f32>(f32(_S532 * _S532));
    }
    else
    {
        glow_0 = _S525;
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
        hdr_1 = mix(hdr_1, vec3<f32>(0.004999999888241291f, 0.0040000001899898052f, 0.013000000268220901f), vec3<f32>(silhouette_0(_S493, abs(_S496))));
    }
    var _S533 : vec4<f32> = display_0(hdr_1);
    return vec4<f32>(dither_0(_S533.xyz, _S493 / frame_0.motion_0.zw), _S533.w);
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
fn finish( _S534 : pixelInput_5) -> pixelOutput_5
{
    var _S535 : pixelOutput_5 = pixelOutput_5( develop_0(_S534.ndc_1, false) );
    return _S535;
}

fn apertureView_0( ndc_2 : vec2<f32>,  cel_1 : bool) -> vec4<f32>
{
    var _S536 : f32 = frame_0.optics_0.z;
    var _S537 : vec2<f32> = (ndc_2 - frame_0.aperture_0.zw) * vec2<f32>(_S536, 1.0f);
    var radius_0 : f32 = length(_S537) * inverseSqrt(1.0f + _S536 * _S536);
    var radius_1 : f32;
    if(((frame_0.aperture_0.y) > 0.5f))
    {
        var _S538 : f32 = atan2(_S537.x, _S537.y + 1.00000001168609742e-07f);
        var _S539 : f32 = abs(_S538 - 1.2566370964050293f * round(_S538 / 1.2566370964050293f));
        radius_1 = radius_0 * (0.41999998688697815f * cos(_S539) + (1.0f - 0.41999998688697815f * cos(0.62831854820251465f)) / sin(0.62831854820251465f) * sin(_S539));
    }
    else
    {
        radius_1 = radius_0;
    }
    var _S540 : f32 = radius_1 - abs(frame_0.aperture_0.x);
    var _S541 : f32 = max((fwidth((_S540))), 9.99999997475242708e-07f);
    if(((frame_0.aperture_0.x) < 0.0f))
    {
        if((_S540 < (-4.0f * _S541)))
        {
            discard;
        }
        return develop_0(ndc_2, cel_1);
    }
    if((_S540 > _S541))
    {
        discard;
    }
    return vec4<f32>(develop_0(ndc_2, cel_1).xyz, 1.0f - smoothstep(- _S541, _S541, _S540));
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
fn reveal( _S542 : pixelInput_6) -> pixelOutput_6
{
    var _S543 : vec4<f32> = apertureView_0(_S542.ndc_3, false);
    var _S544 : pixelOutput_6 = pixelOutput_6( _S543 );
    return _S544;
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
fn finishCel( _S545 : pixelInput_7) -> pixelOutput_7
{
    var _S546 : pixelOutput_7 = pixelOutput_7( develop_0(_S545.ndc_4, true) );
    return _S546;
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
fn revealCel( _S547 : pixelInput_8) -> pixelOutput_8
{
    var _S548 : vec4<f32> = apertureView_0(_S547.ndc_5, true);
    var _S549 : pixelOutput_8 = pixelOutput_8( _S548 );
    return _S549;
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
    @location(4) right_8 : vec3<f32>,
    @location(5) up_8 : vec3<f32>,
    @location(6) forward_5 : vec3<f32>,
};

@vertex
fn sunlight( _S550 : vertexInput_4) -> vertexOutput_0
{
    var _S551 : Placement_0 = Placement_0( _S550.translation_5, _S550.right_8, _S550.up_8, _S550.forward_5 );
    var _S552 : vec4<f32> = _S550.point_14;
    var _S553 : vec4<f32> = _S550.normal_13;
    posePart_0(&(_S552), &(_S553), _S551);
    placeSurface_0(&(_S552), &(_S553), _S550.paint_13.w);
    if(water_0(_S552.w))
    {
        var _S554 : vertexOutput_0 = vertexOutput_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f) );
        return _S554;
    }
    var _S555 : Transform_std140_0 = frame_0.light_0;
    var _S556 : vec4<f32> = Transform_apply_0(&(_S555), vec4<f32>(_S552.xyz, 1.0f));
    var _S557 : vertexOutput_0 = vertexOutput_0( _S556 );
    return _S557;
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
fn innerPane( _S558 : pixelInput_9, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_9
{
    var _S559 : Surface_0 = Surface_0( clip_6, _S558.point_15, _S558.normal_14, _S558.paint_14, _S558.station_7, _S558.transfer_6 );
    var _S560 : vec4<f32> = transmit_0(_S559, true, false);
    var _S561 : pixelOutput_9 = pixelOutput_9( _S560 );
    return _S561;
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
fn outerPane( _S562 : pixelInput_10, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_10
{
    var _S563 : Surface_0 = Surface_0( clip_7, _S562.point_16, _S562.normal_15, _S562.paint_15, _S562.station_8, _S562.transfer_7 );
    var _S564 : vec4<f32> = transmit_0(_S563, false, false);
    var _S565 : pixelOutput_10 = pixelOutput_10( _S564 );
    return _S565;
}

fn publishesDepth_0() -> bool
{
    var _S566 : bool;
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        _S566 = true;
    }
    else
    {
        _S566 = (frame_0.lighting_0.sky_0) == u32(4);
    }
    return _S566;
}

fn seaSlope_0( q_6 : vec2<f32>,  time_0 : f32,  kx_0 : vec3<f32>,  kz_0 : vec3<f32>,  amplitude_0 : vec3<f32>,  warp_0 : vec3<f32>) -> vec2<f32>
{
    var _S567 : vec3<f32> = vec3<f32>(q_6.x) * kx_0 + vec3<f32>(q_6.y) * kz_0 + warp_0;
    var _S568 : vec3<f32> = amplitude_0 * cos(_S567 - vec3<f32>(time_0) * sqrt(vec3<f32>(9.8100004196166992f) * sqrt(kx_0 * kx_0 + kz_0 * kz_0))) * (vec3<f32>(1.0f) - smoothstep(vec3<f32>(0.55000001192092896f), vec3<f32>(2.7999999523162842f), max(abs(dpdx(_S567)), abs(dpdy(_S567)))));
    return vec2<f32>(dot(kx_0, _S568), dot(kz_0, _S568));
}

fn project_0( p_21 : vec3<f32>) -> vec2<f32>
{
    var _S569 : Transform_std140_0 = frame_0.camera_0;
    var _S570 : vec4<f32> = Transform_apply_0(&(_S569), vec4<f32>(p_21, 1.0f));
    return _S570.xy / vec2<f32>(_S570.w) * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
}

fn screenCoverage_0( uv_6 : vec2<f32>) -> f32
{
    var _S571 : vec2<f32> = min(uv_6, vec2<f32>(1.0f) - uv_6);
    return smoothstep(0.0f, 0.045000001788139343f, min(_S571.x, _S571.y));
}

fn area_0( q_7 : vec2<f32>) -> f32
{
    var _S572 : vec2<f32> = dpdx(q_7);
    var _S573 : vec2<f32> = dpdy(q_7);
    return abs(_S572.x * _S573.y - _S572.y * _S573.x);
}

fn film_0( q_8 : vec2<f32>) -> f32
{
    var _S574 : vec2<i32> = vec2<i32>(floor(q_8));
    var _S575 : vec2<f32> = fract(q_8);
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
            var _S576 : u32 = cellHash_0(_S574 + vec2<i32>(i_10, j_3));
            var _S577 : vec2<f32> = vec2<f32>(f32(i_10), f32(j_3)) - _S575 + vec2<f32>(0.75f) * (vec2<f32>(f32((_S576 & (u32(65535)))), f32((_S576 >> (u32(16))))) / vec2<f32>(6.5536e+04f) - vec2<f32>(0.5f));
            var _S578 : f32 = dot(_S577, _S577);
            var _S579 : f32 = near_0.x;
            var _S580 : vec2<f32> = vec2<f32>(min(_S579, _S578), min(near_0.y, max(_S579, _S578)));
            var _S581 : i32 = i_10 + i32(1);
            near_0 = _S580;
            i_10 = _S581;
        }
        j_3 = j_3 + i32(1);
    }
    var _S582 : f32 = near_0.x;
    return 0.55000001192092896f * (1.0f - smoothstep(0.014999999664723873f, 0.18000000715255737f, near_0.y - _S582)) + 0.44999998807907104f * smoothstep(0.02500000037252903f, 0.33000001311302185f, _S582);
}

fn shadeWater_0( s_11 : Surface_0,  ford_0 : bool) -> vec4<f32>
{
    var _S583 : vec3<f32> = s_11.point_2.xyz;
    var _S584 : vec3<f32> = frame_0.eye_0.xyz - _S583;
    var _S585 : vec3<f32> = normalize(_S584);
    var rayVariance_0 : f32;
    if(ford_0)
    {
        rayVariance_0 = s_11.paint_0.x;
    }
    else
    {
        rayVariance_0 = frame_0.motion_0.x;
    }
    var _S586 : vec2<f32> = s_11.station_1 + vec2<f32>(0.0f, rayVariance_0 * frame_0.motion_0.y);
    var _S587 : f32 = max(length(dpdx(_S586)), length(dpdy(_S586)));
    var aeration_0 : f32;
    if(ford_0)
    {
        aeration_0 = 0.78539818525314331f * rayVariance_0;
    }
    else
    {
        aeration_0 = rayVariance_0;
    }
    var _S588 : vec2<f32> = _S586.yx;
    var _S589 : vec2<f32> = vec2<f32>(2.0f);
    var _S590 : vec2<f32> = _S586 * vec2<f32>(15.0f, 23.0f) + sin(_S588 * vec2<f32>(9.0f) + vec2<f32>(aeration_0)) + _S589 * sin(_S586 * vec2<f32>(5.0f) + _S588 * vec2<f32>(3.0f) - vec2<f32>(aeration_0)) + vec2<f32>((2.0f * aeration_0));
    var _S591 : vec2<f32> = sin(_S590);
    var _S592 : bool;
    if((frame_0.lighting_0.vehicles_0) != u32(0))
    {
        _S592 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S592 = false;
    }
    var _S593 : f32 = s_11.point_2.w;
    var _S594 : bool = (_S593 < 0.93999999761581421f);
    var _S595 : vec2<f32> = vec2<f32>(0.017999999225139618f) * _S591;
    var slope_1 : vec2<f32>;
    if(ford_0)
    {
        slope_1 = vec2<f32>(0.008999999612569809f) * _S591 * vec2<f32>((1.0f - smoothstep(0.039999999105930328f, 0.15000000596046448f, _S587))) + vec2<f32>((0.012000000104308128f + 0.026000000536441803f * s_11.normal_2.w)) * sin(vec2<f32>(dot(_S586, vec2<f32>(65.0f, 43.0f)), dot(_S586, vec2<f32>(-122.0f, 87.0f))) + vec2<f32>(-17.0f, 27.0f) * vec2<f32>((rayVariance_0 * 0.78539818525314331f)) + _S591) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.008999999612569809f, 0.004999999888241291f), vec2<f32>(0.041999999433755875f, 0.019999999552965164f), vec2<f32>(_S587)));
    }
    else
    {
        slope_1 = _S595;
    }
    if(_S594)
    {
        var _S596 : vec3<f32> = sin(vec3<f32>(_S586.x) * vec3<f32>(0.62999999523162842f, -0.50999999046325684f, 0.37000000476837158f) + vec3<f32>(_S586.y) * vec3<f32>(-0.41999998688697815f, 0.8399999737739563f, 0.95999997854232788f) - vec3<f32>(rayVariance_0) * vec3<f32>(2.0f, 2.2999999523162842f, 2.5f));
        slope_1 = slope_1 * vec2<f32>((1.0f - smoothstep(0.035000000149011612f, 0.14000000059604645f, _S587))) + seaSlope_0(_S586, rayVariance_0, vec3<f32>(2.4000000953674316f, -3.0f, 10.0f), vec3<f32>(1.2000000476837158f, 6.0f, -3.0f), vec3<f32>(0.0080000003799796104f, 0.0027000000700354576f, 0.00139999995008111f), vec3<f32>(1.3999999761581421f) * _S596) + seaSlope_0(_S586, rayVariance_0, vec3<f32>(-1.3799999952316284f, 3.0799999237060547f, -4.9000000953674316f), vec3<f32>(1.1599999666213989f, -0.81999999284744263f, 2.619999885559082f), vec3<f32>(0.008999999612569809f, 0.0060000000521540642f, 0.0030000000260770321f), vec3<f32>(1.7000000476837158f) * _S596.yzx);
    }
    if(_S592)
    {
        var _S597 : vec2<f32> = vec2<f32>(saturate(2.0f * length(s_11.normal_2.xz) + s_11.normal_2.w)) * sin(vec2<f32>(dot(s_11.station_1, vec2<f32>(61.0f, 32.0f)), dot(s_11.station_1, vec2<f32>(-97.0f, 55.0f))) - vec2<f32>(rayVariance_0) * vec2<f32>(26.0f, 34.0f) + _S589 * sin(vec2<f32>(8.0f) * s_11.station_1.yx - vec2<f32>((rayVariance_0 * 3.0f)))) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.014000000432133675f, 0.0080000003799796104f), vec2<f32>(0.045000001788139343f, 0.028000000864267349f), vec2<f32>(_S587)));
        slope_1 = slope_1 + (vec2<f32>(0.88999998569488525f, 0.46000000834465027f) * vec2<f32>(0.061000000685453415f) * vec2<f32>(_S597.x) + vec2<f32>(-0.87000000476837158f, 0.49000000953674316f) * vec2<f32>(0.037000000476837158f) * vec2<f32>(_S597.y));
    }
    var _S598 : vec3<f32> = s_11.normal_2.xyz;
    var _S599 : vec3<f32> = normalize(_S598 + vec3<f32>(slope_1.x, 0.0f, slope_1.y));
    var _S600 : bool;
    if(((frame_0.detail_0[i32(0)].z) > 0.0f))
    {
        _S600 = true;
    }
    else
    {
        _S600 = ((frame_0.waterPlane_0.w) > 0.0f);
    }
    if(_S600)
    {
        _S600 = !_S594;
    }
    else
    {
        _S600 = false;
    }
    if(_S600)
    {
        _S600 = !_S592;
    }
    else
    {
        _S600 = false;
    }
    if(_S600)
    {
        _S600 = (_S593 <= 1.125f);
    }
    else
    {
        _S600 = false;
    }
    var specularNormal_0 : vec3<f32>;
    if(_S600)
    {
        var _S601 : vec2<f32> = dpdx(_S590);
        var _S602 : vec2<f32> = dpdy(_S590);
        var _S603 : vec2<f32> = exp(- (_S601 * _S601 + _S602 * _S602) / vec2<f32>(24.0f));
        var _S604 : vec2<f32> = slope_1 * _S603;
        var _S605 : f32 = 0.00032399996416643262f * max(0.0f, 2.0f - dot(_S603, _S603));
        specularNormal_0 = normalize(_S598 + vec3<f32>(_S604.x, 0.0f, _S604.y));
        rayVariance_0 = _S605;
    }
    else
    {
        specularNormal_0 = _S599;
        rayVariance_0 = 0.0f;
    }
    var _S606 : vec3<f32> = - _S585;
    var _S607 : vec3<f32> = reflect(_S606, specularNormal_0);
    var _S608 : f32 = waterline_0();
    var _S609 : vec2<f32> = project_0(vec3<f32>(_S583.x, _S608, _S583.z));
    var _S610 : Transform_std140_0 = frame_0.camera_0;
    var _S611 : vec4<f32> = Transform_apply_0(&(_S610), vec4<f32>(specularNormal_0.x, 0.0f, specularNormal_0.z, 0.0f));
    var _S612 : vec2<f32> = _S609 + _S611.xy * vec2<f32>(0.028000000864267349f, -0.028000000864267349f);
    var _S613 : f32 = frame_0.waterPlane_0.w;
    if(_S592)
    {
        _S600 = true;
    }
    else
    {
        _S600 = _S594;
    }
    if(_S600)
    {
        _S600 = true;
    }
    else
    {
        _S600 = ford_0;
    }
    if(_S600)
    {
        _S600 = true;
    }
    else
    {
        _S600 = (_S613 > 0.0f);
    }
    var mirrorUV_0 : vec2<f32>;
    if(_S600)
    {
        var _S614 : f32 = mix(0.25f + 0.37999999523162842f * saturate(_S585.y), 1.0f, smoothstep(0.059999998658895493f, 0.34999999403953552f, length(s_11.normal_2.xz) + s_11.normal_2.w));
        if((_S613 > 0.0f))
        {
            aeration_0 = _S613 * _S614;
        }
        else
        {
            aeration_0 = 0.51999998092651367f;
        }
        var _S615 : vec3<f32> = _S583 + _S607 * vec3<f32>(aeration_0);
        mirrorUV_0 = project_0(vec3<f32>(_S615.x, 2.0f * _S608 - _S615.y, _S615.z));
    }
    else
    {
        mirrorUV_0 = _S612;
    }
    var reflected_0 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (mirrorUV_0), (0.0f)));
    if(_S592)
    {
        _S600 = true;
    }
    else
    {
        _S600 = _S594;
    }
    if(_S600)
    {
        _S600 = true;
    }
    else
    {
        _S600 = ford_0;
    }
    if(_S600)
    {
        _S600 = true;
    }
    else
    {
        _S600 = (_S613 > 0.0f);
    }
    var reflected_1 : vec4<f32>;
    if(_S600)
    {
        reflected_1 = reflected_0 * vec4<f32>(screenCoverage_0(mirrorUV_0));
    }
    else
    {
        reflected_1 = reflected_0;
    }
    if((_S613 > 0.0f))
    {
        var _S616 : vec2<f32> = dpdx(mirrorUV_0);
        var _S617 : vec2<f32> = dpdy(mirrorUV_0);
        if(((dot(_S616, _S616)) > (dot(_S617, _S617))))
        {
            slope_1 = _S616;
        }
        else
        {
            slope_1 = _S617;
        }
        var _S618 : vec2<f32> = slope_1 * vec2<f32>(min(0.34999999403953552f, 0.004999999888241291f / max(9.99999997475242708e-07f, length(slope_1))));
        var _S619 : vec2<f32> = mirrorUV_0 - _S618;
        var _S620 : vec2<f32> = mirrorUV_0 + _S618;
        reflected_1 = vec4<f32>(0.40000000596046448f) * reflected_1 + vec4<f32>(0.30000001192092896f) * ((textureSampleLevel((image_0), (linearClamp_0), (_S619), (0.0f))) * vec4<f32>(screenCoverage_0(_S619)) + (textureSampleLevel((image_0), (linearClamp_0), (_S620), (0.0f))) * vec4<f32>(screenCoverage_0(_S620)));
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        specularNormal_0 = seaSky_0(_S607, 0.55000001192092896f, environmentClear_0(_S607, 0.0f), frame_0.motion_0.w);
    }
    else
    {
        specularNormal_0 = skyline_0(_S607, sqrt(rayVariance_0), frame_0.motion_0.w);
    }
    var _S621 : vec3<f32> = reflected_1.xyz;
    var _S622 : f32 = reflected_1.w;
    var _S623 : f32 = 1.0f - _S622;
    if(ford_0)
    {
        specularNormal_0 = environment_0(_S607, 0.10000000149011612f, frame_0.motion_0.w);
    }
    var _S624 : vec3<f32> = _S621 + vec3<f32>(_S623) * specularNormal_0;
    var _S625 : bool = (_S593 > 1.125f);
    if(!ford_0)
    {
        _S600 = ((frame_0.waterPlane_0.y) > 0.0f);
    }
    else
    {
        _S600 = false;
    }
    var _S626 : bool;
    if(_S625)
    {
        _S626 = true;
    }
    else
    {
        _S626 = _S600;
    }
    if(_S626)
    {
        slope_1 = project_0(_S583);
    }
    else
    {
        slope_1 = _S609;
    }
    var _S627 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (slope_1), (0.0f)));
    var _S628 : f32 = _S627.w;
    var _S629 : vec3<f32> = _S627.xyz;
    if((any(((_S629 > vec3<f32>(0.0f))))))
    {
        _S626 = true;
    }
    else
    {
        _S626 = _S628 != 0.0f;
    }
    var _S630 : bool;
    if(_S594)
    {
        _S630 = _S600;
    }
    else
    {
        _S630 = false;
    }
    if(_S630)
    {
        _S626 = !_S626;
    }
    else
    {
        _S626 = false;
    }
    if(_S626)
    {
        aeration_0 = 4.0f;
    }
    else
    {
        aeration_0 = _S628 + (_S583.y - _S608);
    }
    var _S631 : vec3<f32> = refract(_S606, _S599, 0.75f);
    var _S632 : f32 = max(0.34999999403953552f, - _S631.y);
    var _S633 : f32 = max(0.0f, aeration_0);
    var distanceInWater_0 : f32 = _S633 / _S632;
    if(_S594)
    {
        _S626 = _S600;
    }
    else
    {
        _S626 = false;
    }
    var distanceInWater_1 : f32;
    if(_S626)
    {
        var _S634 : vec2<f32> = project_0(_S583 + _S631 * vec3<f32>(distanceInWater_0));
        var _S635 : f32 = (textureSampleLevel((bottom_0), (linearClamp_0), (_S634), (0.0f))).w + _S583.y - _S608;
        distanceInWater_1 = distanceInWater_0 + 0.69999998807907104f * (screenCoverage_0(_S634) * smoothstep(0.0f, 0.059999998658895493f, _S635)) * clamp(_S635 - aeration_0, -0.5f * _S633, 0.5f * _S633) / _S632;
    }
    else
    {
        distanceInWater_1 = distanceInWater_0;
    }
    var _S636 : vec2<f32> = project_0(_S583 + _S631 * vec3<f32>(distanceInWater_1));
    var _S637 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (_S636), (0.0f)));
    var _S638 : f32 = _S637.w;
    var bubble_0 : f32;
    if(_S600)
    {
        bubble_0 = _S583.y - _S608;
    }
    else
    {
        bubble_0 = 0.0f;
    }
    var _S639 : vec4<f32> = mix(_S627, _S637, vec4<f32>(smoothstep(0.0f, 0.045000001788139343f, _S638 + bubble_0)));
    var _S640 : vec3<f32> = refract(- frame_0.sun_0.xyz, _S599, 0.75f);
    var _S641 : vec2<f32> = _S583.xz;
    var _S642 : vec2<f32> = _S640.xz;
    var _S643 : vec2<f32> = vec2<f32>(max(0.30000001192092896f, - _S640.y));
    var _S644 : vec2<f32> = _S641 + _S642 * vec2<f32>(aeration_0) / _S643;
    if(_S594)
    {
        _S626 = _S600;
    }
    else
    {
        _S626 = false;
    }
    if(_S626)
    {
        bubble_0 = clamp(aeration_0, 0.0f, 2.0f);
    }
    else
    {
        bubble_0 = 0.0f;
    }
    var _S645 : vec2<f32> = _S642 / _S643;
    var _S646 : vec2<f32> = dpdx(_S641) + dpdx(_S645) * vec2<f32>(bubble_0);
    var _S647 : vec2<f32> = dpdy(_S641) + dpdy(_S645) * vec2<f32>(bubble_0);
    if(_S594)
    {
        _S626 = _S600;
    }
    else
    {
        _S626 = false;
    }
    if(_S626)
    {
        bubble_0 = abs(_S646.x * _S647.y - _S646.y * _S647.x);
    }
    else
    {
        bubble_0 = area_0(_S644);
    }
    var _S648 : f32 = clamp(area_0(_S641) / max(9.99999993922529029e-09f, bubble_0), 0.15000000596046448f, 6.0f);
    var _S649 : f32 = visibility_0(_S583, _S599);
    var _S650 : vec3<f32> = vec3<f32>(- distanceInWater_1);
    var _S651 : vec3<f32> = exp(_S650 * vec3<f32>(5.0f, 1.940000057220459f, 1.3600000143051147f));
    var _S652 : vec3<f32> = vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f) * vec3<f32>((0.41999998688697815f + 0.57999998331069946f * _S649));
    var _S653 : vec3<f32> = vec3<f32>((max(0.0f, _S648 - 1.0f) * _S649)) * vec3<f32>(0.054999999701976776f, 0.20999999344348907f, 0.2199999988079071f);
    var _S654 : vec3<f32> = _S639.xyz;
    var _S655 : vec3<f32> = vec3<f32>((1.0f + 0.55000001192092896f * _S648));
    var transmission_1 : vec3<f32> = mix(_S652, _S654 * _S655 + _S653, _S651);
    if(_S592)
    {
        _S592 = true;
    }
    else
    {
        _S592 = _S594;
    }
    var transmission_2 : vec3<f32>;
    if(_S592)
    {
        if(_S594)
        {
            _S592 = _S600;
        }
        else
        {
            _S592 = false;
        }
        if(_S592)
        {
            specularNormal_0 = mix(_S652, _S629 * _S655 + _S653, _S651);
        }
        else
        {
            specularNormal_0 = _S652;
        }
        transmission_2 = mix(specularNormal_0, transmission_1, vec3<f32>(screenCoverage_0(_S636)));
    }
    else
    {
        transmission_2 = transmission_1;
    }
    var _S656 : f32 = 1.0f - saturate(dot(_S585, _S599));
    var _S657 : f32 = mix(0.020999999716877937f + 0.97899997234344482f * pow(_S656, 5.0f), 1.0f, 0.4699999988079071f * _S622 * _S656);
    var _S658 : f32 = 460.0f / (1.0f + 460.0f * rayVariance_0);
    var _S659 : vec3<f32> = vec3<f32>((pow(saturate(dot(_S607, frame_0.sun_0.xyz)), _S658) * _S649 * ((_S658 + 1.0f) / 461.0f)));
    var color_7 : vec3<f32> = mix(transmission_2, _S624, vec3<f32>(_S657)) + vec3<f32>(4.0f, 2.0f, 0.80000001192092896f) * _S659;
    var color_8 : vec3<f32>;
    if(_S625)
    {
        color_8 = mix(_S629, color_7, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, _S628 + _S583.y)));
    }
    else
    {
        color_8 = color_7;
    }
    if(_S600)
    {
        color_8 = mix(_S629, color_8, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, aeration_0)));
    }
    if(ford_0)
    {
        var _S660 : vec3<f32> = vec3<f32>(0.012000000104308128f, 0.14800000190734863f, 0.14200000464916229f) * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S649));
        if(((s_11.paint_0.y) > 0.5f))
        {
            rayVariance_0 = 1.0f;
        }
        else
        {
            rayVariance_0 = 1.0f + 0.36000001430511475f * (min(_S648, 3.0f) - 1.0f) * _S649;
        }
        color_8 = mix(mix(_S629 * vec3<f32>(0.81000000238418579f), mix(_S660, _S654 * vec3<f32>((0.74000000953674316f * rayVariance_0)), exp(_S650 * vec3<f32>(15.0f, 6.0f, 5.0f))), vec3<f32>((screenCoverage_0(_S636) * smoothstep(0.0f, 0.023000000044703484f, aeration_0)))), _S624, vec3<f32>(((0.11999999731779099f + 0.87999999523162842f * _S657) * smoothstep(-0.0030000000260770321f, 0.012000000104308128f, aeration_0)))) + vec3<f32>(3.2000000476837158f, 2.7999999523162842f, 2.25f) * _S659;
    }
    else
    {
        color_8 = mix(color_8, s_11.paint_0.xyz * vec3<f32>((0.80000001192092896f + _S649)), vec3<f32>(saturate(s_11.paint_0.w * 1.4199999570846558f)));
    }
    var aeration_1 : f32 = s_11.normal_2.w;
    if(_S594)
    {
        _S592 = _S600;
    }
    else
    {
        _S592 = false;
    }
    if(_S592)
    {
        aeration_0 = max(aeration_1, (1.0f - smoothstep(0.039999999105930328f, 0.15999999642372131f, _S587)) * (smoothstep(0.0f, 0.02500000037252903f, aeration_0) * (1.0f - smoothstep(0.039999999105930328f, 0.20999999344348907f, aeration_0))) * (0.34000000357627869f + 0.36000001430511475f * saturate(0.5f + 0.5f * (_S583.y - _S608) / frame_0.waterPlane_0.y) + 0.12999999523162842f * _S591.y + 0.079999998211860657f * _S591.x));
    }
    else
    {
        aeration_0 = aeration_1;
    }
    if((aeration_0 > 0.0010000000474974513f))
    {
        var _S661 : f32 = 1.0f - smoothstep(0.016000000759959221f, 0.11500000208616257f, _S587);
        if((_S661 > 0.0f))
        {
            var _S662 : f32 = frame_0.motion_0.y / 120.0f;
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
                var _S663 : vec2<f32> = _S586 + vec2<f32>(0.0f, (f32(i_11) - 1.5f) * _S662 * 0.25f);
                var filmSum_0 : f32 = bubble_0 + film_0((_S663 + vec2<f32>(0.024000000208616257f) * _S591 + vec2<f32>(0.014000000432133675f) * sin(vec2<f32>(24.0f) * _S663.yx + _S589 * _S591)) * vec2<f32>(15.0f, 8.0f));
                i_11 = i_11 + i32(1);
                bubble_0 = filmSum_0;
            }
            bubble_0 = mix(0.43000000715255737f, bubble_0 * 0.25f, _S661);
        }
        else
        {
            bubble_0 = 0.43000000715255737f;
        }
        var _S664 : f32 = saturate(aeration_0);
        var _S665 : f32 = smoothstep(0.15999999642372131f, 0.86000001430511475f, _S664 * (0.38999998569488525f + 1.2200000286102295f * bubble_0 + 0.11999999731779099f * _S591.x * _S661));
        color_8 = mix(color_8, mix(vec3<f32>(0.037999998778104782f, 0.34000000357627869f, 0.49000000953674316f), vec3<f32>(0.77999997138977051f, 0.97000002861022949f, 1.0f), vec3<f32>(_S665)) * vec3<f32>((0.61000001430511475f + 0.64999997615814209f * _S649 * (0.41999998688697815f + 0.57999998331069946f * saturate(dot(_S599, frame_0.sun_0.xyz))))), vec3<f32>(saturate(_S664 * 0.11999999731779099f + _S665 * 0.81000000238418579f)));
    }
    return vec4<f32>(aerial_0(mist_0(color_8, _S584), _S583), 0.0f);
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
fn shade( _S666 : pixelInput_11, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_11
{
    var _S667 : Surface_0 = Surface_0( clip_8, _S666.point_17, _S666.normal_16, _S666.paint_16, _S666.station_9, _S666.transfer_8 );
    var _S668 : vec3<f32> = _S666.normal_16.xyz;
    if(((dot(_S668, _S668)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S669 : vec3<f32> = _S666.point_17.xyz;
    var _S670 : vec3<f32> = frame_0.eye_0.xyz - _S669;
    var _S671 : f32 = _S666.point_17.w;
    if(!water_0(_S671))
    {
        var _S672 : f32;
        if(((abs(_S671 - 5.0f)) < 0.5f))
        {
            _S672 = clip_8.w;
        }
        else
        {
            if(publishesDepth_0())
            {
                _S672 = - clip_8.w;
            }
            else
            {
                _S672 = 0.0f;
            }
        }
        var _S673 : bool;
        if(((frame_0.optics_0.y) > 2.5f))
        {
            _S673 = ((abs(_S671 - 30.0f)) < 0.5f);
        }
        else
        {
            _S673 = false;
        }
        if(_S673)
        {
            var _S674 : pixelOutput_11 = pixelOutput_11( vec4<f32>(solid_0(_S667, frame_0.eye_0.xyz), _S672) );
            return _S674;
        }
        var _S675 : pixelOutput_11 = pixelOutput_11( vec4<f32>(aerial_0(mist_0(solid_0(_S667, frame_0.eye_0.xyz), _S670), _S669), _S672) );
        return _S675;
    }
    var _S676 : pixelOutput_11 = pixelOutput_11( shadeWater_0(_S667, ((frame_0.waterPlane_0.z) > 0.0f)) );
    return _S676;
}

struct ScreenPoint_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_6 : vec2<f32>,
};

fn screen_0( id_0 : ptr<function, u32>) -> ScreenPoint_0
{
    var s_12 : ScreenPoint_0;
    var _S677 : vec2<f32> = vec2<f32>(f32(((((*id_0) << (u32(1)))) & (u32(2)))), f32(((*id_0) & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_12.ndc_6 = _S677;
    s_12.clip_9 = vec4<f32>(_S677, 1.0f, 1.0f);
    return s_12;
}

@vertex
fn screen(@builtin(vertex_index) id_1 : u32) -> ScreenPoint_0
{
    var s_13 : ScreenPoint_0;
    var _S678 : vec2<f32> = vec2<f32>(f32((((id_1 << (u32(1)))) & (u32(2)))), f32((id_1 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_13.ndc_6 = _S678;
    s_13.clip_9 = vec4<f32>(_S678, 1.0f, 1.0f);
    return s_13;
}

@vertex
fn screenFar(@builtin(vertex_index) id_2 : u32) -> ScreenPoint_0
{
    var _S679 : u32 = id_2;
    var _S680 : ScreenPoint_0 = screen_0(&(_S679));
    var s_14 : ScreenPoint_0 = _S680;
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
fn sky( _S681 : pixelInput_12) -> pixelOutput_12
{
    var _S682 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S683 : vec4<f32> = Transform_apply_0(&(_S682), vec4<f32>(_S681.ndc_7, 0.5f, 1.0f));
    var _S684 : vec3<f32> = normalize(_S683.xyz - frame_0.eye_0.xyz * vec3<f32>(_S683.w));
    var _S685 : pixelOutput_12 = pixelOutput_12( vec4<f32>(skyline_0(_S684, 0.0f, frame_0.motion_0.w) + beam_0(_S684, 60.0f), 0.0f) );
    return _S685;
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
    var _S686 : Patch_0;
    _S686.beat_0 = beat_1;
    _S686.swell_0 = swell_1;
    _S686.glow_1 = glow_2;
    _S686.tension_0 = tension_1;
    return _S686;
}

fn rotate_0( p_22 : vec2<f32>,  a_2 : f32) -> vec2<f32>
{
    return p_22 * vec2<f32>(cos(a_2)) + vec2<f32>(- p_22.y, p_22.x) * vec2<f32>(sin(a_2));
}

fn setting_0( p_23 : vec3<f32>,  c_5 : Patch_0) -> vec2<f32>
{
    var _S687 : vec3<f32> = p_23;
    var _S688 : vec2<f32> = rotate_0(p_23.xz, 0.31999999284744263f * c_5.beat_0 + p_23.y * (0.72000002861022949f + 0.2800000011920929f * cos(c_5.beat_0 * 0.51999998092651367f) + 0.5f * c_5.tension_0));
    _S687.x = _S688.x;
    _S687.z = _S688.y;
    var _S689 : f32 = (_S687[i32(1)] + 0.090000003576278687f * sin(5.0f * _S687.z + 3.1415901184082031f * c_5.beat_0)) / (1.0f - 0.11999999731779099f * c_5.swell_0);
    _S687[i32(1)] = _S689;
    var end_1 : f32 = abs(_S687.y) - 1.1399999856948853f;
    var level_0 : f32 = _S687.y / 0.37999999523162842f;
    var row_0 : f32 = clamp(round(level_0), -3.0f, 3.0f);
    _S687[i32(1)] = _S689 - row_0 * 0.37999999523162842f;
    var _S690 : vec2<f32> = rotate_0(_S687.xz, -0.6981317400932312f * round(atan2(_S687.z, _S687.x) / 0.6981317400932312f));
    _S687.x = _S690.x;
    _S687.z = _S690.y;
    _S687[i32(0)] = _S687[i32(0)] - (0.4699999988079071f + 0.065999999642372131f * cos(level_0 * 1.6000000238418579f - 1.3500000238418579f * c_5.beat_0) + 0.098999999463558197f * c_5.swell_0);
    var _S691 : vec3<f32> = abs(_S687);
    _S687 = _S691;
    var _S692 : f32 = _S691.x;
    var _S693 : f32 = _S691.y;
    var _S694 : f32 = _S691.z;
    return vec2<f32>((_S692 + _S693 + _S694 - (0.10599999874830246f + 0.045000001788139343f * c_5.swell_0 + 0.037000000476837158f * cos(2.0f * row_0 + c_5.beat_0))) * 0.57735002040863037f, min(length(_S691.xy), max(end_1, min(length(_S691.xz), length(vec2<f32>(_S692, (_S693 - _S694) * 0.7070000171661377f))))) - 0.010999999940395355f);
}

fn jewels_0( p_24 : vec3<f32>,  c_6 : Patch_0) -> f32
{
    var pair_0 : vec2<f32> = setting_0(p_24, c_6);
    return min(pair_0.x, pair_0.y);
}

fn slipFrame_0( p_25 : vec3<f32>,  c_7 : Patch_0) -> vec3<f32>
{
    var _S695 : vec3<f32> = p_25;
    var _S696 : vec2<f32> = rotate_0(p_25.xz, c_7.beat_0 * 0.40999999642372131f + p_25.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_7.beat_0) + 0.47999998927116394f * c_7.tension_0));
    _S695.x = _S696.x;
    _S695.z = _S696.y;
    _S695[i32(1)] = _S695[i32(1)] * (1.059999942779541f + 0.085000000894069672f * c_7.swell_0);
    return _S695;
}

fn meld_0( a_3 : f32,  b_2 : f32,  k_2 : f32) -> f32
{
    var _S697 : f32 = max(k_2 - abs(a_3 - b_2), 0.0f);
    return min(a_3, b_2) - _S697 * _S697 * 0.25f / k_2;
}

fn porcelain_0( p_26 : vec3<f32>,  c_8 : Patch_0) -> f32
{
    var _S698 : vec3<f32> = slipFrame_0(p_26, c_8);
    var _S699 : f32 = 0.31999999284744263f + 0.085000000894069672f * c_8.swell_0;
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
        var _S700 : f32 = f32(i_12);
        var phase_2 : f32 = 0.87000000476837158f * c_8.beat_0 + _S700 * 2.0999999046325684f;
        var _S701 : f32 = cos(phase_2);
        var _S702 : vec3<f32> = _S698 - vec3<f32>(0.0f, _S700 * 0.68000000715255737f, 0.12999999523162842f * _S701);
        var q_9 : vec3<f32> = _S702;
        var _S703 : vec2<f32> = rotate_0(_S702.xy, 0.62000000476837158f * sin(phase_2));
        q_9.x = _S703.x;
        q_9.y = _S703.y;
        q_9[i32(0)] = abs(q_9.x) - 0.28999999165534973f - 0.094999998807907104f * _S701;
        q_9[i32(1)] = q_9[i32(1)] * 0.80000001192092896f;
        var _S704 : f32 = meld_0(d_1, length(q_9) - _S699, 0.31000000238418579f);
        var _S705 : i32 = i_12 + i32(1);
        d_1 = _S704;
        i_12 = _S705;
    }
    return d_1 + 0.026000000536441803f * sin(10.0f * _S698.x + 2.0f * _S698.y) * cos(6.0f * _S698.z - c_8.beat_0 * 0.5f);
}

fn field_0( p_27 : vec3<f32>,  c_9 : Patch_0,  crystal_0 : bool) -> f32
{
    var _S706 : f32;
    if(crystal_0)
    {
        _S706 = jewels_0(p_27, c_9);
    }
    else
    {
        _S706 = porcelain_0(p_27, c_9);
    }
    return _S706;
}

fn gradient_0( p_28 : vec3<f32>,  c_10 : Patch_0,  crystal_1 : bool) -> vec3<f32>
{
    const _S707 : vec3<f32> = vec3<f32>(0.0020000000949949026f, 0.0f, 0.0f);
    const _S708 : vec3<f32> = vec3<f32>(0.0f, 0.0020000000949949026f, 0.0f);
    const _S709 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0020000000949949026f);
    return normalize(vec3<f32>(field_0(p_28 + _S707, c_10, crystal_1) - field_0(p_28 - _S707, c_10, crystal_1), field_0(p_28 + _S708, c_10, crystal_1) - field_0(p_28 - _S708, c_10, crystal_1), field_0(p_28 + _S709, c_10, crystal_1) - field_0(p_28 - _S709, c_10, crystal_1)));
}

fn material_2( p_29 : vec3<f32>,  ray_9 : vec3<f32>,  c_11 : Patch_0,  crystal_2 : bool,  mist_1 : vec3<f32>) -> vec3<f32>
{
    var n_9 : vec3<f32> = gradient_0(p_29, c_11, crystal_2);
    var key_0 : vec3<f32> = normalize(vec3<f32>(-0.64999997615814209f, 0.85000002384185791f, 0.54000002145767212f));
    var rim_0 : f32 = pow(saturate(1.0f + dot(n_9, ray_9)), 2.0f);
    var ao_0 : f32 = saturate(field_0(p_29 + n_9 * vec3<f32>(0.14000000059604645f), c_11, crystal_2) / 0.14000000059604645f);
    var n_10 : vec3<f32>;
    var col_0 : vec3<f32>;
    if(crystal_2)
    {
        var ink_0 : vec3<f32> = mix(vec3<f32>(0.012000000104308128f, 0.68999999761581421f, 0.8399999737739563f), vec3<f32>(1.6000000238418579f, 0.34000000357627869f, 0.043999999761581421f), vec3<f32>(smoothstep(0.36000001430511475f, 0.8399999737739563f, sin(6.0f * p_29.y - c_11.beat_0 * 1.5700000524520874f + 2.0f * p_29.z))));
        var facet_0 : f32 = pow(saturate(dot(n_9, key_0) * 0.5f + 0.5f), 3.0f);
        var col_1 : vec3<f32> = ink_0 * vec3<f32>((0.054999999701976776f + 0.70999997854232788f * facet_0 + rim_0 * 1.7000000476837158f + 0.62999999523162842f * c_11.glow_1 * ao_0));
        var pair_1 : vec2<f32> = setting_0(p_29, c_11);
        var _S710 : f32 = pair_1.y;
        var _S711 : f32 = pair_1.x;
        if((_S710 < _S711))
        {
            n_10 = vec3<f32>(0.37000000476837158f, 0.49000000953674316f, 0.56000000238418579f) * vec3<f32>((0.090000003576278687f + facet_0 + 0.41999998688697815f * rim_0)) + ink_0 * vec3<f32>(0.17000000178813934f);
        }
        else
        {
            n_10 = col_1 + vec3<f32>(0.95999997854232788f, 0.63999998569488525f, 0.20999999344348907f) * vec3<f32>((1.0f - smoothstep(0.0f, 0.016000000759959221f, abs(_S711 - _S710))));
        }
        var col_2 : vec3<f32> = n_10 * vec3<f32>((0.15999999642372131f + 1.8400000333786011f * smoothstep(-0.52999997138977051f, 0.60000002384185791f, - dot(ray_9, p_29)))) + mist_1;
        n_10 = n_9;
        col_0 = col_2;
    }
    else
    {
        var q_10 : vec3<f32> = slipFrame_0(p_29, c_11);
        var _S712 : f32 = q_10.y;
        var _S713 : f32 = q_10.z;
        var _S714 : f32 = q_10.x;
        var _S715 : f32 = 7.0f * _S714 + 2.0f * _S712;
        var rings_1 : f32 = _S712 + 0.17000000178813934f * _S713 + 0.045000001788139343f * sin(_S715);
        var phase_3 : f32 = rings_1 * 123.0f + 1.2000000476837158f * sin(21.0f * rings_1);
        var _S716 : vec3<f32> = normalize(vec3<f32>(0.31999999284744263f * cos(_S715), 1.0f, 0.17000000178813934f));
        var grain_2 : vec3<f32> = _S716;
        var _S717 : vec2<f32> = rotate_0(_S716.xz, - c_11.beat_0 * 0.40999999642372131f - p_29.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_11.beat_0) + 0.47999998927116394f * c_11.tension_0));
        grain_2.x = _S717.x;
        grain_2.z = _S717.y;
        var resolve_0 : f32 = saturate(- dot(ray_9, n_9) * 1.7000000476837158f - 0.18000000715255737f);
        var n_11 : vec3<f32> = normalize(n_9 + grain_2 * vec3<f32>((0.043000001460313797f * cos(phase_3) * resolve_0 + 0.045000001788139343f * sin(rings_1 * 31.0f))));
        var light_10 : f32 = saturate(0.52999997138977051f + 0.56000000238418579f * dot(n_11, key_0));
        var slip_0 : f32 = smoothstep(0.25999999046325684f, 0.72000002861022949f, sin(8.0f * rings_1 + 0.94999998807907104f * sin(4.0f * _S714 - 3.0f * _S713)));
        var col_3 : vec3<f32> = mix(mix(vec3<f32>(0.27000001072883606f, 0.0060000000521540642f, 0.13699999451637268f), vec3<f32>(1.6200000047683716f, 0.51999998092651367f, 0.20999999344348907f), vec3<f32>((light_10 * light_10))), vec3<f32>(1.2200000286102295f, 0.73000001907348633f, 0.46000000834465027f) * vec3<f32>((0.17000000178813934f + 0.92000001668930054f * light_10)), vec3<f32>((slip_0 * 0.46000000834465027f))) * vec3<f32>((1.0f + 0.028000000864267349f * resolve_0 * sin(phase_3))) * vec3<f32>((0.18999999761581421f + 0.93000000715255737f * light_10)) * vec3<f32>((0.14000000059604645f + 0.92000001668930054f * ao_0)) + vec3<f32>(0.8399999737739563f, 0.51999998092651367f, 0.28999999165534973f) * vec3<f32>(pow(saturate(dot(reflect(ray_9, n_11), normalize(vec3<f32>(-0.2800000011920929f, 0.94999998807907104f, -0.2199999988079071f)))), 6.0f)) * vec3<f32>(ao_0) * vec3<f32>((0.34999999403953552f + 0.43999999761581421f * slip_0)) + vec3<f32>(0.090000003576278687f, 0.63999998569488525f, 1.1499999761581421f) * vec3<f32>(rim_0) * vec3<f32>((0.33000001311302185f + c_11.glow_1));
        n_10 = n_11;
        col_0 = col_3;
    }
    var r_6 : vec3<f32> = reflect(ray_9, n_10);
    var _S718 : f32 = saturate(dot(r_6, key_0));
    var _S719 : f32;
    if(crystal_2)
    {
        _S719 = 16.0f;
    }
    else
    {
        _S719 = 45.0f;
    }
    return col_0 + (vec3<f32>(pow(_S718, _S719)) * vec3<f32>(2.0f, 1.8700000047683716f, 1.3999999761581421f) + vec3<f32>(pow(saturate(dot(r_6, normalize(vec3<f32>(1.0f, 0.20000000298023224f, -0.47999998927116394f)))), 13.0f)) * vec3<f32>(0.38999998569488525f, 1.0f, 1.7999999523162842f)) * vec3<f32>((0.60000002384185791f + 1.6000000238418579f * c_11.glow_1));
}

struct StudySample_0
{
    @location(0) color_9 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

@fragment
fn study(@builtin(position) position_1 : vec4<f32>, @builtin(sample_index) sample_0 : u32) -> StudySample_0
{
    var hit_1 : bool;
    var c_12 : Patch_0 = Patch_x24init_0(frame_0.patchControls_0.x, frame_0.patchControls_0.y, frame_0.patchControls_0.z, frame_0.patchControls_0.w);
    var crystal_3 : bool = ((frame_0.optics_0.x) > 1.5f);
    var _S720 : vec2<f32>;
    if((sample_0 < u32(2)))
    {
        _S720 = vec2<f32>(0.25f, 0.64999997615814209f);
    }
    else
    {
        _S720 = vec2<f32>(0.64999997615814209f, -0.25f);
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
    var ndc_8 : vec2<f32> = (floor(position_1.xy) + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f) + _S720 * vec2<f32>(distance_1) * frame_0.motion_0.zw;
    var uv_7 : vec2<f32> = ndc_8 * vec2<f32>(frame_0.optics_0.z, 1.0f) / vec2<f32>(min(frame_0.optics_0.z, 0.5625f));
    var _S721 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S722 : vec4<f32> = Transform_apply_0(&(_S721), vec4<f32>(ndc_8, 0.5f, 1.0f));
    const center_3 : vec3<f32> = vec3<f32>(0.0f, 1.6499999761581421f, 0.0f);
    const flip_0 : vec3<f32> = vec3<f32>(1.0f, 1.0f, -1.0f);
    var ro_0 : vec3<f32> = (frame_0.eye_0.xyz - center_3) * flip_0;
    var ray_10 : vec3<f32> = normalize(_S722.xyz - frame_0.eye_0.xyz * vec3<f32>(_S722.w)) * flip_0;
    var bg_0 : vec3<f32>;
    if(crystal_3)
    {
        bg_0 = vec3<f32>(0.0010000000474974513f, 0.0040000001899898052f, 0.014000000432133675f);
    }
    else
    {
        bg_0 = vec3<f32>(0.02199999988079071f, 0.0060000000521540642f, 0.032000001519918442f);
    }
    var p_30 : vec3<f32>;
    if(crystal_3)
    {
        p_30 = vec3<f32>(0.0f, 0.071999996900558472f, 0.082000002264976501f);
    }
    else
    {
        p_30 = vec3<f32>(0.18999999761581421f, 0.024000000208616257f, 0.0099999997764825821f);
    }
    var bg_1 : vec3<f32> = bg_0 + p_30 * vec3<f32>(exp(-1.5f * length(uv_7 + vec2<f32>(0.5f, -0.6600000262260437f))));
    var nearest_0 : f32 = - dot(ro_0, ray_10);
    var foot_0 : vec3<f32> = ro_0 + vec3<f32>(nearest_0) * ray_10;
    var span2_0 : f32 = 2.7224998474121094f - dot(foot_0, foot_0);
    var halfChord_0 : f32 = sqrt(max(0.0f, span2_0));
    var _S723 : f32 = nearest_0 - halfChord_0;
    p_30 = ro_0;
    var i_13 : i32 = i32(0);
    distance_1 = _S723;
    var aura_0 : f32 = 0.0f;
    loop
    {
        if((span2_0 >= 0.0f))
        {
            var _S724 : i32;
            if(crystal_3)
            {
                _S724 = i32(160);
            }
            else
            {
                _S724 = i32(100);
            }
            hit_1 = (i_13 < _S724);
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
        var p_31 : vec3<f32> = ro_0 + vec3<f32>(distance_1) * ray_10;
        var d_2 : f32 = field_0(p_31, c_12, crystal_3);
        if((d_2 < 0.0010000000474974513f))
        {
            hit_1 = true;
            p_30 = p_31;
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
        var _S725 : f32;
        if(crystal_3)
        {
            _S725 = 0.46000000834465027f;
        }
        else
        {
            _S725 = 0.57999998331069946f;
        }
        var distance_2 : f32 = distance_1 + d_2 * _S725;
        if((distance_2 > (nearest_0 + halfChord_0)))
        {
            hit_1 = false;
            p_30 = p_31;
            aura_0 = aura_1;
            break;
        }
        var _S726 : i32 = i_13 + i32(1);
        p_30 = p_31;
        i_13 = _S726;
        distance_1 = distance_2;
        aura_0 = aura_1;
    }
    var mist_2 : vec3<f32> = vec3<f32>(aura_0) * vec3<f32>(0.019999999552965164f, 0.38999998569488525f, 0.56999999284744263f) * vec3<f32>((0.69999998807907104f + c_12.glow_1));
    var result_0 : StudySample_0;
    result_0.color_9 = vec4<f32>(bg_1 + mist_2, 0.0f);
    result_0.depth_0 = 1.0f;
    if(hit_1)
    {
        var _S727 : Transform_std140_0 = frame_0.camera_0;
        var _S728 : vec4<f32> = Transform_apply_0(&(_S727), vec4<f32>(center_3 + p_30 * flip_0, 1.0f));
        result_0.depth_0 = _S728.z / _S728.w;
        result_0.color_9 = vec4<f32>(material_2(p_30, ray_10, c_12, crystal_3, mist_2), 1.0f);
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
fn shadeTerrain( _S729 : pixelInput_13, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_13
{
    var _S730 : Surface_0;
    _S730.clip_0 = clip_10;
    _S730.point_2 = _S729.point_18;
    _S730.normal_2 = _S729.normal_17;
    _S730.paint_0 = _S729.paint_17;
    _S730.station_1 = _S729.station_10;
    _S730.transfer_0 = _S729.transfer_9;
    if(((dot(_S730.normal_2.xyz, _S730.normal_2.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S730.point_2[i32(3)] = select(24.0f, 25.0f, ((_S730.point_2.w) > 24.5f));
    var _S731 : vec3<f32> = _S730.point_2.xyz;
    var _S732 : vec3<f32> = frame_0.eye_0.xyz;
    var _S733 : pixelOutput_13 = pixelOutput_13( vec4<f32>(aerial_0(mist_0(shadeMaterial_0(_S730, _S732, vec4<f32>(0.0f), frame_0.motion_0.w), _S732 - _S731), _S731), 0.0f) );
    return _S733;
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
fn shadeLake( _S734 : pixelInput_14, @builtin(position) clip_11 : vec4<f32>) -> pixelOutput_14
{
    var _S735 : Surface_0;
    _S735.clip_0 = clip_11;
    _S735.point_2 = _S734.point_19;
    _S735.normal_2 = _S734.normal_18;
    _S735.paint_0 = _S734.paint_18;
    _S735.station_1 = _S734.station_11;
    _S735.transfer_0 = _S734.transfer_10;
    if(((dot(_S735.normal_2.xyz, _S735.normal_2.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S735.point_2[i32(3)] = 1.3999999761581421f;
    var _S736 : pixelOutput_14 = pixelOutput_14( shadeWater_0(_S735, true) );
    return _S736;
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
fn shadeDry( _S737 : pixelInput_15, @builtin(position) clip_12 : vec4<f32>) -> pixelOutput_15
{
    var _S738 : Surface_0 = Surface_0( clip_12, _S737.point_20, _S737.normal_19, _S737.paint_19, _S737.station_12, _S737.transfer_11 );
    var _S739 : vec3<f32> = _S737.normal_19.xyz;
    if(((dot(_S739, _S739)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S740 : vec3<f32> = _S737.point_20.xyz;
    var _S741 : vec3<f32> = frame_0.eye_0.xyz;
    var _S742 : bool;
    if(((frame_0.optics_0.y) > 2.5f))
    {
        _S742 = ((abs(_S737.point_20.w - 30.0f)) < 0.5f);
    }
    else
    {
        _S742 = false;
    }
    var _S743 : f32;
    if(_S742)
    {
        var _S744 : vec3<f32> = solid_0(_S738, _S741);
        if(publishesDepth_0())
        {
            _S743 = - clip_12.w;
        }
        else
        {
            _S743 = 0.0f;
        }
        var _S745 : pixelOutput_15 = pixelOutput_15( vec4<f32>(_S744, _S743) );
        return _S745;
    }
    var _S746 : vec3<f32> = aerial_0(mist_0(solid_0(_S738, _S741), _S741 - _S740), _S740);
    if(((abs(_S737.point_20.w - 5.0f)) < 0.5f))
    {
        _S743 = clip_12.w;
    }
    else
    {
        if(publishesDepth_0())
        {
            _S743 = - clip_12.w;
        }
        else
        {
            _S743 = 0.0f;
        }
    }
    var _S747 : pixelOutput_15 = pixelOutput_15( vec4<f32>(_S746, _S743) );
    return _S747;
}
