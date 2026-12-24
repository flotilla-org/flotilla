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

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S124 : Reflectance_0;
    _S124.f0_0 = f0_1;
    _S124.diffuse_0 = diffuse_1;
    return _S124;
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

fn skyline_0( ray_4 : vec3<f32>,  blur_0 : f32) -> vec3<f32>
{
    var color_0 : vec3<f32> = environment_0(ray_4, blur_0);
    var _S125 : bool;
    if((frame_0.lighting_0.sky_0) != u32(1))
    {
        _S125 = true;
    }
    else
    {
        _S125 = ((frame_0.motion_0.y) <= 0.0f);
    }
    if(_S125)
    {
        _S125 = true;
    }
    else
    {
        _S125 = ((ray_4.y) > 0.31999999284744263f);
    }
    if(_S125)
    {
        _S125 = true;
    }
    else
    {
        _S125 = ((ray_4.y) < -0.090000003576278687f);
    }
    if(_S125)
    {
        return color_0;
    }
    var _S126 : f32 = atan2(ray_4.x, ray_4.z);
    var _S127 : f32 = exp(-4.0f * length(ray_4 - frame_0.sun_0.xyz));
    var _S128 : f32 = frame_0.motion_0.w + 0.18000000715255737f * blur_0;
    var _S129 : f32 = 0.2199999988079071f - (0.056000001728534698f * abs(sin(5.0f * _S126 + 0.64999997615814209f * sin(8.0f * _S126))) + 0.028000000864267349f * abs(sin(17.0f * _S126))) - 0.017999999225139618f * abs(sin(69.0f * _S126 + 0.89999997615814209f * sin(31.0f * _S126))) - 0.008999999612569809f * abs(sin(180.0f * _S126 + 1.3999999761581421f * sin(113.0f * _S126)));
    var _S130 : f32 = ray_4.y;
    var _S131 : f32 = max(0.0f, _S129 - _S130);
    var _S132 : f32 = 31.0f * _S130;
    var _S133 : f32 = _S126 + _S131 * (0.37999999523162842f * sin(9.0f * _S126) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S126 + _S132);
    const _S134 : vec3<f32> = vec3<f32>(0.048000000417232513f, 0.030999999493360519f, 0.12600000202655792f);
    const _S135 : vec3<f32> = vec3<f32>(0.20000000298023224f, 0.094999998807907104f, 0.20999999344348907f);
    var _S136 : f32 = 0.31999999284744263f * _S127;
    var _S137 : f32 = smoothstep(-0.079999998211860657f, 0.014999999664723873f, _S130);
    var _S138 : f32 = _S126 + 1.7359999418258667f;
    var _S139 : f32 = 0.15099999308586121f - (0.056000001728534698f * abs(sin(5.0f * _S138 + 0.64999997615814209f * sin(8.0f * _S138))) + 0.028000000864267349f * abs(sin(17.0f * _S138))) - 0.017999999225139618f * abs(sin(69.0f * _S138 + 0.89999997615814209f * sin(31.0f * _S138))) - 0.008999999612569809f * abs(sin(180.0f * _S138 + 1.3999999761581421f * sin(113.0f * _S138)));
    var _S140 : f32 = max(0.0f, _S139 - _S130);
    var _S141 : f32 = _S138 + _S140 * (0.37999999523162842f * sin(9.0f * _S138) - 0.31999999284744263f) + 0.0040000001899898052f * sin(71.0f * _S138 + _S132);
    return mix(mix(color_0, mix(_S134, _S135, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S133 + 0.64999997615814209f * sin(83.0f * _S133)) + 0.49000000953674316f * sin(138.0f * _S133 - 62.0f * _S131) + 0.20999999344348907f * sin(351.0f * _S133 + 93.0f * _S131)))), vec3<f32>(((1.0f - saturate(0.57999998331069946f + _S136 + 1.9500000476837158f * _S131)) * (1.0f - smoothstep(_S129 - _S128, _S129 + _S128, _S130)) * _S137))), mix(_S134, _S135, vec3<f32>(smoothstep(-0.46000000834465027f, 0.56000000238418579f, sin(41.0f * _S141 + 0.64999997615814209f * sin(83.0f * _S141)) + 0.49000000953674316f * sin(138.0f * _S141 - 62.0f * _S140) + 0.20999999344348907f * sin(351.0f * _S141 + 93.0f * _S140)))), vec3<f32>(((1.0f - saturate(0.35999998450279236f + _S136 + 1.9500000476837158f * _S140)) * (1.0f - smoothstep(_S139 - _S128, _S139 + _S128, _S130)) * _S137)));
}

fn lightStrips_0( p_8 : vec3<f32>,  n_5 : vec3<f32>,  r_0 : vec3<f32>,  albedo_0 : vec3<f32>,  fresnel_0 : f32,  blur_1 : f32,  generalOnly_0 : bool) -> vec3<f32>
{
    var _S142 : vec3<f32> = vec3<f32>(0.0f);
    var i_2 : u32 = u32(0);
    var sum_0 : vec3<f32> = _S142;
    loop
    {
        if((i_2 < (frame_0.lighting_0.strips_0)))
        {
        }
        else
        {
            break;
        }
        var _S143 : StripLight_std430_0 = strips_1[i_2];
        var _S144 : bool;
        if(generalOnly_0)
        {
            _S144 = (_S143.radiance_0.w) == 0.0f;
        }
        else
        {
            _S144 = false;
        }
        if(_S144)
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S145 : vec3<f32> = _S143.center_1.xyz - p_8;
        var _S146 : f32 = max(dot(_S145, _S145), 0.0099999997764825821f);
        var _S147 : f32 = 1.0f - smoothstep(64.0f, 144.0f, _S146);
        var _S148 : bool;
        if((_S147 <= 0.0f))
        {
            _S148 = true;
        }
        else
        {
            _S148 = ((_S145.y) <= 0.0f);
        }
        if(_S148)
        {
            i_2 = i_2 + u32(1);
            continue;
        }
        var _S149 : f32 = _S143.center_1.w;
        var _S150 : f32 = _S143.across_0.w;
        var _S151 : vec2<f32> = vec2<f32>(_S149, _S150);
        var _S152 : f32 = _S145.y;
        var light_3 : vec3<f32> = albedo_0 * vec3<f32>((saturate(dot(n_5, _S145) * _S152 / _S146) * (4.0f * _S149 * _S150 / _S146) * 0.31830999255180359f));
        var _S153 : f32 = r_0.y;
        var light_4 : vec3<f32>;
        if((_S153 > 0.10000000149011612f))
        {
            var _S154 : f32 = _S152 / _S153;
            var _S155 : vec3<f32> = r_0 * vec3<f32>(_S154) - _S145;
            var _S156 : vec3<f32> = _S143.across_0.xyz;
            var _S157 : vec2<f32> = vec2<f32>(dot(_S155, _S156), dot(_S155, cross(_S156, vec3<f32>(0.0f, 1.0f, 0.0f))));
            var _S158 : f32 = max(0.035000000149011612f, _S154 * blur_1);
            var _S159 : vec2<f32> = vec2<f32>(- _S158);
            var _S160 : vec2<f32> = vec2<f32>(_S158);
            var _S161 : vec2<f32> = smoothstep(_S159, _S160, _S157 + _S151) - smoothstep(_S159, _S160, _S157 - _S151);
            light_4 = light_3 + vec3<f32>((fresnel_0 * _S161.x * _S161.y));
        }
        else
        {
            light_4 = light_3;
        }
        sum_0 = sum_0 + light_4 * _S143.radiance_0.xyz * vec3<f32>(_S147);
        i_2 = i_2 + u32(1);
    }
    return sum_0;
}

fn shadeMaterial_0( s_5 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>) -> vec3<f32>
{
    var _S162 : vec3<f32> = s_5.point_1.xyz;
    var _S163 : vec3<f32> = eye_1 - _S162;
    var _S164 : vec3<f32> = normalize(_S163);
    var _S165 : vec3<f32> = frame_0.sun_0.xyz;
    var _S166 : vec3<f32> = normalize(s_5.normal_1.xyz);
    var n_6 : vec3<f32> = _S166;
    if(((dot(_S166, _S164)) < 0.0f))
    {
        n_6 = - n_6;
    }
    var _S167 : f32 = s_5.point_1.w;
    var _S168 : f32 = s_5.normal_1.w;
    var rough_2 : f32 = clamp(_S168, 0.11999999731779099f, 1.0f);
    var paint_5 : vec3<f32> = s_5.paint_0.xyz;
    var _S169 : f32 = 1.0f - s_5.transfer_0.w;
    if(((abs(_S167 - 24.5f)) < 0.75f))
    {
        mineralSurface_0(_S162, frame_0.motion_0.w / max(9.9999997473787516e-06f, s_5.clip_0.w * max(0.15000000596046448f, dot(n_6, _S164))), (_S167 > 24.5f), &(paint_5), &(n_6), &(rough_2));
    }
    var _S170 : bool;
    if(((abs(_S167 + 4.5f)) < 0.75f))
    {
        _S170 = ((abs(s_5.station_1.x)) < 4.5f);
    }
    else
    {
        _S170 = false;
    }
    var _S171 : vec2<f32>;
    var access_0 : f32;
    var grit_1 : f32;
    if(_S170)
    {
        if((frame_0.lighting_0.vehicles_0) != u32(0))
        {
            if(((frame_0.course_0.z) < 0.0f))
            {
                _S171 = _S162.xz;
            }
            else
            {
                _S171 = s_5.station_1;
            }
            access_0 = roadSky_0(_S171);
        }
        else
        {
            access_0 = _S169;
        }
        var _S172 : f32 = s_5.station_1.x;
        var _S173 : vec2<f32> = vec2<f32>(_S172, s_5.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y);
        var _S174 : f32 = abs(frame_0.motion_0.y) / 120.0f;
        if((_S174 < 0.02199999988079071f))
        {
            grit_1 = aggregateNoise_0(_S173 * vec2<f32>(46.0f)) * (1.0f - smoothstep(0.0060000000521540642f, 0.02199999988079071f, _S174));
        }
        else
        {
            grit_1 = 0.0f;
        }
        var _S175 : f32 = abs(_S172);
        var _S176 : f32 = 1.0f - smoothstep(0.0099999997764825821f, 0.25f, abs(abs(_S175 - 1.8400000333786011f) - 0.76999998092651367f));
        var _S177 : f32 = grit_1 + 0.62000000476837158f * aggregateNoise_0(_S173 * vec2<f32>(23.0f, 1.7000000476837158f)) + 0.2800000011920929f * aggregateNoise_0(_S173 * vec2<f32>(5.0f, 2.0f));
        var _S178 : f32 = smoothstep(0.2800000011920929f, 0.69999998807907104f, rough_2) * (1.0f - smoothstep(4.0f, 4.5f, _S175));
        paint_5 = paint_5 * vec3<f32>((1.0f + _S178 * (0.47999998927116394f * _S177 - 0.14000000059604645f * _S176)));
        rough_2 = clamp(rough_2 + _S178 * (0.25f * _S177 - 0.20999999344348907f * _S176), 0.11999999731779099f, 1.0f);
    }
    else
    {
        access_0 = _S169;
    }
    if(((abs(_S167 + 4.0f)) < 0.5f))
    {
        _S170 = ((abs(s_5.station_1.x)) > 5.625f);
    }
    else
    {
        _S170 = false;
    }
    if(_S170)
    {
        var z_1 : f32 = s_5.station_1.y + frame_0.motion_0.x * frame_0.motion_0.y;
        var across_1 : f32 = abs(s_5.station_1.x);
        var _S179 : f32 = _S162.y;
        var layer_0 : f32 = _S179 - 0.31999999284744263f * across_1 + 0.14000000059604645f * sin(z_1 * 1.2999999523162842f + across_1) + 0.045000001788139343f * sin(4.0999999046325684f * z_1 - 2.0f * across_1);
        var uv_1 : vec2<f32> = vec2<f32>(z_1 + 0.40000000596046448f * across_1, _S179 - 0.77999997138977051f * across_1);
        var grainy_0 : f32 = grain_0(uv_1 * vec2<f32>(4.3000001907348633f));
        var phase_0 : f32 = layer_0 * 16.0f + grainy_0 * 2.0f;
        var detail_1 : f32 = 1.0f - smoothstep(9.0f, 32.0f, length(_S163));
        var shelf_0 : f32 = sin(phase_0 + 0.34000000357627869f * sin(phase_0 * 2.0f));
        var seam_1 : f32 = pow(saturate(0.5f + 0.5f * shelf_0), 6.0f);
        var chip_0 : f32 = grain_0(uv_1 * vec2<f32>(21.0f)) * detail_1;
        var vein_0 : f32 = sin(phase_0 * 3.7000000476837158f + sin(5.0f * z_1)) * detail_1;
        var exposed_0 : f32 = smoothstep(5.625f, 6.375f, across_1) * (1.0f - saturate(s_5.paint_0.w * 2.0f));
        var _S180 : f32 = smoothstep(5.8125f, 6.1875f, across_1);
        var _S181 : f32 = _S180 * _S168;
        var _S182 : f32 = 1.0f - 0.88999998569488525f * _S181;
        var _S183 : f32 = aggregateNoise_0(uv_1 * vec2<f32>(0.72000002861022949f, 1.5399999618530273f));
        var _S184 : f32 = 0.37999999523162842f * _S183;
        var _S185 : vec3<f32> = vec3<f32>(exposed_0);
        paint_5 = mix(paint_5, mix(mix(vec3<f32>(0.024000000208616257f, 0.017999999225139618f, 0.054999999701976776f), vec3<f32>(0.43000000715255737f, 0.23999999463558197f, 0.23000000417232513f), vec3<f32>(saturate(0.23999999463558197f + 0.15999999642372131f * sin(layer_0 * 5.0f + _S183 * 3.0f) + 0.090000003576278687f * shelf_0 + 0.05000000074505806f * vein_0 + 0.20999999344348907f * n_6.y + 0.33000001311302185f * grainy_0 + 0.36000001430511475f * chip_0 + _S184))), vec3<f32>(0.68000000715255737f, 0.75999999046325684f, 0.88999998569488525f) * vec3<f32>((0.89999997615814209f + 0.23000000417232513f * chip_0 + 0.17000000178813934f * grainy_0)), vec3<f32>((smoothstep(0.41999998688697815f, 0.81999999284744263f, n_6.y + _S184 + 0.23999999463558197f * grainy_0 - 0.57999998331069946f * _S181) * smoothstep(3.2000000476837158f, 7.4000000953674316f, _S179 + 1.6000000238418579f * _S183)))) * vec3<f32>((1.0f - 0.43999999761581421f * seam_1)), _S185);
        rough_2 = mix(mix(rough_2, 0.72000002861022949f, _S180), 0.62000000476837158f + 0.20000000298023224f * seam_1 + 0.2800000011920929f * chip_0, exposed_0);
        n_6 = normalize(n_6 + (vec3<f32>(0.0f, 1.0f, 0.0f) - n_6 * vec3<f32>(n_6.y)) * _S185 * vec3<f32>((0.12999999523162842f * cos(phase_0) + 0.070000000298023224f * vein_0 + 0.44999998807907104f * chip_0 + 0.2800000011920929f * grainy_0)));
        access_0 = _S182;
    }
    var _S186 : f32 = visibility_0(_S162, n_6);
    if((_S167 > 5.5f))
    {
        _S170 = (_S167 < 9.5f);
    }
    else
    {
        _S170 = false;
    }
    if(_S170)
    {
        return matter_0(s_5, n_6, _S164, _S165, _S186);
    }
    if(((abs(_S167 - 23.0f)) < 0.5f))
    {
        return paint_5 * (vec3<f32>(s_5.paint_0.w) * frame_0.skyLight_0.xyz + vec3<f32>((_S186 * saturate(dot(n_6, _S165)))) * frame_0.directLight_0.xyz);
    }
    var _S187 : bool = ((abs(_S167 - 20.0f)) < 0.5f);
    var _S188 : bool = ((abs(_S167 - 21.0f)) < 0.5f);
    if(_S187)
    {
        _S170 = ((s_5.paint_0.w) < -0.5f);
    }
    else
    {
        _S170 = false;
    }
    var _S189 : f32 = s_5.paint_0.w;
    var _S190 : i32;
    if((_S189 < -1.5f))
    {
        _S190 = i32(1);
    }
    else
    {
        _S190 = i32(0);
    }
    var _S191 : vec4<f32>;
    if(_S170)
    {
        _S191 = frame_0.surface_0[_S190];
    }
    else
    {
        _S191 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    if(_S170)
    {
        _S171 = frame_0.detail_0[_S190].xy;
    }
    else
    {
        _S171 = vec2<f32>(0.0f, 1.0f);
    }
    if(((abs(_S167 - 3.0f)) < 0.5f))
    {
        grit_1 = 0.81999999284744263f;
    }
    else
    {
        if(_S187)
        {
            grit_1 = _S191.y;
        }
        else
        {
            grit_1 = 0.0f;
        }
    }
    var _S192 : bool = ((abs(_S167 - 2.0f)) < 0.5f);
    var _S193 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S186)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(saturate(n_6.y * 0.68999999761581421f + 0.31000000238418579f)));
    var _S194 : f32 = saturate(dot(n_6, _S165));
    var _S195 : f32 = saturate(dot(n_6, _S164));
    var _S196 : vec3<f32> = normalize(_S164 + _S165);
    var _S197 : bool;
    if(_S187)
    {
        var _S198 : f32 = _S195 * _S195;
        paint_5 = paint_5 * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S198)) + vec3<f32>((0.041999999433755875f * (1.0f - _S198))) * sqrt(paint_5);
        rough_2 = max(rough_2, 0.31999999284744263f);
        var _S199 : f32 = smoothstep(470.0f, 1800.0f, _S195 * s_5.clip_0.w / max(frame_0.motion_0.w, 9.9999997473787516e-06f));
        if(_S170)
        {
            rough_2 = _S191.x;
        }
        var _S200 : f32 = _S191.w;
        if((_S200 > 0.0f))
        {
            var _S201 : f32 = s_5.station_1.x;
            var _S202 : f32 = _S201 + 0.023000000044703484f * sin(s_5.station_1.y * 5.0f + _S201 * 11.0f) + 0.010999999940395355f * aggregateNoise_0(s_5.station_1 * vec2<f32>(6.0f));
            paint_5 = paint_5 * vec3<f32>(mix(1.0f, 0.54000002145767212f + 0.9100000262260437f * (0.5f + 0.5f * sin(139.0f * _S202 + 2.0f * sin(37.0f * _S202))) + _S199 * 0.47999998927116394f * aggregateNoise_0(s_5.station_1 * vec2<f32>(390.0f, 14.0f)), _S200));
        }
        var _S203 : f32 = _S171.x;
        if((_S203 > 0.0f))
        {
            paint_5 = mix(paint_5, paint_5.zxy, vec3<f32>((smoothstep(0.11999999731779099f, 0.89999997615814209f, 1.0f - _S195) * 0.86000001430511475f * _S203)));
        }
        if((_S199 > 0.0f))
        {
            _S197 = ((_S171.y) > 0.0f);
        }
        else
        {
            _S197 = false;
        }
        if(_S197)
        {
            var _S204 : f32 = aggregateNoise_0(s_5.station_1 * vec2<f32>(485.0f));
            var _S205 : f32 = aggregateNoise_0(s_5.station_1 * vec2<f32>(-297.0f, 321.0f));
            var _S206 : f32 = _S199 * _S171.y;
            paint_5 = paint_5 * vec3<f32>((1.0f + _S206 * (0.41999998688697815f * _S204 + 0.18999999761581421f * _S205)));
            rough_2 = clamp(rough_2 + _S206 * (0.11999999731779099f * _S205 - 0.079999998211860657f * _S204), 0.11999999731779099f, 1.0f);
        }
    }
    var _S207 : f32 = saturate(dot(n_6, _S196));
    var _S208 : f32 = rough_2 * rough_2;
    var _S209 : f32 = _S208 * _S208;
    var _S210 : f32 = _S207 * _S207;
    var _S211 : f32 = 1.0f - _S210 * (1.0f - _S209);
    var _S212 : f32 = (rough_2 + 1.0f) * (rough_2 + 1.0f) * 0.125f;
    var _S213 : f32 = _S209 / (_S211 * _S211 * 4.0f * mix(_S194, 1.0f, _S212) * mix(_S195, 1.0f, _S212));
    var _S214 : Reflectance_0 = metallicWorkflow_0(paint_5, grit_1);
    var _S215 : vec3<f32> = reflectedRay_0(_S214, saturate(dot(_S196, _S164)));
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S197 = ((abs(_S167 - 24.0f)) < 0.5f);
    }
    else
    {
        _S197 = false;
    }
    var _S216 : vec3<f32> = _S214.diffuse_0 * _S193 * (vec3<f32>(access_0) + vec3<f32>(0.51999998092651367f) * s_5.transfer_0.xyz);
    var _S217 : vec3<f32> = paint_5;
    if(_S170)
    {
        _S170 = true;
    }
    else
    {
        _S170 = _S197;
    }
    if(_S170)
    {
        grit_1 = 0.0f;
    }
    else
    {
        grit_1 = _S189;
    }
    var color_1 : vec3<f32> = _S216 + _S217 * vec3<f32>(grit_1);
    if(_S197)
    {
        grit_1 = clamp(1.0f + 4.0f * _S189, 0.15000000596046448f, 4.0f);
    }
    else
    {
        grit_1 = 1.0f;
    }
    var _S218 : vec3<f32> = reflect(- _S164, n_6);
    var _S219 : vec3<f32> = bounce_0.xyz;
    var _S220 : vec3<f32> = vec3<f32>(bounce_0.w);
    var color_2 : vec3<f32> = color_1 + frame_0.directLight_0.xyz * vec3<f32>(_S186) * vec3<f32>(_S194) * vec3<f32>(grit_1) * ((vec3<f32>(1.0f) - _S215) * _S214.diffuse_0 + _S215 * vec3<f32>(min(_S213, 80.0f))) + vec3<f32>(access_0) * mix(environment_0(_S218, rough_2) + frame_0.rimLight_0.xyz * vec3<f32>(pow(saturate(dot(_S218, normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f)))), 10.0f)), _S219, _S220) * reflectedRay_0(_S214, _S195) * vec3<f32>((1.0f - 0.87999999523162842f * rough_2));
    if(_S187)
    {
        _S170 = ((_S191.z) > 0.0f);
    }
    else
    {
        _S170 = false;
    }
    if(_S170)
    {
        _S170 = true;
    }
    else
    {
        _S170 = _S188;
    }
    var color_3 : vec3<f32>;
    if(_S170)
    {
        var _S221 : f32 = pow(1.0f - _S195, 5.0f);
        var _S222 : f32 = 0.045000001788139343f + 0.95499998331069946f * _S221;
        var _S223 : vec3<f32> = mix(skyline_0(_S218, 0.11999999731779099f), _S219, _S220);
        if(_S188)
        {
            grit_1 = 0.18999999761581421f + 0.81000000238418579f * _S221;
        }
        else
        {
            grit_1 = _S222;
        }
        var _S224 : vec3<f32> = n_6;
        if(_S188)
        {
            color_3 = vec3<f32>(0.0f);
        }
        else
        {
            color_3 = _S214.diffuse_0;
        }
        var _S225 : f32;
        if(_S188)
        {
            _S225 = 0.023000000044703484f;
        }
        else
        {
            _S225 = 0.046999998390674591f;
        }
        var _S226 : vec3<f32> = lightStrips_0(_S162, _S224, _S218, color_3, grit_1, _S225, false);
        var _S227 : f32 = 0.00015999999595806003f / max(1.99999999495048542e-06f, pow(1.0f - _S210 * 0.99984002113342285f, 2.0f));
        if(_S188)
        {
            color_3 = paint_5 * vec3<f32>(0.23000000417232513f);
        }
        else
        {
            color_3 = color_2;
        }
        var _S228 : vec3<f32> = color_3 * vec3<f32>((1.0f - _S222)) + _S223 * vec3<f32>(grit_1) * vec3<f32>(access_0) + _S226 + vec3<f32>((_S186 * _S194 * min(_S227, 120.0f) * 0.045000001788139343f)) * vec3<f32>(1.0f, 0.74000000953674316f, 0.46000000834465027f);
        var _S229 : f32 = _S191.z;
        if(_S229 == 1.0f)
        {
            color_3 = _S228;
        }
        else
        {
            color_3 = mix(color_3, _S228, vec3<f32>(_S229));
        }
    }
    else
    {
        if((frame_0.lighting_0.fill_0) != u32(0))
        {
            color_3 = color_2 + lightStrips_0(_S162, n_6, _S218, _S214.diffuse_0, 0.039999999105930328f, max(0.039999999105930328f, rough_2 * 0.23000000417232513f), true);
        }
        else
        {
            color_3 = color_2;
        }
    }
    if(_S192)
    {
        color_3 = vec3<f32>(0.37999999523162842f) * color_3 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S195, 3.0f)));
    }
    return color_3;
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
fn captureFacing( _S230 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S231 : Surface_0 = Surface_0( clip_1, _S230.point_5, _S230.normal_5, _S230.paint_6, _S230.station_2, _S230.transfer_1 );
    var _S232 : vec3<f32> = _S230.point_5.xyz;
    var lane_2 : u32 = laneAt_0(_S232);
    var _S233 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        _S233 = water_0(_S230.point_5.w);
    }
    else
    {
        _S233 = false;
    }
    if(_S233)
    {
        var _S234 : pixelOutput_0 = pixelOutput_0( vec4<f32>(normalize(_S230.normal_5.xyz).xz, _S232.y, _S230.paint_6.w) );
        return _S234;
    }
    var _S235 : vec3<f32> = frame_0.lateral_0.xyz;
    var _S236 : f32;
    if(lane_2 == u32(0))
    {
        _S236 = 1.0f;
    }
    else
    {
        _S236 = -1.0f;
    }
    var toward_0 : vec3<f32> = _S235 * vec3<f32>(_S236);
    var _S237 : pixelOutput_0 = pixelOutput_0( vec4<f32>(shadeMaterial_0(_S231, _S232 + toward_0 * vec3<f32>(4.0f), vec4<f32>(0.0f)), 2.0f + dot(toward_0, _S232 - frame_0.centers_0[lane_2].xyz)) );
    return _S237;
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
    @location(4) right_4 : vec3<f32>,
    @location(5) up_4 : vec3<f32>,
    @location(6) forward_3 : vec3<f32>,
};

@vertex
fn projectMirror( _S238 : vertexInput_2) -> Surface_0
{
    var _S239 : Placement_0;
    _S239.translation_0 = _S238.translation_3;
    _S239.right_0 = _S238.right_4;
    _S239.up_0 = _S238.up_4;
    _S239.forward_0 = _S238.forward_3;
    var _S240 : vec4<f32> = _S238.paint_7;
    var _S241 : vec4<f32> = _S238.normal_6;
    var _S242 : vec4<f32> = _S238.point_6;
    var _S243 : Surface_0 = projectWorld_0(&(_S242), &(_S241), &(_S240), &(_S239));
    var s_6 : Surface_0 = _S243;
    var _S244 : Transform_std140_0 = frame_0.camera_0;
    var _S245 : vec4<f32> = Transform_apply_0(&(_S244), vec4<f32>(s_6.point_1.x, 2.0f * waterline_0() - s_6.point_1.y, s_6.point_1.z, 1.0f));
    s_6.clip_0 = _S245;
    if(water_0(s_6.point_1.w))
    {
        s_6.clip_0 = vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f);
    }
    return s_6;
}

fn captured_0( uv_2 : vec2<f32>,  offset_0 : f32) -> vec4<f32>
{
    var _S246 : vec2<f32> = uv_2;
    _S246[i32(1)] = clamp(uv_2.y, 0.00078125001164153218f, 0.99921876192092896f) * 0.5f + offset_0;
    return (textureSampleLevel((facingMap_0), (facingFilter_0), (_S246), (0.0f)));
}

fn wakeBounce_0( p_9 : vec3<f32>,  ray_5 : vec3<f32>,  rough_3 : f32) -> vec4<f32>
{
    var _S247 : f32 = ray_5.y;
    if((_S247 >= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var _S248 : f32 = - _S247;
    var _S249 : f32 = max(0.035000000149011612f, _S248);
    var _S250 : f32 = p_9.y;
    var t_1 : f32 = max(0.0f, _S250) / _S249;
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
        var _S251 : f32 = mix(t_1, max(0.0f, _S250 - captured_0(vec2<f32>(0.5f) + (p_9.xz + ray_5.xz * vec2<f32>(t_1)) / vec2<f32>(16.0f), 0.5f).z) / _S249, 0.67000001668930054f);
        var _S252 : i32 = i_3 + i32(1);
        t_1 = _S251;
        i_3 = _S252;
    }
    var q_3 : vec2<f32> = p_9.xz + ray_5.xz * vec2<f32>(t_1);
    var mask_0 : f32 = smoothstep(0.0f, 0.14000000059604645f, _S248) * (1.0f - smoothstep(6.0f, 7.9499998092651367f, max(abs(q_3.x), abs(q_3.y))));
    if((mask_0 <= 0.0f))
    {
        return vec4<f32>(0.0f);
    }
    var uv_3 : vec2<f32> = vec2<f32>(0.5f) + q_3 / vec2<f32>(16.0f);
    var w_1 : vec2<f32> = vec2<f32>(0.0010000000474974513f, 0.0f) + vec2<f32>(min(0.012000000104308128f, t_1 * rough_3 * rough_3 * 0.017999999225139618f), 0.0f);
    var _S253 : vec2<f32> = w_1.yx;
    var water_1 : vec4<f32> = (captured_0(uv_3, 0.5f) * vec4<f32>(4.0f) + (captured_0(uv_3 + w_1, 0.5f) + captured_0(uv_3 - w_1, 0.5f)) + (captured_0(uv_3 + _S253, 0.5f) + captured_0(uv_3 - _S253, 0.5f))) * vec4<f32>(0.125f);
    var _S254 : vec2<f32> = water_1.xy;
    var n_7 : vec3<f32> = vec3<f32>(water_1.x, sqrt(saturate(1.0f - dot(_S254, _S254))), water_1.y);
    var r_1 : vec3<f32> = reflect(ray_5, n_7);
    return vec4<f32>(mix(mix(vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f), skyline_0(r_1, rough_3), vec3<f32>((0.020999999716877937f + 0.97899997234344482f * pow(1.0f - saturate(- dot(n_7, ray_5)), 5.0f)))) + vec3<f32>(2.0f, 1.0f, 0.40000000596046448f) * vec3<f32>(pow(saturate(dot(r_1, frame_0.sun_0.xyz)), 130.0f)), vec3<f32>(0.63999998569488525f, 0.88999998569488525f, 1.0f), vec3<f32>(saturate(water_1.w * 1.4199999570846558f))), mask_0);
}

fn otherVehicle_0( p_10 : vec3<f32>,  ray_6 : vec3<f32>,  rough_4 : f32) -> vec4<f32>
{
    var target_0 : u32 = u32(1) - laneAt_0(p_10);
    var _S255 : vec3<f32> = frame_0.lateral_0.xyz;
    var farDepth_0 : f32;
    if(target_0 == u32(0))
    {
        farDepth_0 = 1.0f;
    }
    else
    {
        farDepth_0 = -1.0f;
    }
    var inward_0 : vec3<f32> = _S255 * vec3<f32>(farDepth_0);
    var cosine_1 : f32 = - dot(inward_0, ray_6);
    if((cosine_1 < 0.2199999988079071f))
    {
        return vec4<f32>(0.0f);
    }
    var offset_1 : vec3<f32> = p_10 - frame_0.centers_0[target_0].xyz;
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
    var _S256 : f32 = distance_0 - farDepth_0;
    var _S257 : vec3<f32> = step_0 * vec3<f32>(_S256);
    var _S258 : vec2<f32> = flankUV_0(offset_1 + _S257, target_0);
    var transmission_0 : f32;
    var j_0 : i32;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        var _S259 : vec3<f32> = p_10 + _S257;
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
            var point_7 : vec3<f32> = mix(p_10, _S259, vec3<f32>((f32(j_0) * 0.25f)));
            var _S260 : f32 = min(transmission_0, smoothstep(-0.012000000104308128f, 0.02500000037252903f, point_7.y - captured_0(vec2<f32>(0.5f) + point_7.xz / vec2<f32>(16.0f), 0.5f).z));
            var _S261 : i32 = j_0 + i32(1);
            transmission_0 = _S260;
            j_0 = _S261;
        }
    }
    else
    {
        transmission_0 = 1.0f;
    }
    var _S262 : f32 = clamp(0.026000000536441803f * rough_4 * rough_4 * _S256 / cosine_1, 0.0010000000474974513f, 0.0060000000521540642f);
    var _S263 : vec4<f32> = vec4<f32>(0.0f);
    j_0 = i32(-1);
    var sum_1 : vec4<f32> = _S263;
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
            var tap_0 : vec4<f32> = captured_0(_S258 + vec2<f32>(f32(j_0), f32(k_1)) * vec2<f32>(_S262), 0.0f);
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
    var _S264 : f32 = sum_1.w;
    return vec4<f32>(sum_1.xyz / vec3<f32>(max(1.0f, _S264)), transmission_0 * _S264 * 0.0625f * smoothstep(0.2199999988079071f, 0.46000000834465027f, cosine_1));
}

fn solid_0( s_7 : Surface_0,  eye_2 : vec3<f32>) -> vec3<f32>
{
    var _S265 : f32 = s_7.point_1.w;
    if(((abs(_S265 - 30.0f)) < 0.5f))
    {
        return (textureSampleLevel((displayMap_0), (facingFilter_0), (s_7.paint_0.xy), (0.0f))).xyz;
    }
    var _S266 : bool;
    if(((frame_0.lateral_0.w) < 0.0f))
    {
        if(((abs(_S265 - 3.0f)) < 0.5f))
        {
            _S266 = true;
        }
        else
        {
            if((_S265 > 19.5f))
            {
                _S266 = (_S265 < 21.5f);
            }
            else
            {
                _S266 = false;
            }
        }
    }
    else
    {
        _S266 = false;
    }
    var bounce_1 : vec4<f32>;
    if(_S266)
    {
        var _S267 : vec3<f32> = s_7.point_1.xyz;
        var _S268 : vec3<f32> = reflect(normalize(_S267 - eye_2), normalize(s_7.normal_1.xyz));
        var _S269 : f32 = s_7.normal_1.w;
        var bounce_2 : vec4<f32> = wakeBounce_0(_S267, _S268, _S269);
        if(((frame_0.centers_0[i32(0)].w) > 0.0f))
        {
            var hull_0 : vec4<f32> = otherVehicle_0(_S267, _S268, _S269);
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
    var _S270 : vec4<f32> = vec4<f32>(0.0f);
    if(((frame_0.lateral_0.w) > 0.0f))
    {
        _S266 = (_S265 > 19.5f);
    }
    else
    {
        _S266 = false;
    }
    if(_S266)
    {
        _S266 = (_S265 < 21.5f);
    }
    else
    {
        _S266 = false;
    }
    if(_S266)
    {
        var _S271 : vec3<f32> = s_7.point_1.xyz;
        bounce_1 = otherVehicle_0(_S271, reflect(normalize(_S271 - eye_2), normalize(s_7.normal_1.xyz)), s_7.normal_1.w);
    }
    else
    {
        bounce_1 = _S270;
    }
    return shadeMaterial_0(s_7, eye_2, bounce_1);
}

fn downwelling_1( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn atmosphere_0( ray_7 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_7, 0.0f);
}

fn mist_0( color_4 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return color_4 * downwelling_1(frame_0.eye_0.y - delta_0.y, frame_0.downwelling_0);
    }
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        var _S272 : f32 = length(delta_0);
        return mix(atmosphere_0(- normalize(delta_0)), color_4, exp(vec3<f32>(- _S272) * vec3<f32>(0.012000000104308128f, 0.008999999612569809f, 0.0060000000521540642f) * vec3<f32>((1.0f - exp(-0.045000001788139343f * _S272)))));
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_4, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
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
fn mirrored( _S273 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S274 : Surface_0 = Surface_0( clip_2, _S273.point_8, _S273.normal_7, _S273.paint_8, _S273.station_3, _S273.transfer_2 );
    var _S275 : f32 = waterline_0();
    if(((_S273.point_8.y) < _S275))
    {
        discard;
    }
    var _S276 : vec3<f32> = frame_0.eye_0.xyz * vec3<f32>(1.0f, -1.0f, 1.0f) + vec3<f32>(0.0f, 2.0f * _S275, 0.0f);
    var _S277 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mist_0(solid_0(_S274, _S276), _S276 - _S273.point_8.xyz), 1.0f) );
    return _S277;
}

fn beam_0( ray_8 : vec3<f32>,  end_0 : f32) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return vec3<f32>(0.0f);
    }
    var _S278 : vec3<f32> = frame_0.sun_0.xyz;
    var _S279 : vec3<f32> = frame_0.eye_0.xyz - frame_0.shaft_0.xyz;
    var _S280 : vec3<f32> = _S279 - _S278 * vec3<f32>(dot(_S279, _S278));
    var _S281 : vec3<f32> = ray_8 - _S278 * vec3<f32>(dot(ray_8, _S278));
    var _S282 : f32 = max(dot(_S281, _S281), 9.9999997473787516e-06f);
    var _S283 : f32 = - dot(_S280, _S281) / _S282;
    var _S284 : vec3<f32> = _S280 + vec3<f32>(_S283) * _S281;
    var _S285 : f32 = frame_0.shaft_0.w;
    var _S286 : f32 = _S285 * _S285;
    var _S287 : f32 = sqrt(max(0.0f, _S286 - dot(_S284, _S284)) / _S282);
    var _S288 : f32 = max(0.0f, _S283 - _S287);
    var _S289 : f32 = (min(end_0, _S283 + _S287) - _S288) / 12.0f;
    if((_S289 <= 0.0f))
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
        var _S290 : vec3<f32> = _S279 + vec3<f32>((_S288 + (f32(j_1) + 0.5f) * _S289)) * ray_8;
        var _S291 : f32 = dot(_S290, _S278);
        var _S292 : vec3<f32> = _S290 - _S278 * vec3<f32>(_S291);
        var _S293 : Transform_std140_0 = frame_0.light_0;
        var _S294 : vec4<f32> = Transform_apply_0(&(_S293), vec4<f32>(_S290 + frame_0.shaft_0.xyz, 1.0f));
        var sum_4 : f32 = sum_3 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S294.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f)), (_S294.z - 9.9999997473787516e-05f))) * saturate(1.0f - dot(_S292, _S292) / _S286) * smoothstep(-1.0f, 1.0f, _S291) * (1.0f - smoothstep(7.0f, 10.0f, _S291));
        j_1 = j_1 + i32(1);
        sum_3 = sum_4;
    }
    return vec3<f32>(1.0f, 0.63999998569488525f, 0.27000001072883606f) * vec3<f32>(sum_3) * vec3<f32>(_S289) * vec3<f32>(0.18999999761581421f);
}

fn aerial_0( c_1 : vec3<f32>,  p_11 : vec3<f32>) -> vec3<f32>
{
    if(((frame_0.shaft_0.w) <= 0.0f))
    {
        return c_1;
    }
    var _S295 : vec3<f32> = p_11 - frame_0.eye_0.xyz;
    return c_1 + beam_0(normalize(_S295), length(_S295));
}

fn transmit_0( s_8 : Surface_0,  inside_0 : bool,  mirror_0 : bool) -> vec4<f32>
{
    var _S296 : bool;
    if(mirror_0)
    {
        _S296 = ((s_8.point_1.y) < 0.0f);
    }
    else
    {
        _S296 = false;
    }
    if(_S296)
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
    var _S297 : vec3<f32> = s_8.point_1.xyz;
    var delta_1 : vec3<f32> = eye_3 - _S297;
    var cosine_2 : f32 = dot(normalize(delta_1), normalize(s_8.normal_1.xyz));
    if((cosine_2 < 0.0f) != inside_0)
    {
        discard;
    }
    var edge_1 : f32 = pow(1.0f - saturate(abs(cosine_2)), 5.0f);
    var _S298 : f32;
    if(inside_0)
    {
        _S298 = 0.57999998331069946f;
    }
    else
    {
        _S298 = 0.31999999284744263f;
    }
    var opacity_1 : f32 = mix(_S298, 0.97000002861022949f, edge_1);
    var light_5 : vec3<f32> = mist_0(solid_0(s_8, eye_3), delta_1);
    var light_6 : vec3<f32>;
    if(!mirror_0)
    {
        light_6 = aerial_0(light_5, _S297);
    }
    else
    {
        light_6 = light_5;
    }
    if(inside_0)
    {
        _S298 = 0.23999999463558197f;
    }
    else
    {
        _S298 = 0.85000002384185791f;
    }
    return vec4<f32>(light_6 * vec3<f32>(_S298), opacity_1);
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
fn innerReflection( _S299 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var _S300 : Surface_0 = Surface_0( clip_3, _S299.point_9, _S299.normal_8, _S299.paint_9, _S299.station_4, _S299.transfer_3 );
    var _S301 : vec4<f32> = transmit_0(_S300, true, true);
    var _S302 : pixelOutput_2 = pixelOutput_2( _S301 );
    return _S302;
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
fn outerReflection( _S303 : pixelInput_3, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_3
{
    var _S304 : Surface_0 = Surface_0( clip_4, _S303.point_10, _S303.normal_9, _S303.paint_10, _S303.station_5, _S303.transfer_4 );
    var _S305 : vec4<f32> = transmit_0(_S304, false, true);
    var _S306 : pixelOutput_3 = pixelOutput_3( _S305 );
    return _S306;
}

struct vertexInput_3
{
    @location(0) point_11 : vec4<f32>,
    @location(1) normal_10 : vec4<f32>,
    @location(2) paint_11 : vec4<f32>,
    @location(3) translation_4 : vec4<f32>,
    @location(4) right_5 : vec3<f32>,
    @location(5) up_5 : vec3<f32>,
    @location(6) forward_4 : vec3<f32>,
};

@vertex
fn projectSolid( _S307 : vertexInput_3) -> Surface_0
{
    var _S308 : Placement_0;
    _S308.translation_0 = _S307.translation_4;
    _S308.right_0 = _S307.right_5;
    _S308.up_0 = _S307.up_5;
    _S308.forward_0 = _S307.forward_4;
    var _S309 : vec4<f32> = _S307.paint_11;
    var _S310 : vec4<f32> = _S307.normal_10;
    var _S311 : vec4<f32> = _S307.point_11;
    var _S312 : Surface_0 = projectWorld_0(&(_S311), &(_S310), &(_S309), &(_S308));
    var s_9 : Surface_0 = _S312;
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
    @location(2) paint_12 : vec4<f32>,
    @location(3) station_6 : vec2<f32>,
    @location(4) transfer_5 : vec4<f32>,
};

@fragment
fn submerged( _S313 : pixelInput_4, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_4
{
    var _S314 : Surface_0 = Surface_0( clip_5, _S313.point_12, _S313.normal_11, _S313.paint_12, _S313.station_6, _S313.transfer_5 );
    var _S315 : f32 = _S313.point_12.y;
    var _S316 : f32 = waterline_0() - _S315;
    if(((frame_0.waterPlane_0.z) > 0.0f))
    {
        if((_S316 < (- frame_0.waterPlane_0.y)))
        {
            discard;
        }
        var _S317 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S314, frame_0.eye_0.xyz), _S316) );
        return _S317;
    }
    var _S318 : bool;
    if((_S315 > 0.0f))
    {
        if(((abs(_S313.point_12.w + 4.0f)) < 0.5f))
        {
            _S318 = ((abs(_S313.station_6.x)) < 4.5999999046325684f);
        }
        else
        {
            _S318 = false;
        }
        _S318 = !_S318;
    }
    else
    {
        _S318 = false;
    }
    if(_S318)
    {
        discard;
    }
    var _S319 : pixelOutput_4 = pixelOutput_4( vec4<f32>(solid_0(_S314, frame_0.eye_0.xyz), - _S315) );
    return _S319;
}

fn celLight_0( color_5 : vec3<f32>) -> vec3<f32>
{
    var _S320 : f32 = max(dot(color_5, vec3<f32>(0.2125999927520752f, 0.71520000696182251f, 0.072200000286102295f)), 0.0f);
    const _S321 : vec4<f32> = vec4<f32>(0.045000001788139343f, 0.13500000536441803f, 0.31000000238418579f, 0.68000000715255737f);
    var _S322 : vec4<f32> = vec4<f32>(clamp(0.55000001192092896f * (fwidth((_S320))), 0.004999999888241291f, 0.15999999642372131f));
    var _S323 : vec4<f32> = smoothstep(_S321 - _S322, _S321 + _S322, vec4<f32>(_S320));
    return mix(color_5, color_5 * vec3<f32>(((0.016000000759959221f + dot(_S323, vec4<f32>(0.063000001013278961f, 0.12700000405311584f, 0.23399999737739563f, 0.49000000953674316f))) / max(_S320, 0.016000000759959221f))) * mix(vec3<f32>(0.47999998927116394f, 0.72000002861022949f, 1.0f), vec3<f32>(1.0f), vec3<f32>(_S323.y)), vec3<f32>((0.87000000476837158f * (1.0f - smoothstep(0.94999998807907104f, 1.7000000476837158f, _S320)))));
}

fn silhouette_0( uv_4 : vec2<f32>,  center_2 : f32) -> f32
{
    var _S324 : vec2<f32> = vec2<f32>(frame_0.motion_0.z * 1.2000000476837158f, 0.0f);
    var _S325 : vec2<f32> = vec2<f32>(0.0f, frame_0.motion_0.w * 1.2000000476837158f);
    var lo_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_4 - _S324), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_4 - _S325), (0.0f))).w));
    var hi_0 : vec2<f32> = abs(vec2<f32>((textureSampleLevel((image_0), (linearClamp_0), (uv_4 + _S324), (0.0f))).w, (textureSampleLevel((image_0), (linearClamp_0), (uv_4 + _S325), (0.0f))).w));
    var _S326 : vec2<f32> = max(max(lo_0, hi_0), vec2<f32>(max(center_2, 9.9999997473787516e-05f)));
    var _S327 : vec2<f32> = abs(lo_0 + hi_0 - vec2<f32>((2.0f * center_2))) / _S326;
    var _S328 : f32 = smoothstep(0.0070000002160668373f, 0.14000000059604645f, max(_S327.x, _S327.y)) * smoothstep(0.0010000000474974513f, 0.008999999612569809f, max(_S326.x, _S326.y));
    var _S329 : f32;
    if((center_2 > 0.0f))
    {
        _S329 = 0.93999999761581421f;
    }
    else
    {
        _S329 = 0.60000002384185791f;
    }
    return _S328 * _S329;
}

fn display_0( color_6 : vec3<f32>) -> vec4<f32>
{
    var _S330 : vec3<f32> = max(color_6, vec3<f32>(0.0f));
    var mapped_0 : vec3<f32> = saturate(_S330 * (vec3<f32>(2.5099999904632568f) * _S330 + vec3<f32>(0.029999999329447746f)) / (_S330 * (vec3<f32>(2.4300000667572021f) * _S330 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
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
    var _S331 : vec3<u32> = vec3<u32>(u32(pixel_0.x), u32(pixel_0.y), (bitcast<u32>((frame_0.motion_0.x)))) * vec3<u32>(u32(1664525)) + vec3<u32>(u32(1013904223));
    var h_4 : vec3<u32> = _S331;
    h_4[i32(0)] = h_4[i32(0)] + _S331.y * _S331.z;
    h_4[i32(1)] = h_4[i32(1)] + h_4.z * h_4.x;
    h_4[i32(2)] = h_4[i32(2)] + h_4.x * h_4.y;
    var _S332 : vec3<u32> = vec3<u32>(u32(16));
    var _S333 : vec3<u32> = (h_4 ^ (((h_4 >> (_S332)))));
    h_4 = _S333;
    h_4[i32(0)] = h_4[i32(0)] + _S333.y * _S333.z;
    h_4[i32(1)] = h_4[i32(1)] + h_4.z * h_4.x;
    h_4[i32(2)] = h_4[i32(2)] + h_4.x * h_4.y;
    var _S334 : vec3<f32> = vec3<f32>(65535.0f);
    var a_1 : vec3<f32> = vec3<f32>((h_4 & (vec3<u32>(u32(65535))))) / _S334;
    var b_1 : vec3<f32> = vec3<f32>((h_4 >> (_S332))) / _S334;
    var _S335 : vec3<f32> = vec3<f32>(1.0f);
    var slope_0 : vec3<f32>;
    if(((frame_0.eye_0.w) > 0.5f))
    {
        slope_0 = max(vec3<f32>(2.274899959564209f) * pow(max(c_2, vec3<f32>(0.0f)), vec3<f32>(0.58332997560501099f)), vec3<f32>(0.077399380505084991f));
    }
    else
    {
        slope_0 = _S335;
    }
    return max(c_2 + (a_1 - b_1) * slope_0 / vec3<f32>(255.0f), vec3<f32>(0.0f));
}

fn develop_0( ndc_0 : vec2<f32>,  cel_0 : bool) -> vec4<f32>
{
    const _S336 : vec2<f32> = vec2<f32>(0.5f, -0.5f);
    var _S337 : vec2<f32> = vec2<f32>(0.5f);
    var _S338 : vec2<f32> = (ndc_0 * _S336 + _S337) * frame_0.crop_0.xy + frame_0.crop_0.zw;
    var _S339 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338), (0.0f)));
    var scene_0 : vec3<f32> = _S339.xyz;
    var c_3 : vec3<f32>;
    var _S340 : f32;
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
            _S340 = _S339.w;
        }
        else
        {
            _S340 = 1.0f;
        }
        return vec4<f32>(c_3, _S340);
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
            _S340 = _S339.w;
        }
        else
        {
            _S340 = 1.0f;
        }
        return vec4<f32>(c_3, _S340);
    }
    var _S341 : f32 = _S339.w;
    var _S342 : bool;
    if((_S341 > 0.0f))
    {
        _S342 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S342 = false;
    }
    if(_S342)
    {
        var _S343 : vec2<f32> = (_S338 - _S337) * vec2<f32>(2.0f, -2.0f);
        var _S344 : vec4<f32> = frame_0.camera_0.z_0;
        var along_0 : vec4<f32>;
        if(((frame_0.course_0.z) < 0.0f))
        {
            along_0 = frame_0.camera_0.x_0 * vec4<f32>(frame_0.route_0[i32(16)].z) + frame_0.camera_0.z_0 * vec4<f32>(frame_0.route_0[i32(16)].w);
        }
        else
        {
            if((frame_0.course_0.x) != 0.0f)
            {
                var _S345 : Transform_std140_0 = frame_0.inverseCamera_0;
                var _S346 : vec4<f32> = Transform_apply_0(&(_S345), vec4<f32>(_S343, 0.0f, 1.0f));
                var _S347 : vec2<f32> = frame_0.eye_0.xz + (_S346.xz - frame_0.eye_0.xz * vec2<f32>(_S346.w)) / vec2<f32>(_S341);
                var _S348 : f32 = _S347.y;
                if((_S348 > (frame_0.course_0.y)))
                {
                    var _S349 : f32 = frame_0.course_0.x;
                    along_0 = frame_0.camera_0.x_0 * vec4<f32>((_S349 * (_S348 - frame_0.course_0.y))) + frame_0.camera_0.z_0 * vec4<f32>((1.0f - _S349 * _S347.x));
                }
                else
                {
                    along_0 = _S344;
                }
            }
            else
            {
                along_0 = _S344;
            }
        }
        var _S350 : vec4<f32> = along_0 * vec4<f32>((- frame_0.motion_0.y / 120.0f));
        var _S351 : vec2<f32> = (_S350.xy - _S343 * vec2<f32>(_S350.w)) * _S336 * vec2<f32>(_S341);
        var _S352 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(-0.5f)), (0.0f)));
        var _S353 : f32 = max(_S341, 9.9999997473787516e-05f);
        var _S354 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S352.w - _S341) / _S353);
        var _S355 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(-0.375f)), (0.0f)));
        var _S356 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S355.w - _S341) / _S353);
        var _S357 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(-0.25f)), (0.0f)));
        var _S358 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S357.w - _S341) / _S353);
        var _S359 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(-0.125f)), (0.0f)));
        var _S360 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S359.w - _S341) / _S353);
        var _S361 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(0.0f) / _S353);
        var _S362 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(0.125f)), (0.0f)));
        var _S363 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S362.w - _S341) / _S353);
        var _S364 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(0.25f)), (0.0f)));
        var _S365 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S364.w - _S341) / _S353);
        var _S366 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * vec2<f32>(0.375f)), (0.0f)));
        var _S367 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S366.w - _S341) / _S353);
        var _S368 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (_S338 + _S351 * _S337), (0.0f)));
        var _S369 : f32 = 1.0f - smoothstep(0.15000000596046448f, 0.5f, abs(_S368.w - _S341) / _S353);
        c_3 = (scene_0 + _S352.xyz * vec3<f32>(_S354) + _S355.xyz * vec3<f32>(_S356) + _S357.xyz * vec3<f32>(_S358) + _S359.xyz * vec3<f32>(_S360) + scene_0 * vec3<f32>(_S361) + _S362.xyz * vec3<f32>(_S363) + _S364.xyz * vec3<f32>(_S365) + _S366.xyz * vec3<f32>(_S367) + _S368.xyz * vec3<f32>(_S369)) / vec3<f32>((1.0f + _S354 + _S356 + _S358 + _S360 + _S361 + _S363 + _S365 + _S367 + _S369));
    }
    else
    {
        c_3 = scene_0;
    }
    var _S370 : vec3<f32> = vec3<f32>(0.0f);
    var glow_0 : vec3<f32>;
    if(((frame_0.detail_0[i32(1)].w) < 0.5f))
    {
        var _S371 : vec2<f32> = vec2<f32>(2.0f);
        var _S372 : vec3<f32> = vec3<f32>(0.72000002861022949f);
        var _S373 : i32 = i32(3) - abs(i32(-2));
        var _S374 : i32 = i32(3) - abs(i32(-1));
        var _S375 : i32 = i32(3) - abs(i32(0));
        var _S376 : i32 = i32(3) - abs(i32(1));
        var _S377 : i32 = i32(3) - abs(i32(2));
        glow_0 = max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-2.0f, -2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S373 * _S373)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-1.0f, -2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S374 * _S373)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(0.0f, -2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S375 * _S373)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(1.0f, -2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S376 * _S373)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(2.0f, -2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S377 * _S373)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-2.0f, -1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S373 * _S374)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-1.0f, -1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S374 * _S374)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(0.0f, -1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S375 * _S374)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(1.0f, -1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S376 * _S374)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(2.0f, -1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S377 * _S374)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-2.0f, 0.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S373 * _S375)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-1.0f, 0.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S374 * _S375)) + max(scene_0 - _S372, _S370) * vec3<f32>(f32(_S375 * _S375)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(1.0f, 0.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S376 * _S375)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(2.0f, 0.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S377 * _S375)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-2.0f, 1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S373 * _S376)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-1.0f, 1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S374 * _S376)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(0.0f, 1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S375 * _S376)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S376 * _S376)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(2.0f, 1.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S377 * _S376)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-2.0f, 2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S373 * _S377)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(-1.0f, 2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S374 * _S377)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(0.0f, 2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S375 * _S377)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(1.0f, 2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S376 * _S377)) + max((textureSampleLevel((image_0), (linearClamp_0), (_S338 + vec2<f32>(2.0f, 2.0f) * frame_0.motion_0.zw * _S371), (0.0f))).xyz - _S372, _S370) * vec3<f32>(f32(_S377 * _S377));
    }
    else
    {
        glow_0 = _S370;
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
        hdr_1 = mix(hdr_1, vec3<f32>(0.004999999888241291f, 0.0040000001899898052f, 0.013000000268220901f), vec3<f32>(silhouette_0(_S338, abs(_S341))));
    }
    var _S378 : vec4<f32> = display_0(hdr_1);
    return vec4<f32>(dither_0(_S378.xyz, _S338 / frame_0.motion_0.zw), _S378.w);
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
fn finish( _S379 : pixelInput_5) -> pixelOutput_5
{
    var _S380 : pixelOutput_5 = pixelOutput_5( develop_0(_S379.ndc_1, false) );
    return _S380;
}

fn apertureView_0( ndc_2 : vec2<f32>,  cel_1 : bool) -> vec4<f32>
{
    var _S381 : f32 = frame_0.optics_0.z;
    var _S382 : vec2<f32> = (ndc_2 - frame_0.aperture_0.zw) * vec2<f32>(_S381, 1.0f);
    var radius_0 : f32 = length(_S382) * inverseSqrt(1.0f + _S381 * _S381);
    var radius_1 : f32;
    if(((frame_0.aperture_0.y) > 0.5f))
    {
        var _S383 : f32 = atan2(_S382.x, _S382.y + 1.00000001168609742e-07f);
        var _S384 : f32 = abs(_S383 - 1.2566370964050293f * round(_S383 / 1.2566370964050293f));
        radius_1 = radius_0 * (0.41999998688697815f * cos(_S384) + (1.0f - 0.41999998688697815f * cos(0.62831854820251465f)) / sin(0.62831854820251465f) * sin(_S384));
    }
    else
    {
        radius_1 = radius_0;
    }
    var _S385 : f32 = radius_1 - abs(frame_0.aperture_0.x);
    var _S386 : f32 = max((fwidth((_S385))), 9.99999997475242708e-07f);
    if(((frame_0.aperture_0.x) < 0.0f))
    {
        if((_S385 < (-4.0f * _S386)))
        {
            discard;
        }
        return develop_0(ndc_2, cel_1);
    }
    if((_S385 > _S386))
    {
        discard;
    }
    return vec4<f32>(develop_0(ndc_2, cel_1).xyz, 1.0f - smoothstep(- _S386, _S386, _S385));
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
fn reveal( _S387 : pixelInput_6) -> pixelOutput_6
{
    var _S388 : vec4<f32> = apertureView_0(_S387.ndc_3, false);
    var _S389 : pixelOutput_6 = pixelOutput_6( _S388 );
    return _S389;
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
fn finishCel( _S390 : pixelInput_7) -> pixelOutput_7
{
    var _S391 : pixelOutput_7 = pixelOutput_7( develop_0(_S390.ndc_4, true) );
    return _S391;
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
fn revealCel( _S392 : pixelInput_8) -> pixelOutput_8
{
    var _S393 : vec4<f32> = apertureView_0(_S392.ndc_5, true);
    var _S394 : pixelOutput_8 = pixelOutput_8( _S393 );
    return _S394;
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
    @location(4) right_6 : vec3<f32>,
    @location(5) up_6 : vec3<f32>,
    @location(6) forward_5 : vec3<f32>,
};

@vertex
fn sunlight( _S395 : vertexInput_4) -> vertexOutput_0
{
    var _S396 : Placement_0 = Placement_0( _S395.translation_5, _S395.right_6, _S395.up_6, _S395.forward_5 );
    var _S397 : vec4<f32> = _S395.point_13;
    var _S398 : vec4<f32> = _S395.normal_12;
    posePart_0(&(_S397), &(_S398), _S396);
    place_0(&(_S397), &(_S398));
    if(water_0(_S397.w))
    {
        var _S399 : vertexOutput_0 = vertexOutput_0( vec4<f32>(0.0f, 0.0f, -1.0f, 1.0f) );
        return _S399;
    }
    var _S400 : Transform_std140_0 = frame_0.light_0;
    var _S401 : vec4<f32> = Transform_apply_0(&(_S400), vec4<f32>(_S397.xyz, 1.0f));
    var _S402 : vertexOutput_0 = vertexOutput_0( _S401 );
    return _S402;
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
fn innerPane( _S403 : pixelInput_9, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_9
{
    var _S404 : Surface_0 = Surface_0( clip_6, _S403.point_14, _S403.normal_13, _S403.paint_14, _S403.station_7, _S403.transfer_6 );
    var _S405 : vec4<f32> = transmit_0(_S404, true, false);
    var _S406 : pixelOutput_9 = pixelOutput_9( _S405 );
    return _S406;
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
fn outerPane( _S407 : pixelInput_10, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_10
{
    var _S408 : Surface_0 = Surface_0( clip_7, _S407.point_15, _S407.normal_14, _S407.paint_15, _S407.station_8, _S407.transfer_7 );
    var _S409 : vec4<f32> = transmit_0(_S408, false, false);
    var _S410 : pixelOutput_10 = pixelOutput_10( _S409 );
    return _S410;
}

fn publishesDepth_0() -> bool
{
    var _S411 : bool;
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        _S411 = true;
    }
    else
    {
        _S411 = (frame_0.lighting_0.sky_0) == u32(4);
    }
    return _S411;
}

fn seaSlope_0( q_4 : vec2<f32>,  time_0 : f32,  kx_0 : vec3<f32>,  kz_0 : vec3<f32>,  amplitude_0 : vec3<f32>,  warp_0 : vec3<f32>) -> vec2<f32>
{
    var _S412 : vec3<f32> = vec3<f32>(q_4.x) * kx_0 + vec3<f32>(q_4.y) * kz_0 + warp_0;
    var _S413 : vec3<f32> = amplitude_0 * cos(_S412 - vec3<f32>(time_0) * sqrt(vec3<f32>(9.8100004196166992f) * sqrt(kx_0 * kx_0 + kz_0 * kz_0))) * (vec3<f32>(1.0f) - smoothstep(vec3<f32>(0.55000001192092896f), vec3<f32>(2.7999999523162842f), max(abs(dpdx(_S412)), abs(dpdy(_S412)))));
    return vec2<f32>(dot(kx_0, _S413), dot(kz_0, _S413));
}

fn project_0( p_12 : vec3<f32>) -> vec2<f32>
{
    var _S414 : Transform_std140_0 = frame_0.camera_0;
    var _S415 : vec4<f32> = Transform_apply_0(&(_S414), vec4<f32>(p_12, 1.0f));
    return _S415.xy / vec2<f32>(_S415.w) * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
}

fn screenCoverage_0( uv_5 : vec2<f32>) -> f32
{
    var _S416 : vec2<f32> = min(uv_5, vec2<f32>(1.0f) - uv_5);
    return smoothstep(0.0f, 0.045000001788139343f, min(_S416.x, _S416.y));
}

fn area_0( q_5 : vec2<f32>) -> f32
{
    var _S417 : vec2<f32> = dpdx(q_5);
    var _S418 : vec2<f32> = dpdy(q_5);
    return abs(_S417.x * _S418.y - _S417.y * _S418.x);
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
    var _S419 : vec2<i32> = vec2<i32>(floor(q_6));
    var _S420 : vec2<f32> = fract(q_6);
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
            var _S421 : u32 = cellHash_0(_S419 + vec2<i32>(i_5, j_2));
            var _S422 : vec2<f32> = vec2<f32>(f32(i_5), f32(j_2)) - _S420 + vec2<f32>(0.75f) * (vec2<f32>(f32((_S421 & (u32(65535)))), f32((_S421 >> (u32(16))))) / vec2<f32>(6.5536e+04f) - vec2<f32>(0.5f));
            var _S423 : f32 = dot(_S422, _S422);
            var _S424 : f32 = near_0.x;
            var _S425 : vec2<f32> = vec2<f32>(min(_S424, _S423), min(near_0.y, max(_S424, _S423)));
            var _S426 : i32 = i_5 + i32(1);
            near_0 = _S425;
            i_5 = _S426;
        }
        j_2 = j_2 + i32(1);
    }
    var _S427 : f32 = near_0.x;
    return 0.55000001192092896f * (1.0f - smoothstep(0.014999999664723873f, 0.18000000715255737f, near_0.y - _S427)) + 0.44999998807907104f * smoothstep(0.02500000037252903f, 0.33000001311302185f, _S427);
}

fn shadeWater_0( s_10 : Surface_0,  ford_0 : bool) -> vec4<f32>
{
    var _S428 : vec3<f32> = s_10.point_1.xyz;
    var _S429 : vec3<f32> = frame_0.eye_0.xyz - _S428;
    var _S430 : vec3<f32> = normalize(_S429);
    var rayVariance_0 : f32;
    if(ford_0)
    {
        rayVariance_0 = s_10.paint_0.x;
    }
    else
    {
        rayVariance_0 = frame_0.motion_0.x;
    }
    var _S431 : vec2<f32> = s_10.station_1 + vec2<f32>(0.0f, rayVariance_0 * frame_0.motion_0.y);
    var _S432 : f32 = max(length(dpdx(_S431)), length(dpdy(_S431)));
    var bubble_0 : f32;
    if(ford_0)
    {
        bubble_0 = 0.78539818525314331f * rayVariance_0;
    }
    else
    {
        bubble_0 = rayVariance_0;
    }
    var _S433 : vec2<f32> = _S431.yx;
    var _S434 : vec2<f32> = vec2<f32>(2.0f);
    var _S435 : vec2<f32> = _S431 * vec2<f32>(15.0f, 23.0f) + sin(_S433 * vec2<f32>(9.0f) + vec2<f32>(bubble_0)) + _S434 * sin(_S431 * vec2<f32>(5.0f) + _S433 * vec2<f32>(3.0f) - vec2<f32>(bubble_0)) + vec2<f32>((2.0f * bubble_0));
    var _S436 : vec2<f32> = sin(_S435);
    var _S437 : bool;
    if((frame_0.lighting_0.vehicles_0) != u32(0))
    {
        _S437 = ((frame_0.motion_0.y) > 0.0f);
    }
    else
    {
        _S437 = false;
    }
    var _S438 : f32 = s_10.point_1.w;
    var _S439 : bool = (_S438 < 0.93999999761581421f);
    var _S440 : vec2<f32> = vec2<f32>(0.017999999225139618f) * _S436;
    var slope_1 : vec2<f32>;
    if(ford_0)
    {
        slope_1 = vec2<f32>(0.008999999612569809f) * _S436 * vec2<f32>((1.0f - smoothstep(0.039999999105930328f, 0.15000000596046448f, _S432))) + vec2<f32>((0.012000000104308128f + 0.026000000536441803f * s_10.normal_1.w)) * sin(vec2<f32>(dot(_S431, vec2<f32>(65.0f, 43.0f)), dot(_S431, vec2<f32>(-122.0f, 87.0f))) + vec2<f32>(-17.0f, 27.0f) * vec2<f32>((rayVariance_0 * 0.78539818525314331f)) + _S436) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.008999999612569809f, 0.004999999888241291f), vec2<f32>(0.041999999433755875f, 0.019999999552965164f), vec2<f32>(_S432)));
    }
    else
    {
        slope_1 = _S440;
    }
    if(_S439)
    {
        var _S441 : vec3<f32> = sin(vec3<f32>(_S431.x) * vec3<f32>(0.62999999523162842f, -0.50999999046325684f, 0.37000000476837158f) + vec3<f32>(_S431.y) * vec3<f32>(-0.41999998688697815f, 0.8399999737739563f, 0.95999997854232788f) - vec3<f32>(rayVariance_0) * vec3<f32>(2.0f, 2.2999999523162842f, 2.5f));
        slope_1 = slope_1 * vec2<f32>((1.0f - smoothstep(0.035000000149011612f, 0.14000000059604645f, _S432))) + seaSlope_0(_S431, rayVariance_0, vec3<f32>(2.4000000953674316f, -3.0f, 10.0f), vec3<f32>(1.2000000476837158f, 6.0f, -3.0f), vec3<f32>(0.0080000003799796104f, 0.0027000000700354576f, 0.00139999995008111f), vec3<f32>(1.3999999761581421f) * _S441) + seaSlope_0(_S431, rayVariance_0, vec3<f32>(-1.3799999952316284f, 3.0799999237060547f, -4.9000000953674316f), vec3<f32>(1.1599999666213989f, -0.81999999284744263f, 2.619999885559082f), vec3<f32>(0.008999999612569809f, 0.0060000000521540642f, 0.0030000000260770321f), vec3<f32>(1.7000000476837158f) * _S441.yzx);
    }
    if(_S437)
    {
        var _S442 : vec2<f32> = vec2<f32>(saturate(2.0f * length(s_10.normal_1.xz) + s_10.normal_1.w)) * sin(vec2<f32>(dot(s_10.station_1, vec2<f32>(61.0f, 32.0f)), dot(s_10.station_1, vec2<f32>(-97.0f, 55.0f))) - vec2<f32>(rayVariance_0) * vec2<f32>(26.0f, 34.0f) + _S434 * sin(vec2<f32>(8.0f) * s_10.station_1.yx - vec2<f32>((rayVariance_0 * 3.0f)))) * (vec2<f32>(1.0f) - smoothstep(vec2<f32>(0.014000000432133675f, 0.0080000003799796104f), vec2<f32>(0.045000001788139343f, 0.028000000864267349f), vec2<f32>(_S432)));
        slope_1 = slope_1 + (vec2<f32>(0.88999998569488525f, 0.46000000834465027f) * vec2<f32>(0.061000000685453415f) * vec2<f32>(_S442.x) + vec2<f32>(-0.87000000476837158f, 0.49000000953674316f) * vec2<f32>(0.037000000476837158f) * vec2<f32>(_S442.y));
    }
    var _S443 : vec3<f32> = s_10.normal_1.xyz;
    var _S444 : vec3<f32> = normalize(_S443 + vec3<f32>(slope_1.x, 0.0f, slope_1.y));
    var _S445 : bool;
    if(((frame_0.detail_0[i32(0)].z) > 0.0f))
    {
        _S445 = !_S439;
    }
    else
    {
        _S445 = false;
    }
    if(_S445)
    {
        _S445 = !_S437;
    }
    else
    {
        _S445 = false;
    }
    if(_S445)
    {
        _S445 = (_S438 <= 1.125f);
    }
    else
    {
        _S445 = false;
    }
    var specularNormal_0 : vec3<f32>;
    if(_S445)
    {
        var _S446 : vec2<f32> = dpdx(_S435);
        var _S447 : vec2<f32> = dpdy(_S435);
        var _S448 : vec2<f32> = exp(- (_S446 * _S446 + _S447 * _S447) / vec2<f32>(24.0f));
        var _S449 : vec2<f32> = slope_1 * _S448;
        var _S450 : f32 = 0.00032399996416643262f * max(0.0f, 2.0f - dot(_S448, _S448));
        specularNormal_0 = normalize(_S443 + vec3<f32>(_S449.x, 0.0f, _S449.y));
        rayVariance_0 = _S450;
    }
    else
    {
        specularNormal_0 = _S444;
        rayVariance_0 = 0.0f;
    }
    var _S451 : vec3<f32> = - _S430;
    var _S452 : vec3<f32> = reflect(_S451, specularNormal_0);
    var _S453 : f32 = waterline_0();
    var _S454 : vec2<f32> = project_0(vec3<f32>(_S428.x, _S453, _S428.z));
    var _S455 : Transform_std140_0 = frame_0.camera_0;
    var _S456 : vec4<f32> = Transform_apply_0(&(_S455), vec4<f32>(specularNormal_0.x, 0.0f, specularNormal_0.z, 0.0f));
    var _S457 : vec2<f32> = _S454 + _S456.xy * vec2<f32>(0.028000000864267349f, -0.028000000864267349f);
    if(_S437)
    {
        _S445 = true;
    }
    else
    {
        _S445 = _S439;
    }
    if(_S445)
    {
        _S445 = true;
    }
    else
    {
        _S445 = ford_0;
    }
    var mirrorUV_0 : vec2<f32>;
    if(_S445)
    {
        var _S458 : vec3<f32> = _S428 + _S452 * vec3<f32>(0.51999998092651367f);
        mirrorUV_0 = project_0(vec3<f32>(_S458.x, 2.0f * _S453 - _S458.y, _S458.z));
    }
    else
    {
        mirrorUV_0 = _S457;
    }
    var reflected_0 : vec4<f32> = (textureSampleLevel((image_0), (linearClamp_0), (mirrorUV_0), (0.0f)));
    if(_S437)
    {
        _S445 = true;
    }
    else
    {
        _S445 = _S439;
    }
    if(_S445)
    {
        _S445 = true;
    }
    else
    {
        _S445 = ford_0;
    }
    var reflected_1 : vec4<f32>;
    if(_S445)
    {
        reflected_1 = reflected_0 * vec4<f32>(screenCoverage_0(mirrorUV_0));
    }
    else
    {
        reflected_1 = reflected_0;
    }
    if((frame_0.lighting_0.sky_0) == u32(2))
    {
        specularNormal_0 = seaSky_0(_S452, 0.55000001192092896f, environmentClear_0(_S452, 0.0f));
    }
    else
    {
        specularNormal_0 = skyline_0(_S452, sqrt(rayVariance_0));
    }
    var _S459 : vec3<f32> = reflected_1.xyz;
    var _S460 : f32 = reflected_1.w;
    var _S461 : f32 = 1.0f - _S460;
    if(ford_0)
    {
        specularNormal_0 = environment_0(_S452, 0.10000000149011612f);
    }
    var _S462 : vec3<f32> = _S459 + vec3<f32>(_S461) * specularNormal_0;
    var _S463 : bool = (_S438 > 1.125f);
    if(_S463)
    {
        slope_1 = project_0(_S428);
    }
    else
    {
        slope_1 = _S454;
    }
    var _S464 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (slope_1), (0.0f)));
    var _S465 : f32 = _S464.w;
    var _S466 : f32 = _S428.y;
    var _S467 : f32 = _S465 + (_S466 - _S453);
    var _S468 : vec3<f32> = refract(_S451, _S444, 0.75f);
    var _S469 : f32 = max(0.0f, _S467) / max(0.34999999403953552f, - _S468.y);
    var _S470 : vec2<f32> = project_0(_S428 + _S468 * vec3<f32>(_S469));
    var _S471 : vec4<f32> = (textureSampleLevel((bottom_0), (linearClamp_0), (_S470), (0.0f)));
    var _S472 : vec3<f32> = refract(- frame_0.sun_0.xyz, _S444, 0.75f);
    var _S473 : vec2<f32> = _S428.xz;
    var _S474 : f32 = clamp(area_0(_S473) / max(9.99999993922529029e-09f, area_0(_S473 + _S472.xz * vec2<f32>(_S467) / vec2<f32>(max(0.30000001192092896f, - _S472.y)))), 0.15000000596046448f, 6.0f);
    var _S475 : f32 = visibility_0(_S428, _S444);
    var _S476 : vec3<f32> = vec3<f32>(- _S469);
    var _S477 : vec3<f32> = vec3<f32>(0.0040000001899898052f, 0.14000000059604645f, 0.20999999344348907f) * vec3<f32>((0.41999998688697815f + 0.57999998331069946f * _S475));
    var _S478 : vec3<f32> = mix(_S464, _S471, vec4<f32>(smoothstep(0.0f, 0.045000001788139343f, _S471.w))).xyz;
    var transmission_1 : vec3<f32> = mix(_S477, _S478 * vec3<f32>((1.0f + 0.55000001192092896f * _S474)) + vec3<f32>((max(0.0f, _S474 - 1.0f) * _S475)) * vec3<f32>(0.054999999701976776f, 0.20999999344348907f, 0.2199999988079071f), exp(_S476 * vec3<f32>(5.0f, 1.940000057220459f, 1.3600000143051147f)));
    if(_S437)
    {
        _S437 = true;
    }
    else
    {
        _S437 = _S439;
    }
    var transmission_2 : vec3<f32>;
    if(_S437)
    {
        transmission_2 = mix(_S477, transmission_1, vec3<f32>(screenCoverage_0(_S470)));
    }
    else
    {
        transmission_2 = transmission_1;
    }
    var _S479 : f32 = 1.0f - saturate(dot(_S430, _S444));
    var _S480 : f32 = mix(0.020999999716877937f + 0.97899997234344482f * pow(_S479, 5.0f), 1.0f, 0.4699999988079071f * _S460 * _S479);
    var _S481 : f32 = 460.0f / (1.0f + 460.0f * rayVariance_0);
    var _S482 : vec3<f32> = vec3<f32>((pow(saturate(dot(_S452, frame_0.sun_0.xyz)), _S481) * _S475 * ((_S481 + 1.0f) / 461.0f)));
    var color_7 : vec3<f32> = mix(transmission_2, _S462, vec3<f32>(_S480)) + vec3<f32>(4.0f, 2.0f, 0.80000001192092896f) * _S482;
    var color_8 : vec3<f32>;
    if(_S463)
    {
        color_8 = mix(_S464.xyz, color_7, vec3<f32>(smoothstep(0.0f, 0.048000000417232513f, _S465 + _S466)));
    }
    else
    {
        color_8 = color_7;
    }
    if(ford_0)
    {
        var _S483 : vec3<f32> = vec3<f32>(0.012000000104308128f, 0.14800000190734863f, 0.14200000464916229f) * vec3<f32>((0.46000000834465027f + 0.54000002145767212f * _S475));
        if(((s_10.paint_0.y) > 0.5f))
        {
            rayVariance_0 = 1.0f;
        }
        else
        {
            rayVariance_0 = 1.0f + 0.36000001430511475f * (min(_S474, 3.0f) - 1.0f) * _S475;
        }
        color_8 = mix(mix(_S464.xyz * vec3<f32>(0.81000000238418579f), mix(_S483, _S478 * vec3<f32>((0.74000000953674316f * rayVariance_0)), exp(_S476 * vec3<f32>(15.0f, 6.0f, 5.0f))), vec3<f32>((screenCoverage_0(_S470) * smoothstep(0.0f, 0.023000000044703484f, _S467)))), _S462, vec3<f32>(((0.11999999731779099f + 0.87999999523162842f * _S480) * smoothstep(-0.0030000000260770321f, 0.012000000104308128f, _S467)))) + vec3<f32>(3.2000000476837158f, 2.7999999523162842f, 2.25f) * _S482;
    }
    else
    {
        color_8 = mix(color_8, s_10.paint_0.xyz * vec3<f32>((0.80000001192092896f + _S475)), vec3<f32>(saturate(s_10.paint_0.w * 1.4199999570846558f)));
    }
    var _S484 : f32 = s_10.normal_1.w;
    if((_S484 > 0.0010000000474974513f))
    {
        var _S485 : f32 = 1.0f - smoothstep(0.016000000759959221f, 0.11500000208616257f, _S432);
        if((_S485 > 0.0f))
        {
            var _S486 : f32 = frame_0.motion_0.y / 120.0f;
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
                var _S487 : vec2<f32> = _S431 + vec2<f32>(0.0f, (f32(i_6) - 1.5f) * _S486 * 0.25f);
                var filmSum_0 : f32 = bubble_0 + film_0((_S487 + vec2<f32>(0.024000000208616257f) * _S436 + vec2<f32>(0.014000000432133675f) * sin(vec2<f32>(24.0f) * _S487.yx + _S434 * _S436)) * vec2<f32>(15.0f, 8.0f));
                i_6 = i_6 + i32(1);
                bubble_0 = filmSum_0;
            }
            bubble_0 = mix(0.43000000715255737f, bubble_0 * 0.25f, _S485);
        }
        else
        {
            bubble_0 = 0.43000000715255737f;
        }
        var _S488 : f32 = saturate(_S484);
        var _S489 : f32 = smoothstep(0.15999999642372131f, 0.86000001430511475f, _S488 * (0.38999998569488525f + 1.2200000286102295f * bubble_0 + 0.11999999731779099f * _S436.x * _S485));
        color_8 = mix(color_8, mix(vec3<f32>(0.037999998778104782f, 0.34000000357627869f, 0.49000000953674316f), vec3<f32>(0.77999997138977051f, 0.97000002861022949f, 1.0f), vec3<f32>(_S489)) * vec3<f32>((0.61000001430511475f + 0.64999997615814209f * _S475 * (0.41999998688697815f + 0.57999998331069946f * saturate(dot(_S444, frame_0.sun_0.xyz))))), vec3<f32>(saturate(_S488 * 0.11999999731779099f + _S489 * 0.81000000238418579f)));
    }
    return vec4<f32>(aerial_0(mist_0(color_8, _S429), _S428), 0.0f);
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
fn shade( _S490 : pixelInput_11, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_11
{
    var _S491 : Surface_0 = Surface_0( clip_8, _S490.point_16, _S490.normal_15, _S490.paint_16, _S490.station_9, _S490.transfer_8 );
    var _S492 : vec3<f32> = _S490.normal_15.xyz;
    if(((dot(_S492, _S492)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S493 : vec3<f32> = _S490.point_16.xyz;
    var _S494 : vec3<f32> = frame_0.eye_0.xyz - _S493;
    var _S495 : f32 = _S490.point_16.w;
    if(!water_0(_S495))
    {
        var _S496 : f32;
        if(((abs(_S495 - 5.0f)) < 0.5f))
        {
            _S496 = clip_8.w;
        }
        else
        {
            if(publishesDepth_0())
            {
                _S496 = - clip_8.w;
            }
            else
            {
                _S496 = 0.0f;
            }
        }
        var _S497 : pixelOutput_11 = pixelOutput_11( vec4<f32>(aerial_0(mist_0(solid_0(_S491, frame_0.eye_0.xyz), _S494), _S493), _S496) );
        return _S497;
    }
    var _S498 : pixelOutput_11 = pixelOutput_11( shadeWater_0(_S491, ((frame_0.waterPlane_0.z) > 0.0f)) );
    return _S498;
}

struct ScreenPoint_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_6 : vec2<f32>,
};

fn screen_0( id_0 : ptr<function, u32>) -> ScreenPoint_0
{
    var s_11 : ScreenPoint_0;
    var _S499 : vec2<f32> = vec2<f32>(f32(((((*id_0) << (u32(1)))) & (u32(2)))), f32(((*id_0) & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_11.ndc_6 = _S499;
    s_11.clip_9 = vec4<f32>(_S499, 1.0f, 1.0f);
    return s_11;
}

@vertex
fn screen(@builtin(vertex_index) id_1 : u32) -> ScreenPoint_0
{
    var s_12 : ScreenPoint_0;
    var _S500 : vec2<f32> = vec2<f32>(f32((((id_1 << (u32(1)))) & (u32(2)))), f32((id_1 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_12.ndc_6 = _S500;
    s_12.clip_9 = vec4<f32>(_S500, 1.0f, 1.0f);
    return s_12;
}

@vertex
fn screenFar(@builtin(vertex_index) id_2 : u32) -> ScreenPoint_0
{
    var _S501 : u32 = id_2;
    var _S502 : ScreenPoint_0 = screen_0(&(_S501));
    var s_13 : ScreenPoint_0 = _S502;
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
fn sky( _S503 : pixelInput_12) -> pixelOutput_12
{
    var _S504 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S505 : vec4<f32> = Transform_apply_0(&(_S504), vec4<f32>(_S503.ndc_7, 0.5f, 1.0f));
    var _S506 : vec3<f32> = normalize(_S505.xyz - frame_0.eye_0.xyz * vec3<f32>(_S505.w));
    var _S507 : pixelOutput_12 = pixelOutput_12( vec4<f32>(skyline_0(_S506, 0.0f) + beam_0(_S506, 60.0f), 0.0f) );
    return _S507;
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
    var _S508 : Patch_0;
    _S508.beat_0 = beat_1;
    _S508.swell_0 = swell_1;
    _S508.glow_1 = glow_2;
    _S508.tension_0 = tension_1;
    return _S508;
}

fn rotate_0( p_13 : vec2<f32>,  a_2 : f32) -> vec2<f32>
{
    return p_13 * vec2<f32>(cos(a_2)) + vec2<f32>(- p_13.y, p_13.x) * vec2<f32>(sin(a_2));
}

fn jewels_0( p_14 : vec3<f32>,  c_5 : Patch_0) -> f32
{
    var _S509 : vec3<f32> = p_14;
    var _S510 : vec2<f32> = rotate_0(p_14.xz, 0.31999999284744263f * c_5.beat_0 + p_14.y * (0.72000002861022949f + 0.2800000011920929f * cos(c_5.beat_0 * 0.51999998092651367f) + 0.5f * c_5.tension_0));
    _S509.x = _S510.x;
    _S509.z = _S510.y;
    var _S511 : f32 = (_S509[i32(1)] + 0.090000003576278687f * sin(5.0f * _S509.z + 3.1415901184082031f * c_5.beat_0)) / (1.0f - 0.11999999731779099f * c_5.swell_0);
    _S509[i32(1)] = _S511;
    var bound_0 : f32 = abs(_S509.y) - 1.2899999618530273f;
    var level_0 : f32 = _S509.y / 0.37999999523162842f;
    var row_0 : f32 = round(level_0);
    _S509[i32(1)] = _S511 - row_0 * 0.37999999523162842f;
    var _S512 : vec2<f32> = rotate_0(_S509.xz, -0.6981317400932312f * round(atan2(_S509.z, _S509.x) / 0.6981317400932312f));
    _S509.x = _S512.x;
    _S509.z = _S512.y;
    _S509[i32(0)] = _S509[i32(0)] - (0.4699999988079071f + 0.065999999642372131f * cos(level_0 * 1.6000000238418579f - 1.3500000238418579f * c_5.beat_0) + 0.098999999463558197f * c_5.swell_0);
    var _S513 : vec3<f32> = abs(_S509);
    _S509 = _S513;
    var _S514 : f32 = _S513.x;
    var _S515 : f32 = _S513.y;
    var _S516 : f32 = _S513.z;
    return max(bound_0, min((_S514 + _S515 + _S516 - (0.10599999874830246f + 0.045000001788139343f * c_5.swell_0 + 0.037000000476837158f * cos(2.0f * row_0 + c_5.beat_0))) * 0.57735002040863037f, min(min(length(_S513.xy), length(_S513.xz)), length(vec2<f32>(_S514, (_S515 - _S516) * 0.7070000171661377f))) - 0.008999999612569809f));
}

fn meld_0( a_3 : f32,  b_2 : f32,  k_2 : f32) -> f32
{
    var _S517 : f32 = max(k_2 - abs(a_3 - b_2), 0.0f);
    return min(a_3, b_2) - _S517 * _S517 * 0.25f / k_2;
}

fn porcelain_0( p_15 : vec3<f32>,  c_6 : Patch_0) -> f32
{
    var _S518 : vec3<f32> = p_15;
    var _S519 : vec2<f32> = rotate_0(p_15.xz, c_6.beat_0 * 0.40999999642372131f + p_15.y * (1.3500000238418579f + 0.51999998092651367f * sin(0.62999999523162842f * c_6.beat_0) + 0.47999998927116394f * c_6.tension_0));
    _S518.x = _S519.x;
    _S518.z = _S519.y;
    var _S520 : f32 = 0.085000000894069672f * c_6.swell_0;
    _S518[i32(1)] = _S518[i32(1)] * (1.059999942779541f + _S520);
    var _S521 : f32 = 0.31999999284744263f + _S520;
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
        var _S522 : f32 = f32(i_7);
        var phase_1 : f32 = 0.87000000476837158f * c_6.beat_0 + _S522 * 2.0999999046325684f;
        var _S523 : f32 = cos(phase_1);
        var _S524 : vec3<f32> = _S518 - vec3<f32>(0.0f, _S522 * 0.68000000715255737f, 0.12999999523162842f * _S523);
        var q_7 : vec3<f32> = _S524;
        var _S525 : vec2<f32> = rotate_0(_S524.xy, 0.62000000476837158f * sin(phase_1));
        q_7.x = _S525.x;
        q_7.y = _S525.y;
        q_7[i32(0)] = abs(q_7.x) - 0.28999999165534973f - 0.094999998807907104f * _S523;
        q_7[i32(1)] = q_7[i32(1)] * 0.80000001192092896f;
        var _S526 : f32 = meld_0(d_1, length(q_7) - _S521, 0.31000000238418579f);
        var _S527 : i32 = i_7 + i32(1);
        d_1 = _S526;
        i_7 = _S527;
    }
    return d_1 + 0.026000000536441803f * sin(10.0f * _S518.x + 2.0f * _S518.y) * cos(6.0f * _S518.z - c_6.beat_0 * 0.5f);
}

fn field_0( p_16 : vec3<f32>,  c_7 : Patch_0,  crystal_0 : bool) -> f32
{
    var _S528 : f32;
    if(crystal_0)
    {
        _S528 = jewels_0(p_16, c_7);
    }
    else
    {
        _S528 = porcelain_0(p_16, c_7);
    }
    return _S528;
}

fn gradient_0( p_17 : vec3<f32>,  c_8 : Patch_0,  crystal_1 : bool) -> vec3<f32>
{
    const _S529 : vec3<f32> = vec3<f32>(0.0020000000949949026f, 0.0f, 0.0f);
    const _S530 : vec3<f32> = vec3<f32>(0.0f, 0.0020000000949949026f, 0.0f);
    const _S531 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0020000000949949026f);
    return normalize(vec3<f32>(field_0(p_17 + _S529, c_8, crystal_1) - field_0(p_17 - _S529, c_8, crystal_1), field_0(p_17 + _S530, c_8, crystal_1) - field_0(p_17 - _S530, c_8, crystal_1), field_0(p_17 + _S531, c_8, crystal_1) - field_0(p_17 - _S531, c_8, crystal_1)));
}

fn material_2( p_18 : vec3<f32>,  ray_9 : vec3<f32>,  c_9 : Patch_0,  crystal_2 : bool,  mist_1 : vec3<f32>) -> vec3<f32>
{
    var n_8 : vec3<f32> = gradient_0(p_18, c_9, crystal_2);
    var key_0 : vec3<f32> = normalize(vec3<f32>(-0.64999997615814209f, 0.85000002384185791f, 0.54000002145767212f));
    var rim_0 : f32 = pow(saturate(1.0f + dot(n_8, ray_9)), 2.0f);
    var ao_0 : f32 = saturate(field_0(p_18 + n_8 * vec3<f32>(0.14000000059604645f), c_9, crystal_2) / 0.14000000059604645f);
    var n_9 : vec3<f32>;
    var col_0 : vec3<f32>;
    if(crystal_2)
    {
        var _S532 : f32 = p_18.z;
        var col_1 : vec3<f32> = mix(vec3<f32>(0.012000000104308128f, 0.68999999761581421f, 0.8399999737739563f), vec3<f32>(1.6000000238418579f, 0.34000000357627869f, 0.043999999761581421f), vec3<f32>(smoothstep(0.36000001430511475f, 0.8399999737739563f, sin(6.0f * p_18.y - c_9.beat_0 * 1.5700000524520874f + 2.0f * _S532)))) * vec3<f32>((0.054999999701976776f + 0.70999997854232788f * pow(saturate(dot(n_8, key_0) * 0.5f + 0.5f), 3.0f) + rim_0 * 1.7000000476837158f + 0.62999999523162842f * c_9.glow_1 * ao_0)) * vec3<f32>((0.47999998927116394f + 1.4500000476837158f * smoothstep(-0.40000000596046448f, 0.80000001192092896f, _S532))) + mist_1;
        n_9 = n_8;
        col_0 = col_1;
    }
    else
    {
        var n_10 : vec3<f32> = normalize(n_8 + vec3<f32>((0.043000001460313797f * cos((length(p_18.xy + vec2<f32>(0.17000000178813934f, 0.11999999731779099f)) + p_18.z * 0.2199999988079071f + 0.043999999761581421f * sin(6.0f * p_18.y + c_9.beat_0 * 0.51999998092651367f)) * 155.0f))) * vec3<f32>(1.0f, 0.37999999523162842f, 0.11999999731779099f));
        var light_7 : f32 = saturate(0.52999997138977051f + 0.56000000238418579f * dot(n_10, key_0));
        var col_2 : vec3<f32> = mix(vec3<f32>(0.27000001072883606f, 0.0060000000521540642f, 0.13699999451637268f), vec3<f32>(1.6200000047683716f, 0.51999998092651367f, 0.20999999344348907f), vec3<f32>((light_7 * light_7))) * vec3<f32>((0.18999999761581421f + 0.93000000715255737f * light_7)) * vec3<f32>((0.14000000059604645f + 0.92000001668930054f * ao_0)) + vec3<f32>(0.090000003576278687f, 0.63999998569488525f, 1.1499999761581421f) * vec3<f32>(rim_0) * vec3<f32>((0.33000001311302185f + c_9.glow_1));
        n_9 = n_10;
        col_0 = col_2;
    }
    var r_2 : vec3<f32> = reflect(ray_9, n_9);
    var _S533 : f32 = saturate(dot(r_2, key_0));
    var _S534 : f32;
    if(crystal_2)
    {
        _S534 = 16.0f;
    }
    else
    {
        _S534 = 45.0f;
    }
    return col_0 + (vec3<f32>(pow(_S533, _S534)) * vec3<f32>(2.0f, 1.8700000047683716f, 1.3999999761581421f) + vec3<f32>(pow(saturate(dot(r_2, normalize(vec3<f32>(1.0f, 0.20000000298023224f, -0.47999998927116394f)))), 13.0f)) * vec3<f32>(0.38999998569488525f, 1.0f, 1.7999999523162842f)) * vec3<f32>((0.60000002384185791f + 1.6000000238418579f * c_9.glow_1));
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
    var c_10 : Patch_0 = Patch_x24init_0(frame_0.patchControls_0.x, frame_0.patchControls_0.y, frame_0.patchControls_0.z, frame_0.patchControls_0.w);
    var crystal_3 : bool = ((frame_0.optics_0.x) > 1.5f);
    var _S535 : vec2<f32>;
    if((sample_0 < u32(2)))
    {
        _S535 = vec2<f32>(0.25f, 0.64999997615814209f);
    }
    else
    {
        _S535 = vec2<f32>(0.64999997615814209f, -0.25f);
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
    var ndc_8 : vec2<f32> = (floor(position_1.xy) + vec2<f32>(0.5f)) * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f) + _S535 * vec2<f32>(distance_1) * frame_0.motion_0.zw;
    var uv_6 : vec2<f32> = ndc_8 * vec2<f32>(frame_0.optics_0.z, 1.0f) / vec2<f32>(min(frame_0.optics_0.z, 0.5625f));
    var _S536 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S537 : vec4<f32> = Transform_apply_0(&(_S536), vec4<f32>(ndc_8, 0.5f, 1.0f));
    const center_3 : vec3<f32> = vec3<f32>(0.0f, 1.6499999761581421f, 0.0f);
    const flip_0 : vec3<f32> = vec3<f32>(1.0f, 1.0f, -1.0f);
    var ro_0 : vec3<f32> = (frame_0.eye_0.xyz - center_3) * flip_0;
    var ray_10 : vec3<f32> = normalize(_S537.xyz - frame_0.eye_0.xyz * vec3<f32>(_S537.w)) * flip_0;
    var bg_0 : vec3<f32>;
    if(crystal_3)
    {
        bg_0 = vec3<f32>(0.0010000000474974513f, 0.0040000001899898052f, 0.014000000432133675f);
    }
    else
    {
        bg_0 = vec3<f32>(0.02199999988079071f, 0.0060000000521540642f, 0.032000001519918442f);
    }
    var p_19 : vec3<f32>;
    if(crystal_3)
    {
        p_19 = vec3<f32>(0.0f, 0.071999996900558472f, 0.082000002264976501f);
    }
    else
    {
        p_19 = vec3<f32>(0.18999999761581421f, 0.024000000208616257f, 0.0099999997764825821f);
    }
    var bg_1 : vec3<f32> = bg_0 + p_19 * vec3<f32>(exp(-1.5f * length(uv_6 + vec2<f32>(0.5f, -0.6600000262260437f))));
    var _S538 : f32 = length(ro_0);
    var _S539 : f32 = _S538 - 1.6499999761581421f;
    p_19 = ro_0;
    var i_8 : i32 = i32(0);
    distance_1 = _S539;
    var aura_0 : f32 = 0.0f;
    loop
    {
        var _S540 : i32;
        if(crystal_3)
        {
            _S540 = i32(160);
        }
        else
        {
            _S540 = i32(100);
        }
        if((i_8 < _S540))
        {
        }
        else
        {
            hit_1 = false;
            break;
        }
        var p_20 : vec3<f32> = ro_0 + vec3<f32>(distance_1) * ray_10;
        var d_2 : f32 = field_0(p_20, c_10, crystal_3);
        if((d_2 < 0.0010000000474974513f))
        {
            hit_1 = true;
            p_19 = p_20;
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
        var _S541 : f32;
        if(crystal_3)
        {
            _S541 = 0.46000000834465027f;
        }
        else
        {
            _S541 = 0.57999998331069946f;
        }
        var distance_2 : f32 = distance_1 + d_2 * _S541;
        if((distance_2 > (_S538 + 1.6499999761581421f)))
        {
            hit_1 = false;
            p_19 = p_20;
            aura_0 = aura_1;
            break;
        }
        var _S542 : i32 = i_8 + i32(1);
        p_19 = p_20;
        i_8 = _S542;
        distance_1 = distance_2;
        aura_0 = aura_1;
    }
    var mist_2 : vec3<f32> = vec3<f32>(aura_0) * vec3<f32>(0.019999999552965164f, 0.38999998569488525f, 0.56999999284744263f) * vec3<f32>((0.69999998807907104f + c_10.glow_1));
    var result_0 : StudySample_0;
    result_0.color_9 = vec4<f32>(bg_1 + mist_2, 0.0f);
    result_0.depth_0 = 1.0f;
    if(hit_1)
    {
        var _S543 : Transform_std140_0 = frame_0.camera_0;
        var _S544 : vec4<f32> = Transform_apply_0(&(_S543), vec4<f32>(center_3 + p_19 * flip_0, 1.0f));
        result_0.depth_0 = _S544.z / _S544.w;
        result_0.color_9 = vec4<f32>(material_2(p_19, ray_10, c_10, crystal_3, mist_2), 1.0f);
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
fn shadeTerrain( _S545 : pixelInput_13, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_13
{
    var _S546 : Surface_0;
    _S546.clip_0 = clip_10;
    _S546.point_1 = _S545.point_17;
    _S546.normal_1 = _S545.normal_16;
    _S546.paint_0 = _S545.paint_17;
    _S546.station_1 = _S545.station_10;
    _S546.transfer_0 = _S545.transfer_9;
    if(((dot(_S546.normal_1.xyz, _S546.normal_1.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S546.point_1[i32(3)] = select(24.0f, 25.0f, ((_S546.point_1.w) > 24.5f));
    var _S547 : vec3<f32> = _S546.point_1.xyz;
    var _S548 : vec3<f32> = frame_0.eye_0.xyz;
    var _S549 : pixelOutput_13 = pixelOutput_13( vec4<f32>(aerial_0(mist_0(shadeMaterial_0(_S546, _S548, vec4<f32>(0.0f)), _S548 - _S547), _S547), 0.0f) );
    return _S549;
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
fn shadeLake( _S550 : pixelInput_14, @builtin(position) clip_11 : vec4<f32>) -> pixelOutput_14
{
    var _S551 : Surface_0;
    _S551.clip_0 = clip_11;
    _S551.point_1 = _S550.point_18;
    _S551.normal_1 = _S550.normal_17;
    _S551.paint_0 = _S550.paint_18;
    _S551.station_1 = _S550.station_11;
    _S551.transfer_0 = _S550.transfer_10;
    if(((dot(_S551.normal_1.xyz, _S551.normal_1.xyz)) < 9.999999960041972e-13f))
    {
        discard;
    }
    _S551.point_1[i32(3)] = 1.3999999761581421f;
    var _S552 : pixelOutput_14 = pixelOutput_14( shadeWater_0(_S551, true) );
    return _S552;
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
fn shadeDry( _S553 : pixelInput_15, @builtin(position) clip_12 : vec4<f32>) -> pixelOutput_15
{
    var _S554 : Surface_0 = Surface_0( clip_12, _S553.point_19, _S553.normal_18, _S553.paint_19, _S553.station_12, _S553.transfer_11 );
    var _S555 : vec3<f32> = _S553.normal_18.xyz;
    if(((dot(_S555, _S555)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S556 : vec3<f32> = _S553.point_19.xyz;
    var _S557 : vec3<f32> = frame_0.eye_0.xyz;
    var _S558 : vec3<f32> = aerial_0(mist_0(solid_0(_S554, _S557), _S557 - _S556), _S556);
    var _S559 : f32;
    if(((abs(_S553.point_19.w - 5.0f)) < 0.5f))
    {
        _S559 = clip_12.w;
    }
    else
    {
        if(publishesDepth_0())
        {
            _S559 = - clip_12.w;
        }
        else
        {
            _S559 = 0.0f;
        }
    }
    var _S560 : pixelOutput_15 = pixelOutput_15( vec4<f32>(_S558, _S559) );
    return _S560;
}
