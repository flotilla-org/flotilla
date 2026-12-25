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
struct Light_std140_0
{
    @align(16) at_0 : vec4<f32>,
    @align(16) glow_0 : vec4<f32>,
};

struct _Array_std140_Light12_0
{
    @align(16) data_0 : array<Light_std140_0, i32(12)>,
};

struct Capsule_std140_0
{
    @align(16) a_0 : vec4<f32>,
    @align(16) b_0 : vec4<f32>,
};

struct _Array_std140_Capsule6_0
{
    @align(16) data_1 : array<Capsule_std140_0, i32(6)>,
};

struct Scene_std140_0
{
    @align(16) sky_0 : vec4<f32>,
    @align(16) sunlight_0 : vec4<f32>,
    @align(16) rider_0 : vec4<f32>,
    @align(16) travel_0 : vec4<f32>,
    @align(16) place_0 : vec4<f32>,
    @align(16) lamps_0 : _Array_std140_Light12_0,
    @align(16) body_0 : _Array_std140_Capsule6_0,
    @align(16) lit_0 : array<vec4<f32>, i32(16)>,
    @align(16) before_0 : Transform_std140_0,
    @align(16) depth_0 : vec4<f32>,
};

@binding(0) @group(1) var<uniform> scene_0 : Scene_std140_0;
@binding(5) @group(1) var<storage, read> wall_uv_0 : array<vec2<f32>>;

@binding(3) @group(1) var pictures_0 : texture_2d_array<f32>;

@binding(4) @group(1) var soft_0 : sampler;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

struct Plant_std430_0
{
    @align(16) at_1 : vec4<f32>,
    @align(16) look_0 : vec4<f32>,
};

@binding(1) @group(1) var<storage, read> plants_0 : array<Plant_std430_0>;

struct Streak_std430_0
{
    @align(16) at_2 : vec4<f32>,
    @align(16) velocity_0 : vec4<f32>,
    @align(16) colour_0 : vec4<f32>,
};

@binding(2) @group(1) var<storage, read> streaks_0 : array<Streak_std430_0>;

@binding(0) @group(2) var depths_0 : texture_2d<f32>;

const Q_0 : array<vec2<f32>, i32(6)> = array<vec2<f32>, i32(6)>( vec2<f32>(-1.0f, -1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(1.0f, 1.0f), vec2<f32>(-1.0f, -1.0f), vec2<f32>(1.0f, 1.0f), vec2<f32>(-1.0f, 1.0f) );
const AT_0 : array<vec2<f32>, i32(6)> = array<vec2<f32>, i32(6)>( vec2<f32>(0.0f, 0.0f), vec2<f32>(1.0f, 0.0f), vec2<f32>(1.0f, 1.0f), vec2<f32>(0.0f, 0.0f), vec2<f32>(1.0f, 1.0f), vec2<f32>(0.0f, 1.0f) );
const AT_1 : array<vec2<i32>, i32(9)> = array<vec2<i32>, i32(9)>( vec2<i32>(i32(0), i32(0)), vec2<i32>(i32(1), i32(0)), vec2<i32>(i32(0), i32(1)), vec2<i32>(i32(1), i32(0)), vec2<i32>(i32(1), i32(1)), vec2<i32>(i32(0), i32(1)), vec2<i32>(i32(0), i32(1)), vec2<i32>(i32(1), i32(1)), vec2<i32>(i32(0), i32(2)) );
fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

struct Point_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) world_0 : vec3<f32>,
    @location(1) normal_0 : vec4<f32>,
    @location(2) colour_1 : vec4<f32>,
    @interpolate(flat) @location(3) what_0 : vec2<f32>,
    @location(4) uv_0 : vec2<f32>,
};

struct vertexInput_0
{
    @location(0) position_0 : vec4<f32>,
    @location(1) normal_1 : vec4<f32>,
    @location(2) colour_2 : vec4<f32>,
};

@vertex
fn solid( _S1 : vertexInput_0, @builtin(instance_index) id_0 : u32, @builtin(vertex_index) vertex_0 : u32) -> Point_0
{
    var o_0 : Point_0;
    var _S2 : vec3<f32> = _S1.position_0.xyz;
    o_0.world_0 = _S2;
    var _S3 : Transform_std140_0 = frame_0.camera_0;
    var _S4 : vec4<f32> = Transform_apply_0(&(_S3), vec4<f32>(_S2, 1.0f));
    o_0.clip_0 = _S4;
    o_0.normal_0 = _S1.normal_1;
    if(id_0 == u32(1))
    {
        o_0.normal_0[i32(3)] = scene_0.rider_0.w;
    }
    o_0.colour_1 = _S1.colour_2;
    o_0.uv_0 = vec2<f32>(0.0f);
    var _S5 : f32 = _S1.position_0.w;
    if(_S5 == 13.0f)
    {
        o_0.uv_0 = wall_uv_0[vertex_0];
    }
    o_0.what_0 = vec2<f32>(_S5, f32(id_0));
    return o_0;
}

struct vertexOutput_0
{
    @builtin(position) output_0 : vec4<f32>,
};

struct vertexInput_1
{
    @location(0) position_1 : vec4<f32>,
    @location(1) normal_2 : vec4<f32>,
    @location(2) colour_3 : vec4<f32>,
};

@vertex
fn solid_cast( _S6 : vertexInput_1) -> vertexOutput_0
{
    var _S7 : Transform_std140_0 = frame_0.light_0;
    var _S8 : vec4<f32> = Transform_apply_0(&(_S7), vec4<f32>(_S6.position_1.xyz, 1.0f));
    var _S9 : vertexOutput_0 = vertexOutput_0( _S8 );
    return _S9;
}

struct Matter_0
{
     paint_0 : vec3<f32>,
     rough_0 : f32,
     f0_0 : vec3<f32>,
     thin_0 : f32,
     shade_0 : f32,
     mirror_0 : f32,
};

fn Matter_x24init_0( paint_1 : vec3<f32>,  rough_1 : f32,  f0_1 : vec3<f32>,  thin_1 : f32,  shade_1 : f32,  mirror_1 : f32) -> Matter_0
{
    var _S10 : Matter_0;
    _S10.paint_0 = paint_1;
    _S10.rough_0 = rough_1;
    _S10.f0_0 = f0_1;
    _S10.thin_0 = thin_1;
    _S10.shade_0 = shade_1;
    _S10.mirror_0 = mirror_1;
    return _S10;
}

fn hash2_0( p_1 : vec2<f32>) -> f32
{
    var q_0 : vec3<f32> = fract(p_1.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_1 : vec3<f32> = q_0 + vec3<f32>(dot(q_0, q_0.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_1.x + q_1.y) * q_1.z);
}

fn noise_0( p_2 : vec2<f32>) -> f32
{
    var _S11 : vec2<f32> = floor(p_2);
    var f_0 : vec2<f32> = fract(p_2);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S12 : f32 = f_1.x;
    return mix(mix(hash2_0(_S11), hash2_0(_S11 + vec2<f32>(1.0f, 0.0f)), _S12), mix(hash2_0(_S11 + vec2<f32>(0.0f, 1.0f)), hash2_0(_S11 + vec2<f32>(1.0f)), _S12), f_1.y);
}

fn fbm_0( p_3 : vec2<f32>) -> f32
{
    return noise_0(p_3) * 0.52999997138977051f + noise_0(p_3 * vec2<f32>(2.0299999713897705f) + vec2<f32>(7.0999999046325684f)) * 0.27000001072883606f + noise_0(p_3 * vec2<f32>(4.0999999046325684f) + vec2<f32>(3.7000000476837158f)) * 0.12999999523162842f + noise_0(p_3 * vec2<f32>(8.3000001907348633f)) * 0.070000000298023224f;
}

fn keep_0( size_0 : f32,  footprint_0 : f32) -> f32
{
    return 1.0f - smoothstep(size_0 * 0.2800000011920929f, size_0 * 0.89999997615814209f, footprint_0);
}

fn hash1_0( p_4 : f32) -> f32
{
    var x_1 : f32 = fract(p_4 * 0.1031000018119812f);
    var x_2 : f32 = x_1 * (x_1 + 33.330001831054688f);
    return fract(x_2 * (x_2 + x_2));
}

fn line_0( x_3 : f32,  step_0 : f32,  width_0 : f32,  footprint_1 : f32) -> f32
{
    var _S13 : f32 = max(footprint_1, 0.0040000001899898052f);
    return saturate((width_0 * 0.5f + _S13 * 0.5f - abs(fract(x_3 / step_0 + 0.5f) - 0.5f) * step_0) / _S13) * min(1.0f, width_0 / _S13);
}

fn bump_0( n_0 : vec3<f32>,  p_5 : vec3<f32>,  h_0 : f32,  amount_0 : f32) -> vec3<f32>
{
    var _S14 : vec3<f32> = dpdx(p_5);
    var _S15 : vec3<f32> = cross(dpdy(p_5), n_0);
    var _S16 : f32 = dot(_S14, _S15);
    return normalize(vec3<f32>(abs(_S16)) * n_0 - (vec3<f32>(dpdx(h_0)) * _S15 + vec3<f32>(dpdy(h_0)) * cross(n_0, _S14)) * vec3<f32>(f32((i32(sign((_S16)))))) * vec3<f32>(amount_0) + vec3<f32>(9.99999971718068537e-10f) * n_0);
}

fn past_body_0( p_6 : vec3<f32>,  ray_0 : vec3<f32>,  reach_0 : f32,  soft_1 : f32) -> f32
{
    var open_0 : f32 = 1.0f;
    var i_0 : i32 = i32(0);
    loop
    {
        if((i_0 < i32(6)))
        {
        }
        else
        {
            break;
        }
        var _S17 : vec3<f32> = scene_0.body_0.data_1[i_0].a_0.xyz;
        var _S18 : f32 = scene_0.body_0.data_1[i_0].a_0.w;
        var _S19 : vec3<f32> = scene_0.body_0.data_1[i_0].b_0.xyz - _S17;
        var _S20 : vec3<f32> = p_6 - _S17;
        var _S21 : f32 = dot(_S19, _S19);
        var _S22 : f32 = dot(ray_0, _S19);
        var _S23 : f32 = clamp(dot(_S17 + _S19 * vec3<f32>(saturate((dot(_S19, _S20) - _S22 * dot(ray_0, _S20)) / max(_S21 - _S22 * _S22, 9.9999997473787516e-05f))) - p_6, ray_0), 0.0f, reach_0);
        var _S24 : vec3<f32> = ray_0 * vec3<f32>(_S23);
        var _S25 : f32 = soft_1 * _S23;
        var _S26 : f32 = min(open_0, smoothstep(_S18 * 0.55000001192092896f - _S25 * 0.5f, _S18 * 1.0499999523162842f + _S25, length(_S20 + _S24 - _S19 * vec3<f32>(saturate(dot(p_6 + _S24 - _S17, _S19) / max(_S21, 9.9999997473787516e-06f))))));
        var _S27 : i32 = i_0 + i32(1);
        open_0 = _S26;
        i_0 = _S27;
    }
    return open_0;
}

fn road_0( m_0 : ptr<function, Matter_0>,  n_1 : ptr<function, vec3<f32>>,  p_7 : vec3<f32>,  c_0 : vec4<f32>,  foot_0 : vec2<f32>)
{
    var _S28 : f32 = c_0.x;
    var _S29 : f32 = c_0.y;
    var _S30 : f32 = foot_0.x;
    var _S31 : f32 = foot_0.y;
    var _S32 : f32 = max(_S30, _S31);
    var _S33 : f32 = floor(_S28 / 4.0f);
    var _S34 : vec2<f32> = p_7.xz;
    var _S35 : f32 = noise_0(_S34 * vec2<f32>(46.0f)) * keep_0(0.019999999552965164f, _S32);
    var _S36 : f32 = noise_0(_S34 * vec2<f32>(17.0f)) * keep_0(0.059999998658895493f, _S32);
    var _S37 : f32 = abs(_S29);
    var _S38 : f32 = exp(- pow((_S37 - 0.94999998807907104f) * 1.8999999761581421f, 2.0f));
    var _S39 : f32 = _S28 * 0.15999999642372131f;
    var _S40 : f32 = noise_0(vec2<f32>(_S29 * 13.0f, _S39)) * keep_0(0.079999998211860657f, _S31) + 0.5f * noise_0(vec2<f32>(_S29 * 37.0f, _S28 * 0.44999998807907104f)) * keep_0(0.029999999329447746f, _S31);
    var paint_2 : vec3<f32> = vec3<f32>(0.065999999642372131f, 0.064000003039836884f, 0.065999999642372131f) * vec3<f32>((0.72000002861022949f + 0.5f * hash1_0(_S33 * 3.7000000476837158f + step(0.0f, _S29)))) * vec3<f32>((0.75f + 0.5f * fbm_0(vec2<f32>(_S28 * 0.23000000417232513f, _S29 * 0.5f)))) * vec3<f32>((0.77999997138977051f + 0.30000001192092896f * _S35 + 0.2800000011920929f * _S36)) * vec3<f32>(mix(1.0f, 0.80000001192092896f, _S38)) * vec3<f32>((0.8399999737739563f + 0.27000001072883606f * _S40));
    var paint_3 : vec3<f32> = mix(mix(paint_2, paint_2 * vec3<f32>(1.75f), vec3<f32>((line_0(_S28, 4.0f, 0.18999999761581421f, _S30) * (0.40000000596046448f + 0.60000002384185791f * noise_0(vec2<f32>(_S29 * 5.0f, _S33))) * 0.60000002384185791f))), vec3<f32>(0.012000000104308128f), vec3<f32>((max(line_0(_S28, 4.0f, 0.045000001788139343f, _S30), line_0(_S29, 100.0f, 0.035000000149011612f, _S31)) * 0.89999997615814209f)));
    var _S41 : f32 = smoothstep(2.5f, 2.5299999713897705f, _S37);
    var paint_4 : vec3<f32>;
    if((_S41 > 0.0f))
    {
        var _S42 : f32 = _S37 - 2.5199999809265137f;
        var _S43 : f32 = floor(_S42 / 0.23999999463558197f);
        var _S44 : f32 = _S43 * 0.5f;
        var _S45 : vec2<f32> = abs(fract(vec2<f32>(_S28 / 0.34000000357627869f + _S44, _S42 / 0.23999999463558197f)) - vec2<f32>(0.5f));
        var _S46 : f32 = smoothstep(0.5f, 0.43000000715255737f - _S30 * 2.0f, _S45.x) * smoothstep(0.5f, 0.43000000715255737f, _S45.y);
        var _S47 : f32 = keep_0(0.34000000357627869f, _S30);
        var _S48 : f32 = hash2_0(vec2<f32>(floor(_S28 / 0.34000000357627869f + _S44), _S43));
        var _S49 : vec3<f32> = vec3<f32>((step(0.5f, fract(floor(_S28 / 2.0399999618530273f) * 0.5f)) * step(_S43, 0.5f)));
        var _S50 : vec3<f32> = mix(paint_3, mix(mix(vec3<f32>(0.18999999761581421f, 0.17499999701976776f, 0.1550000011920929f), vec3<f32>(0.57999998331069946f, 0.55000001192092896f, 0.49000000953674316f), _S49) * vec3<f32>(0.85000002384185791f), mix(vec3<f32>(0.20000000298023224f, 0.18500000238418579f, 0.16500000655651093f) * vec3<f32>((0.60000002384185791f + 0.80000001192092896f * _S48)), vec3<f32>(0.62000000476837158f, 0.5899999737739563f, 0.51999998092651367f) * vec3<f32>((0.80000001192092896f + 0.30000001192092896f * _S48)), _S49) * vec3<f32>(mix(0.18000000715255737f, 1.0f, _S46)), vec3<f32>(_S47)), vec3<f32>((_S41 * (1.0f - smoothstep(3.0199999809265137f, 3.119999885559082f, _S37)))));
        (*n_1) = bump_0((*n_1), p_7, _S46 * _S47 * _S41, 0.012000000104308128f);
        paint_4 = _S50;
    }
    else
    {
        paint_4 = paint_3;
    }
    var _S51 : f32 = smoothstep(3.0499999523162842f, 3.4500000476837158f, _S37 + 0.25f * (noise_0(_S34 * vec2<f32>(2.2000000476837158f)) - 0.5f));
    var _S52 : f32 = c_0.z;
    var _S53 : f32 = 1.0f - smoothstep(0.034000001847743988f, 0.034000001847743988f + max(_S32, 0.0099999997764825821f), length(vec2<f32>(abs(fract(_S28 / 4.0f + 0.5f + 0.5f) - 0.5f) * 4.0f, _S29) * vec2<f32>(0.80000001192092896f, 1.0f)));
    var _S54 : f32 = 0.10000000149011612f * _S38;
    var _S55 : f32 = fbm_0(vec2<f32>(_S39 + 3.0f, _S29 * 0.62000000476837158f)) + _S54 + 0.10000000149011612f * smoothstep(1.7000000476837158f, 2.5999999046325684f, _S37);
    var _S56 : f32 = c_0.w;
    var _S57 : f32 = smoothstep(0.55000001192092896f, 0.6600000262260437f, _S55) * (1.0f - _S51) * (1.0f - 0.92000001668930054f * _S56);
    var _S58 : f32 = smoothstep(0.30000001192092896f, 0.62000000476837158f, _S55) * (1.0f - 0.80000001192092896f * _S56);
    var paint_5 : vec3<f32> = mix(paint_4, vec3<f32>(0.11500000208616257f, 0.079999998211860657f, 0.05000000074505806f) * vec3<f32>((0.60000002384185791f + 0.80000001192092896f * noise_0(_S34 * vec2<f32>(9.0f)))), vec3<f32>((_S51 * (1.0f - _S52)))) * vec3<f32>(mix(1.0f, 0.5f, _S58));
    (*m_0).rough_0 = mix(mix(0.72000002861022949f, 0.36000001430511475f, _S58), 0.075000002980232239f, _S57);
    (*m_0).f0_0 = vec3<f32>(mix(0.035000000149011612f, 0.028000000864267349f, _S57));
    (*n_1) = bump_0((*n_1), p_7, (_S35 * 0.0040000001899898052f + _S36 * 0.0070000002160668373f + _S40 * 0.0040000001899898052f) * (1.0f - _S57), 1.0f);
    var _S59 : f32 = keep_0(0.05000000074505806f, _S32);
    var _S60 : f32 = smoothstep(0.5f, 0.69999998807907104f, fbm_0(_S34 * vec2<f32>(0.55000001192092896f) + vec2<f32>(11.0f)) + 0.15999999642372131f * smoothstep(1.0f, 2.9000000953674316f, _S37) - _S54) * (1.0f - _S56) * (1.0f - _S52 * 0.69999998807907104f) * smoothstep(0.41999998688697815f, 0.60000002384185791f, noise_0(_S34 * vec2<f32>(23.0f, 31.0f)) * _S59 + 0.5f * (1.0f - _S59));
    var _S61 : f32 = mix((*m_0).rough_0, 0.80000001192092896f, _S60);
    var _S62 : vec3<f32> = vec3<f32>(_S53);
    (*m_0).paint_0 = mix(mix(paint_5, mix(vec3<f32>(0.43999999761581421f, 0.2199999988079071f, 0.045000001788139343f), vec3<f32>(0.25999999046325684f, 0.10499999672174454f, 0.029999999329447746f), vec3<f32>(noise_0(_S34 * vec2<f32>(7.0f)))), vec3<f32>((_S60 * 0.85000002384185791f))), vec3<f32>(0.75f, 0.47999998927116394f, 0.18000000715255737f), _S62);
    (*m_0).f0_0 = mix((*m_0).f0_0, vec3<f32>(0.89999997615814209f, 0.62000000476837158f, 0.2800000011920929f), _S62);
    (*m_0).rough_0 = mix(_S61, 0.25f, _S53);
    (*m_0).mirror_0 = 1.0f;
    (*m_0).shade_0 = (*m_0).shade_0 * mix(0.30000001192092896f, 1.0f, past_body_0(p_7, vec3<f32>(0.0f, 1.0f, 0.0f), 0.5f, 0.2800000011920929f));
    return;
}

fn relief_0( p_8 : vec3<f32>,  rock_0 : f32,  f_2 : f32) -> vec2<f32>
{
    var _S63 : vec2<f32> = p_8.xz;
    var _S64 : f32 = keep_0(0.40000000596046448f, f_2);
    var _S65 : f32 = noise_0(vec2<f32>((p_8.y * 2.2999999523162842f + dot(_S63, vec2<f32>(0.55000001192092896f, 0.31999999284744263f)) + 1.6000000238418579f * noise_0(_S63 * vec2<f32>(0.5f))) * 2.2000000476837158f, dot(_S63, vec2<f32>(0.30000001192092896f, -0.60000002384185791f)))) * _S64 + 0.5f * (1.0f - _S64);
    var _S66 : f32 = keep_0(0.30000001192092896f, f_2);
    var _S67 : f32 = noise_0(_S63 * vec2<f32>(3.0999999046325684f)) * _S66 + 0.5f * (1.0f - _S66);
    return vec2<f32>(mix(_S67 * 0.10999999940395355f, _S65 * 0.12999999523162842f + _S67 * 0.090000003576278687f, rock_0), mix(_S67, _S65, rock_0));
}

fn picture_0( layer_0 : f32,  uv_1 : vec2<f32>,  gx_0 : vec2<f32>,  gy_0 : vec2<f32>) -> vec4<f32>
{
    var _S68 : vec3<f32> = vec3<f32>(uv_1, layer_0);
    return (textureSampleGrad((pictures_0), (soft_0), ((_S68)).xy, i32(((_S68)).z), (gx_0), (gy_0)));
}

struct Facing_0
{
     share_0 : vec3<f32>,
     gx_1 : vec3<f32>,
     gy_1 : vec3<f32>,
     size_1 : f32,
};

fn Facing_x24init_0( share_1 : vec3<f32>,  gx_2 : vec3<f32>,  gy_2 : vec3<f32>,  size_2 : f32) -> Facing_0
{
    var _S69 : Facing_0;
    _S69.share_0 = share_1;
    _S69.gx_1 = gx_2;
    _S69.gy_1 = gy_2;
    _S69.size_1 = size_2;
    return _S69;
}

fn facing_0( n_2 : vec3<f32>,  p_9 : vec3<f32>,  size_3 : f32) -> Facing_0
{
    var w_1 : vec3<f32> = pow(abs(n_2), vec3<f32>(5.0f));
    var w_2 : vec3<f32> = saturate(w_1 / vec3<f32>((w_1.x + w_1.y + w_1.z)) - vec3<f32>(0.059999998658895493f));
    var _S70 : vec3<f32> = vec3<f32>(size_3);
    return Facing_x24init_0(w_2 / vec3<f32>((w_2.x + w_2.y + w_2.z)), dpdx(p_9) / _S70, dpdy(p_9) / _S70, size_3);
}

fn crag_0( o_1 : Facing_0,  p_10 : vec3<f32>) -> vec4<f32>
{
    var _S71 : vec3<f32> = p_10 / vec3<f32>(o_1.size_1);
    var c_1 : vec4<f32> = vec4<f32>(0.0f);
    var _S72 : f32 = o_1.share_0.x;
    var c_2 : vec4<f32>;
    if((_S72 > 0.0f))
    {
        c_2 = picture_0(0.0f, vec2<f32>(_S71.z, - _S71.y), vec2<f32>(o_1.gx_1.z, - o_1.gx_1.y), vec2<f32>(o_1.gy_1.z, - o_1.gy_1.y)) * vec4<f32>(_S72);
    }
    else
    {
        c_2 = c_1;
    }
    var _S73 : f32 = o_1.share_0.y;
    if((_S73 > 0.0f))
    {
        c_2 = c_2 + picture_0(0.0f, _S71.xz, o_1.gx_1.xz, o_1.gy_1.xz) * vec4<f32>(_S73);
    }
    var _S74 : f32 = o_1.share_0.z;
    if((_S74 > 0.0f))
    {
        c_2 = c_2 + picture_0(0.0f, vec2<f32>(_S71.x, - _S71.y) + vec2<f32>(0.37000000476837158f), vec2<f32>(o_1.gx_1.x, - o_1.gx_1.y), vec2<f32>(o_1.gy_1.x, - o_1.gy_1.y)) * vec4<f32>(_S74);
    }
    return c_2;
}

fn cragged_0( o_2 : Facing_0,  p_11 : vec3<f32>,  n_3 : vec3<f32>,  h_1 : f32,  f_3 : f32,  deep_0 : f32) -> vec3<f32>
{
    var _S75 : vec3<f32> = normalize(cross(n_3, vec3<f32>(0.31000000238418579f, 0.17000000178813934f, 0.93000000715255737f)));
    var _S76 : vec3<f32> = cross(n_3, _S75);
    var _S77 : vec3<f32> = vec3<f32>(max(f_3, 0.012000000104308128f));
    var _S78 : vec2<f32> = vec2<f32>(crag_0(o_2, p_11 + _S75 * _S77).w, crag_0(o_2, p_11 + _S76 * _S77).w) - vec2<f32>(h_1);
    return normalize(n_3 - (_S75 * vec3<f32>(_S78.x) + _S76 * vec3<f32>(_S78.y)) / _S77 * vec3<f32>(deep_0) * vec3<f32>(smoothstep(0.15999999642372131f, 0.039999999105930328f, f_3)));
}

fn earth_0( m_1 : ptr<function, Matter_0>,  n_4 : ptr<function, vec3<f32>>,  p_12 : vec3<f32>,  f_4 : f32)
{
    var _S79 : vec2<f32> = p_12.xz;
    var _S80 : f32 = fbm_0(_S79 * vec2<f32>(0.045000001788139343f));
    var _S81 : f32 = noise_0(_S79 * vec2<f32>(1.3999999761581421f));
    var _S82 : f32 = smoothstep(0.23999999463558197f, 0.40000000596046448f, 1.0f - (*n_4).y + 0.15999999642372131f * (_S81 - 0.5f));
    var _S83 : vec2<f32> = relief_0(p_12, _S82, f_4);
    var _S84 : vec2<f32> = dpdx(_S79);
    var _S85 : vec2<f32> = dpdy(_S79);
    var _S86 : vec3<f32> = vec3<f32>(0.0f);
    var paint_6 : vec3<f32>;
    if((_S82 < 1.0f))
    {
        var _S87 : f32 = p_12.x;
        var _S88 : f32 = p_12.z;
        var _S89 : f32 = _S84.x;
        var _S90 : f32 = _S84.y;
        var _S91 : f32 = _S85.x;
        var _S92 : f32 = _S85.y;
        var _S93 : vec2<f32> = vec2<f32>(2.2999999523162842f);
        var _S94 : vec2<f32> = vec2<f32>(9.1000003814697266f);
        paint_6 = picture_0(1.0f, _S79 / _S93, _S84 / _S93, _S85 / _S93).xyz * (vec3<f32>(0.34999999403953552f) + picture_0(1.0f, vec2<f32>(_S87 * 0.80000001192092896f - _S88 * 0.60000002384185791f, _S87 * 0.60000002384185791f + _S88 * 0.80000001192092896f) / _S94, vec2<f32>(_S89 * 0.80000001192092896f - _S90 * 0.60000002384185791f, _S89 * 0.60000002384185791f + _S90 * 0.80000001192092896f) / _S94, vec2<f32>(_S91 * 0.80000001192092896f - _S92 * 0.60000002384185791f, _S91 * 0.60000002384185791f + _S92 * 0.80000001192092896f) / _S94).xyz * vec3<f32>(6.0f)) * mix(mix(mix(vec3<f32>(1.3500000238418579f, 1.2000000476837158f, 1.0f), vec3<f32>(0.94999998807907104f, 1.0499999523162842f, 0.89999997615814209f), vec3<f32>(_S80)), vec3<f32>(1.1200000047683716f, 0.74000000953674316f, 0.60000002384185791f), vec3<f32>(smoothstep(0.44999998807907104f, 0.62000000476837158f, fbm_0(_S79 * vec2<f32>(0.12999999523162842f) + vec2<f32>(4.0f))))), vec3<f32>(0.72000002861022949f, 0.57999998331069946f, 1.0f), vec3<f32>((smoothstep(0.51999998092651367f, 0.6600000262260437f, fbm_0(_S79 * vec2<f32>(0.090000003576278687f) + vec2<f32>(31.0f))) * 0.80000001192092896f))) * vec3<f32>((0.62000000476837158f + 0.69999998807907104f * _S83.y));
    }
    else
    {
        paint_6 = _S86;
    }
    var _S95 : vec4<f32> = vec4<f32>(0.0f);
    var _S96 : Facing_0 = facing_0((*n_4), p_12, 4.1999998092651367f);
    var bare_0 : vec4<f32>;
    if((_S82 > 0.0f))
    {
        var bare_1 : vec4<f32> = crag_0(_S96, p_12);
        paint_6 = mix(paint_6, bare_1.xyz * vec3<f32>(1.1200000047683716f, 1.0199999809265137f, 0.98000001907348633f) * vec3<f32>((0.55000001192092896f + 0.5f * _S83.y)) * vec3<f32>((0.69999998807907104f + 0.60000002384185791f * _S81)), vec3<f32>(_S82));
        bare_0 = bare_1;
    }
    else
    {
        bare_0 = _S95;
    }
    (*m_1).paint_0 = paint_6;
    (*m_1).rough_0 = mix(0.92000001668930054f, 0.55000001192092896f, _S82);
    (*m_1).mirror_0 = _S82 * 0.5f;
    if((f_4 < 0.30000001192092896f))
    {
        var _S97 : vec3<f32> = normalize(cross((*n_4), vec3<f32>(0.31000000238418579f, 0.17000000178813934f, 0.93000000715255737f)));
        var _S98 : vec3<f32> = cross((*n_4), _S97);
        var _S99 : vec3<f32> = vec3<f32>(max(f_4, 0.019999999552965164f));
        var _S100 : f32 = _S83.x;
        (*n_4) = normalize((*n_4) - (_S97 * vec3<f32>((relief_0(p_12 + _S97 * _S99, _S82, f_4).x - _S100)) + _S98 * vec3<f32>((relief_0(p_12 + _S98 * _S99, _S82, f_4).x - _S100))) / _S99 * vec3<f32>(smoothstep(0.30000001192092896f, 0.10000000149011612f, f_4)));
        var _S101 : bool;
        if((_S82 > 0.20000000298023224f))
        {
            _S101 = (f_4 < 0.15999999642372131f);
        }
        else
        {
            _S101 = false;
        }
        if(_S101)
        {
            (*n_4) = cragged_0(_S96, p_12, (*n_4), bare_0.w, f_4, 0.15999999642372131f * _S82);
        }
    }
    (*m_1).thin_0 = 0.18000000715255737f * (1.0f - _S82);
    return;
}

fn weathered_0( m_2 : ptr<function, Matter_0>,  n_5 : vec3<f32>,  p_13 : vec3<f32>,  paint_7 : vec3<f32>)
{
    (*m_2).paint_0 = mix(paint_7, vec3<f32>(0.075000002980232239f, 0.085000000894069672f, 0.02500000037252903f), vec3<f32>((smoothstep(0.55000001192092896f, 0.75f, fbm_0(p_13.xz * vec2<f32>(0.80000001192092896f) + vec2<f32>(p_13.y))) * smoothstep(0.10000000149011612f, 0.80000001192092896f, n_5.y) * 0.80000001192092896f)));
    (*m_2).rough_0 = 0.68000000715255737f;
    (*m_2).mirror_0 = 0.5f;
    return;
}

fn stone_0( m_3 : ptr<function, Matter_0>,  n_6 : ptr<function, vec3<f32>>,  p_14 : vec3<f32>,  tint_0 : vec3<f32>,  wild_0 : f32,  f_5 : f32)
{
    var _S102 : vec3<f32> = abs((*n_6));
    var _S103 : vec2<f32>;
    if(((_S102.y) > 0.60000002384185791f))
    {
        _S103 = p_14.xz;
    }
    else
    {
        if(((_S102.x) > (_S102.z)))
        {
            _S103 = p_14.zy;
        }
        else
        {
            _S103 = p_14.xy;
        }
    }
    var paint_8 : vec3<f32>;
    if((wild_0 > 1.5f))
    {
        paint_8 = tint_0 * vec3<f32>((0.75f + 0.40000000596046448f * fbm_0(_S103 * vec2<f32>(0.89999997615814209f)))) * vec3<f32>((0.89999997615814209f + 0.20000000298023224f * noise_0(_S103 * vec2<f32>(14.0f)) * keep_0(0.070000000298023224f, f_5)));
    }
    else
    {
        var _S104 : Facing_0 = facing_0((*n_6), p_14, 2.0999999046325684f);
        var _S105 : vec4<f32> = crag_0(_S104, p_14);
        var _S106 : vec3<f32> = _S105.xyz * tint_0 * vec3<f32>(7.5f) * vec3<f32>((0.69999998807907104f + 0.5f * fbm_0(_S103 * vec2<f32>(1.7000000476837158f))));
        (*n_6) = cragged_0(_S104, p_14, (*n_6), _S105.w, f_5, 0.090000003576278687f);
        paint_8 = _S106;
    }
    weathered_0(&((*m_3)), (*n_6), p_14, paint_8);
    return;
}

fn masonry_0( m_4 : ptr<function, Matter_0>,  n_7 : ptr<function, vec3<f32>>,  p_15 : vec3<f32>,  q_2 : vec2<f32>,  tint_1 : vec4<f32>,  f_6 : f32)
{
    var _S107 : f32 = q_2.y;
    var _S108 : f32 = floor(_S107 / 0.23999999463558197f);
    var _S109 : f32 = q_2.x / 0.51999998092651367f + 0.5f * _S108 + 0.30000001192092896f * hash1_0(_S108);
    var _S110 : vec2<f32> = abs(fract(vec2<f32>(_S109, _S107 / 0.23999999463558197f)) - vec2<f32>(0.5f));
    var _S111 : f32 = max(smoothstep(0.46500000357627869f, 0.5f, _S110.x), smoothstep(0.43000000715255737f, 0.5f, _S110.y)) * keep_0(0.23999999463558197f, f_6);
    var paint_9 : vec3<f32> = tint_1.xyz * vec3<f32>(tint_1.w) * vec3<f32>((0.62000000476837158f + 0.75f * fbm_0(q_2 * vec2<f32>(1.7000000476837158f)))) * vec3<f32>(mix(1.0f, 0.72000002861022949f + 0.56000000238418579f * hash2_0(vec2<f32>(floor(_S109), _S108)), keep_0(0.5f, f_6)));
    var paint_10 : vec3<f32> = mix(paint_9, paint_9 * vec3<f32>(0.34999999403953552f), vec3<f32>(_S111));
    var _S112 : vec3<f32> = bump_0((*n_7), p_15, - _S111 * 0.029999999329447746f + noise_0(q_2 * vec2<f32>(11.0f)) * 0.012000000104308128f * keep_0(0.090000003576278687f, f_6), 1.0f);
    (*n_7) = _S112;
    weathered_0(&((*m_4)), _S112, p_15, paint_10);
    return;
}

fn visibility_0( p_16 : vec3<f32>,  n_8 : vec3<f32>) -> f32
{
    var _S113 : Transform_std140_0 = frame_0.light_0;
    var _S114 : vec4<f32> = Transform_apply_0(&(_S113), vec4<f32>(p_16 + vec3<f32>(0.018999999389052391f) * n_8, 1.0f));
    var _S115 : vec2<f32> = _S114.xy;
    var _S116 : vec2<f32> = _S115 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S117 : bool;
    if((any((((abs(_S115)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S117 = true;
    }
    else
    {
        _S117 = ((_S114.z) <= 0.0f);
    }
    if(_S117)
    {
        _S117 = true;
    }
    else
    {
        _S117 = ((_S114.z) >= 1.0f);
    }
    if(_S117)
    {
        return 1.0f;
    }
    var _S118 : f32 = _S114.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S116), (_S118), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

struct SunPoint_0
{
     uv_2 : vec2<f32>,
     depth_1 : f32,
     edge_0 : f32,
};

fn sunPoint_0( p_17 : vec3<f32>) -> SunPoint_0
{
    var _S119 : Transform_std140_0 = frame_0.light_0;
    var _S120 : vec4<f32> = Transform_apply_0(&(_S119), vec4<f32>(p_17, 1.0f));
    var _S121 : vec3<f32> = _S120.xyz;
    var s_0 : SunPoint_0;
    s_0.uv_2 = _S121.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S122 : f32 = _S121.z;
    s_0.depth_1 = _S122;
    s_0.edge_0 = smoothstep(0.86000001430511475f, 0.98500001430511475f, max(abs(_S121.x), abs(_S121.y)));
    var _S123 : bool;
    if((_S122 <= 0.0f))
    {
        _S123 = true;
    }
    else
    {
        _S123 = (_S122 >= 1.0f);
    }
    if(_S123)
    {
        s_0.edge_0 = 1.0f;
    }
    return s_0;
}

fn sunset_0() -> vec2<f32>
{
    return vec2<f32>(sin(scene_0.place_0.z), cos(scene_0.place_0.z));
}

fn sun_ray_0() -> vec3<f32>
{
    var _S124 : vec2<f32> = sunset_0();
    return normalize(vec3<f32>(_S124.x, scene_0.sky_0.x, _S124.y));
}

fn distribution_0( nh_0 : f32,  a_1 : f32) -> f32
{
    var _S125 : f32 = a_1 * a_1;
    var _S126 : f32 = nh_0 * nh_0 * (_S125 - 1.0f) + 1.0f;
    return _S125 / max(3.1415927410125732f * _S126 * _S126, 9.99999997475242708e-07f);
}

fn direct_0( m_5 : Matter_0,  n_9 : vec3<f32>,  v_0 : vec3<f32>,  l_0 : vec3<f32>,  light_1 : vec3<f32>) -> vec3<f32>
{
    var _S127 : f32 = dot(n_9, l_0);
    var c_3 : vec3<f32> = m_5.paint_0 * vec3<f32>((saturate(_S127) + (m_5.thin_0 * pow(saturate(dot(- v_0, l_0)), 3.0f) * 1.6000000238418579f + m_5.thin_0 * saturate(- _S127) * 0.44999998807907104f))) / vec3<f32>(3.1415927410125732f);
    var c_4 : vec3<f32>;
    if((_S127 > 0.0f))
    {
        var _S128 : vec3<f32> = normalize(l_0 + v_0);
        var _S129 : f32 = m_5.rough_0;
        var _S130 : f32 = m_5.rough_0 + 1.0f;
        var _S131 : f32 = _S130 * _S130 * 0.125f;
        var _S132 : f32 = 1.0f - _S131;
        c_4 = c_3 + (m_5.f0_0 + (vec3<f32>(1.0f) - m_5.f0_0) * vec3<f32>(pow(1.0f - saturate(dot(_S128, v_0)), 5.0f))) * vec3<f32>(min(distribution_0(saturate(dot(n_9, _S128)), max(_S129 * _S129, 0.0020000000949949026f)) * (1.0f / ((_S127 * _S132 + _S131) * (max(dot(n_9, v_0), 0.039999999105930328f) * _S132 + _S131) * 4.0f)) * _S127, 40.0f));
    }
    else
    {
        c_4 = c_3;
    }
    return c_4 * light_1;
}

fn air_colour_0( ray_1 : vec3<f32>,  soft_2 : f32) -> vec3<f32>
{
    var _S133 : f32 = scene_0.sky_0.y;
    var _S134 : vec3<f32> = vec3<f32>(pow(0.5f + 0.5f * dot(normalize(ray_1.xz + vec2<f32>(9.9999997473787516e-06f)), sunset_0()), 3.2000000476837158f));
    var _S135 : f32 = - max(ray_1.y, 0.0f);
    var _S136 : f32 = max(dot(ray_1, sun_ray_0()), 0.0f);
    var _S137 : vec3<f32> = vec3<f32>(scene_0.sunlight_0.w);
    return mix(mix(mix(vec3<f32>(0.20000000298023224f, 0.18999999761581421f, 0.30000001192092896f), vec3<f32>(1.5499999523162842f, 0.60000002384185791f, 0.20000000298023224f), _S134) * vec3<f32>(mix(1.0f, 0.34000000357627869f, _S133)), mix(vec3<f32>(0.12999999523162842f, 0.18999999761581421f, 0.33000001311302185f), vec3<f32>(0.62000000476837158f, 0.36000001430511475f, 0.30000001192092896f), _S134) * vec3<f32>(mix(1.0f, 0.36000001430511475f, _S133)), vec3<f32>((1.0f - exp(_S135 * 8.5f)))), mix(vec3<f32>(0.05000000074505806f, 0.10499999672174454f, 0.23499999940395355f), vec3<f32>(0.017999999225139618f, 0.039999999105930328f, 0.11500000208616257f), vec3<f32>(_S133)), vec3<f32>((1.0f - exp(_S135 * 3.0999999046325684f)))) + vec3<f32>(1.8999999761581421f, 0.80000001192092896f, 0.23999999463558197f) * vec3<f32>(pow(_S136, mix(38.0f, 12.0f, soft_2))) * _S137 * vec3<f32>(0.80000001192092896f) + vec3<f32>(3.5999999046325684f, 1.75f, 0.62000000476837158f) * vec3<f32>(pow(_S136, mix(420.0f, 46.0f, soft_2))) * _S137 * vec3<f32>(mix(1.0f, 0.25f, soft_2));
}

fn lit_by_all_0( m_6 : Matter_0,  p_18 : vec3<f32>,  n_10 : vec3<f32>,  v_1 : vec3<f32>,  horizon_0 : f32,  roof_0 : f32,  person_0 : bool) -> vec3<f32>
{
    var sun_1 : f32 = smoothstep(horizon_0 - 0.0060000000521540642f, horizon_0 + 0.016000000759959221f, scene_0.sky_0.x) * scene_0.sunlight_0.w;
    var sun_2 : f32;
    if((sun_1 > 0.0010000000474974513f))
    {
        sun_2 = sun_1 * mix(visibility_0(p_18, n_10), 1.0f, sunPoint_0(p_18).edge_0 * (1.0f - roof_0));
    }
    else
    {
        sun_2 = sun_1;
    }
    var _S138 : vec2<f32> = sunset_0();
    var _S139 : f32 = 0.5f + 0.5f * dot(n_10, normalize(vec3<f32>(_S138.x, 0.25f, _S138.y)));
    var _S140 : vec3<f32> = vec3<f32>(m_6.shade_0);
    var c_5 : vec3<f32> = direct_0(m_6, n_10, v_1, sun_ray_0(), scene_0.sunlight_0.xyz * vec3<f32>(sun_2)) + m_6.paint_0 * (mix(mix(vec3<f32>(0.12999999523162842f, 0.094999998807907104f, 0.070000000298023224f), vec3<f32>(0.035000000149011612f, 0.035000000149011612f, 0.045000001788139343f), vec3<f32>(scene_0.sky_0.y)), mix(mix(vec3<f32>(0.25f, 0.31999999284744263f, 0.51999998092651367f), vec3<f32>(0.11500000208616257f, 0.16500000655651093f, 0.30000001192092896f), vec3<f32>(scene_0.sky_0.y)), mix(vec3<f32>(1.0199999809265137f, 0.60000002384185791f, 0.40000000596046448f), vec3<f32>(0.36000001430511475f, 0.2199999988079071f, 0.2199999988079071f), vec3<f32>(scene_0.sky_0.y)), vec3<f32>((_S139 * _S139 * 0.62000000476837158f))), vec3<f32>((0.5f + 0.5f * n_10.y))) * _S140 * vec3<f32>(mix(1.0f, 0.34000000357627869f, roof_0)));
    var i_1 : i32 = i32(0);
    var c_6 : vec3<f32> = c_5;
    loop
    {
        if((i_1 < i32(12)))
        {
        }
        else
        {
            break;
        }
        var _S141 : i32 = i_1;
        var _S142 : vec4<f32> = scene_0.lamps_0.data_0[_S141].glow_0;
        if(((scene_0.lamps_0.data_0[_S141].glow_0.w) <= 0.0f))
        {
            i_1 = i_1 + i32(1);
            continue;
        }
        var _S143 : vec3<f32> = scene_0.lamps_0.data_0[_S141].at_0.xyz - p_18;
        var _S144 : f32 = dot(_S143, _S143);
        var _S145 : f32 = scene_0.lamps_0.data_0[_S141].at_0.w;
        if((_S144 > (_S145 * _S145)))
        {
            i_1 = i_1 + i32(1);
            continue;
        }
        var _S146 : f32 = sqrt(_S144);
        var _S147 : vec3<f32> = _S143 / vec3<f32>(_S146);
        var _S148 : f32 = 1.0f - pow(_S146 / _S145, 4.0f);
        var reach_1 : f32 = _S148 * _S148 / (_S144 + 0.059999998658895493f);
        var _S149 : bool;
        if(!person_0)
        {
            _S149 = (_S146 > 0.5f);
        }
        else
        {
            _S149 = false;
        }
        var reach_2 : f32;
        if(_S149)
        {
            reach_2 = reach_1 * past_body_0(p_18 + n_10 * vec3<f32>(0.019999999552965164f), _S147, _S146 - 0.20000000298023224f, 0.054999999701976776f);
        }
        else
        {
            reach_2 = reach_1;
        }
        c_6 = c_6 + direct_0(m_6, n_10, v_1, _S147, _S142.xyz * vec3<f32>(reach_2));
        i_1 = i_1 + i32(1);
    }
    if(((m_6.mirror_0) > 0.0f))
    {
        var _S150 : vec3<f32> = reflect(- v_1, n_10);
        var r_0 : vec3<f32> = _S150;
        r_0[i32(1)] = abs(_S150.y);
        var _S151 : vec3<f32> = m_6.f0_0 + (max(vec3<f32>((1.0f - m_6.rough_0)), m_6.f0_0) - m_6.f0_0) * vec3<f32>(pow(1.0f - saturate(dot(n_10, v_1)), 5.0f));
        var seen_0 : vec3<f32> = air_colour_0(normalize(r_0 + n_10 * vec3<f32>(m_6.rough_0) * vec3<f32>(0.5f)), saturate(m_6.rough_0 * 1.5f)) * vec3<f32>(mix(0.34999999403953552f, 1.0f, smoothstep(-0.019999999552965164f, 0.2199999988079071f + 0.20000000298023224f * m_6.rough_0, r_0.y + 0.15999999642372131f * dot(normalize(r_0.xz + vec2<f32>(9.9999997473787516e-06f)), _S138))));
        var seen_1 : vec3<f32>;
        if(!person_0)
        {
            seen_1 = seen_0 * vec3<f32>(past_body_0(p_18, r_0, 6.0f, 0.019999999552965164f + 0.40000000596046448f * m_6.rough_0));
        }
        else
        {
            seen_1 = seen_0;
        }
        c_6 = c_6 + seen_1 * _S151 * vec3<f32>(m_6.mirror_0) * _S140 * vec3<f32>(mix(1.0f, 0.11999999731779099f, roof_0));
    }
    return c_6;
}

fn fog_at_0( y_1 : f32) -> f32
{
    var _S152 : f32 = y_1 - scene_0.sky_0.w;
    var _S153 : f32;
    if((_S152 < -19.0f))
    {
        _S153 = 0.15999999642372131f;
    }
    else
    {
        if((_S152 < 0.0f))
        {
            _S153 = 1.0f;
        }
        else
        {
            _S153 = exp(- _S152 / 4.5f);
        }
    }
    return _S153;
}

fn fog_below_0( y_2 : f32) -> f32
{
    var _S154 : f32 = y_2 - scene_0.sky_0.w;
    var _S155 : f32;
    if((_S154 < -19.0f))
    {
        _S155 = -19.0f + (_S154 + 19.0f) * 0.15999999642372131f;
    }
    else
    {
        if((_S154 < 0.0f))
        {
            _S155 = _S154;
        }
        else
        {
            _S155 = 4.5f * (1.0f - exp(- _S154 / 4.5f));
        }
    }
    return _S155;
}

fn fog_depth_0( y0_0 : f32,  y1_0 : f32,  dist_0 : f32) -> f32
{
    var _S156 : f32 = abs(y1_0 - y0_0);
    var _S157 : f32;
    if((_S156 < 0.05000000074505806f))
    {
        _S157 = fog_at_0(y0_0);
    }
    else
    {
        _S157 = abs(fog_below_0(y1_0) - fog_below_0(y0_0)) / _S156;
    }
    return scene_0.place_0.w * _S157 * dist_0;
}

fn fog_colour_0( ray_2 : vec3<f32>,  y_3 : f32) -> vec3<f32>
{
    var _S158 : f32 = max(scene_0.sky_0.w - y_3, 0.0f);
    var _S159 : f32 = max(dot(ray_2, sun_ray_0()), 0.0f);
    return mix(vec3<f32>(0.20999999344348907f, 0.25f, 0.36000001430511475f), vec3<f32>(0.039999999105930328f, 0.070000000298023224f, 0.13500000536441803f), vec3<f32>(scene_0.sky_0.y)) * vec3<f32>(mix(1.0f, 0.55000001192092896f, saturate(_S158 * 0.035000000149011612f))) + vec3<f32>(1.1499999761581421f, 0.51999998092651367f, 0.2199999988079071f) * vec3<f32>((scene_0.sunlight_0.w * exp(- _S158 * 0.054999999701976776f))) * vec3<f32>((0.15999999642372131f + 0.55000001192092896f * pow(_S159, 5.0f) + 1.3999999761581421f * pow(_S159, 60.0f)));
}

fn lamp_air_0( ray_3 : vec3<f32>,  dist_1 : f32) -> vec3<f32>
{
    var _S160 : vec3<f32> = vec3<f32>(0.0f);
    var i_2 : i32 = i32(0);
    var sum_0 : vec3<f32> = _S160;
    loop
    {
        if((i_2 < i32(12)))
        {
        }
        else
        {
            break;
        }
        var _S161 : i32 = i_2;
        var _S162 : vec4<f32> = scene_0.lamps_0.data_0[_S161].glow_0;
        if(((scene_0.lamps_0.data_0[_S161].glow_0.w) <= 0.0f))
        {
            i_2 = i_2 + i32(1);
            continue;
        }
        var _S163 : vec3<f32> = scene_0.lamps_0.data_0[_S161].at_0.xyz - frame_0.eye_0.xyz;
        var _S164 : f32 = dot(_S163, ray_3);
        var _S165 : f32 = sqrt(max(dot(_S163, _S163) - _S164 * _S164, 0.012000000104308128f));
        var _S166 : f32 = scene_0.place_0.w * max(fog_at_0(scene_0.lamps_0.data_0[_S161].at_0.y), 0.34000000357627869f * scene_0.sky_0.y) + 0.0010999999940395355f;
        sum_0 = sum_0 + _S162.xyz * vec3<f32>(max((atan((dist_1 - _S164) / _S165) + atan(_S164 / _S165)) / _S165 - 0.10000000149011612f, 0.0f)) * vec3<f32>(_S166) * vec3<f32>(exp(- abs(_S164) * (_S166 * 1.6000000238418579f + 0.0080000003799796104f)));
        i_2 = i_2 + i32(1);
    }
    return sum_0 * vec3<f32>(0.085000000894069672f);
}

fn through_air_0( c_7 : vec3<f32>,  p_19 : vec3<f32>) -> vec3<f32>
{
    var _S167 : vec3<f32> = p_19 - frame_0.eye_0.xyz;
    var _S168 : f32 = length(_S167);
    var _S169 : vec3<f32> = _S167 / vec3<f32>(max(_S168, 0.0010000000474974513f));
    var _S170 : f32 = p_19.y;
    return mix(mix(c_7, air_colour_0(normalize(vec3<f32>(_S169.x, max(_S169.y, 0.0099999997764825821f), _S169.z)), 0.80000001192092896f) * vec3<f32>(0.85000002384185791f), vec3<f32>(1.0f) - exp(vec3<f32>(- _S168) * vec3<f32>(0.00075000000651925802f, 0.00095000001601874828f, 0.0012499999720603228f))), fog_colour_0(_S169, mix(frame_0.eye_0.y, _S170, 0.34999999403953552f)), vec3<f32>((1.0f - exp(- fog_depth_0(frame_0.eye_0.y, _S170, _S168))))) + lamp_air_0(_S169, _S168);
}

struct pixelOutput_0
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) world_1 : vec3<f32>,
    @location(1) normal_3 : vec4<f32>,
    @location(2) colour_4 : vec4<f32>,
    @interpolate(flat) @location(3) what_1 : vec2<f32>,
    @location(4) uv_3 : vec2<f32>,
};

@fragment
fn shade( _S171 : pixelInput_0, @builtin(front_facing) front_0 : bool, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S172 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S171.world_1);
    var n_11 : vec3<f32> = normalize(_S171.normal_3.xyz);
    var _S173 : i32 = i32(_S171.what_1.x + 0.5f);
    var _S174 : bool = ((_S171.what_1.y) > 0.5f);
    var _S175 : f32 = length((fwidth((_S171.world_1))));
    var _S176 : vec2<f32> = _S171.colour_4.xy;
    var _S177 : vec2<f32> = (fwidth((_S176)));
    var _S178 : vec3<f32> = _S171.colour_4.xyz;
    var m_7 : Matter_0 = Matter_x24init_0(_S178, 0.80000001192092896f, vec3<f32>(0.039999999105930328f), 0.0f, 1.0f, 0.0f);
    var _S179 : vec3<f32> = vec3<f32>(0.0f);
    var _S180 : bool = _S173 == i32(0);
    var glow_1 : vec3<f32>;
    var roof_1 : f32;
    if(_S180)
    {
        var _S181 : f32 = _S171.colour_4.w;
        road_0(&(m_7), &(n_11), _S171.world_1, _S171.colour_4, _S177);
        roof_1 = _S181;
        glow_1 = _S179;
    }
    else
    {
        if(_S173 == i32(1))
        {
            earth_0(&(m_7), &(n_11), _S171.world_1, _S175);
            roof_1 = _S171.colour_4.w;
            glow_1 = _S179;
        }
        else
        {
            if(_S173 == i32(2))
            {
                stone_0(&(m_7), &(n_11), _S171.world_1, _S178, _S171.colour_4.w, _S175);
                glow_1 = _S179;
            }
            else
            {
                if(_S173 == i32(13))
                {
                    masonry_0(&(m_7), &(n_11), _S171.world_1, _S171.uv_3, _S171.colour_4, _S175);
                    glow_1 = _S179;
                }
                else
                {
                    if(_S173 == i32(3))
                    {
                        m_7.rough_0 = 0.41999998688697815f;
                        m_7.f0_0 = vec3<f32>(0.20000000298023224f);
                        m_7.mirror_0 = 0.80000001192092896f;
                        glow_1 = _S179;
                    }
                    else
                    {
                        if(_S173 == i32(11))
                        {
                            m_7.f0_0 = _S178;
                            m_7.paint_0 = m_7.paint_0 * vec3<f32>(0.11999999731779099f);
                            m_7.rough_0 = 0.27000001072883606f;
                            m_7.mirror_0 = 1.0f;
                            glow_1 = _S179;
                        }
                        else
                        {
                            if(_S173 == i32(4))
                            {
                                m_7.paint_0 = m_7.paint_0 * vec3<f32>((0.80000001192092896f + 0.40000000596046448f * (noise_0(vec2<f32>(dot(_S171.world_1, vec3<f32>(7.0f, 90.0f, 9.0f)), dot(_S171.world_1, vec3<f32>(60.0f, 5.0f, 40.0f)))) * keep_0(0.019999999552965164f, _S175))));
                                m_7.rough_0 = 0.5f;
                                m_7.mirror_0 = 0.44999998807907104f;
                                glow_1 = _S179;
                            }
                            else
                            {
                                if(_S173 == i32(5))
                                {
                                    var _S182 : f32 = _S171.colour_4.w;
                                    m_7.paint_0 = m_7.paint_0 * vec3<f32>((0.85000002384185791f + 0.30000001192092896f * (noise_0(_S171.world_1.xy * vec2<f32>(210.0f) + vec2<f32>((_S171.world_1.z * 170.0f))) * keep_0(0.0060000000521540642f, _S175))));
                                    m_7.rough_0 = mix(0.94999998807907104f, 0.60000002384185791f, _S182);
                                    m_7.mirror_0 = _S182 * 0.34999999403953552f;
                                    m_7.thin_0 = 0.30000001192092896f * (1.0f - _S182);
                                    if(((dot(n_11, _S172)) < 0.0f))
                                    {
                                        n_11 = - n_11;
                                    }
                                    var _S183 : vec3<f32> = _S171.world_1 - scene_0.rider_0.xyz;
                                    n_11 = bump_0(n_11, _S171.world_1, _S182 * 0.0099999997764825821f * noise_0(vec2<f32>(_S183.y * 13.0f + 2.0f * noise_0(_S183.xz * vec2<f32>(9.0f)), _S183.x * 5.0f)), 1.0f);
                                    glow_1 = _S179;
                                }
                                else
                                {
                                    if(_S173 == i32(8))
                                    {
                                        m_7.rough_0 = 0.5f;
                                        m_7.mirror_0 = 0.30000001192092896f;
                                        m_7.thin_0 = 0.10000000149011612f;
                                        glow_1 = _S179;
                                    }
                                    else
                                    {
                                        if(_S173 == i32(9))
                                        {
                                            var _S184 : f32 = scene_0.sky_0.z;
                                            var _S185 : vec2<f32> = _S171.world_1.xz;
                                            var _S186 : vec2<f32> = vec2<f32>((_S184 * 0.40000000596046448f));
                                            var _S187 : f32 = noise_0(_S185 * vec2<f32>(0.5f) + _S186) + 0.5f * noise_0(_S185 * vec2<f32>(1.7000000476837158f) - vec2<f32>((_S184 * 0.69999998807907104f)));
                                            n_11 = normalize(vec3<f32>(0.0f, 1.0f, 0.0f) + vec3<f32>(dpdx(_S187), 0.0f, dpdy(_S187)) * vec3<f32>(0.0f) + vec3<f32>(noise_0(_S185 * vec2<f32>(0.69999998807907104f) + vec2<f32>((_S184 * 0.5f))) - 0.5f, 0.0f, noise_0(_S171.world_1.zx * vec2<f32>(0.80000001192092896f) - _S186) - 0.5f) * vec3<f32>(0.10000000149011612f) * vec3<f32>(keep_0(6.0f, _S175)));
                                            m_7 = Matter_x24init_0(vec3<f32>(0.0099999997764825821f, 0.017999999225139618f, 0.024000000208616257f), 0.10000000149011612f, vec3<f32>(0.029999999329447746f), 0.0f, 1.0f, 1.0f);
                                            glow_1 = _S179;
                                        }
                                        else
                                        {
                                            if(_S173 == i32(7))
                                            {
                                                var _S188 : f32 = _S171.colour_4.w;
                                                if((_S188 < 0.0f))
                                                {
                                                    roof_1 = -0.5f;
                                                }
                                                else
                                                {
                                                    roof_1 = 0.5f;
                                                }
                                                var _S189 : i32 = i32(_S188 + roof_1);
                                                if((_S189 >= i32(0)))
                                                {
                                                    roof_1 = scene_0.lit_0[_S189 / i32(4)][_S189 % i32(4)];
                                                }
                                                else
                                                {
                                                    roof_1 = 1.0f;
                                                }
                                                if(_S189 == i32(-2))
                                                {
                                                    roof_1 = 0.89999997615814209f;
                                                }
                                                if(_S189 == i32(-3))
                                                {
                                                    roof_1 = 2.0f;
                                                }
                                                var _S190 : vec3<f32> = vec3<f32>(1.0f, 0.5f, 0.16500000655651093f) * vec3<f32>(roof_1) * vec3<f32>(13.0f) * vec3<f32>(pow(abs(dot(n_11, _S172)), 0.69999998807907104f));
                                                m_7.paint_0 = vec3<f32>(0.05000000074505806f);
                                                m_7.rough_0 = 0.11999999731779099f;
                                                m_7.mirror_0 = 1.0f;
                                                glow_1 = _S190;
                                            }
                                            else
                                            {
                                                if(_S173 == i32(12))
                                                {
                                                    var _S191 : f32 = floor(_S171.colour_4.w + 0.5f);
                                                    var uv_4 : vec2<f32> = _S176;
                                                    if(((fract(_S191 * 0.5f)) > 0.25f))
                                                    {
                                                        roof_1 = -1.0f;
                                                    }
                                                    else
                                                    {
                                                        roof_1 = 1.0f;
                                                    }
                                                    uv_4[i32(0)] = 0.5f + (uv_4.x - 0.5f) * roof_1;
                                                    var _S192 : vec2<f32> = vec2<f32>(roof_1, 1.0f);
                                                    var _S193 : vec4<f32> = picture_0(5.0f, uv_4, dpdx(_S176) * _S192, dpdy(_S176) * _S192);
                                                    var _S194 : f32 = step(0.34000000357627869f, hash2_0(vec2<f32>(floor(uv_4.x * 3.0f) + 3.0f * step(0.56999999284744263f, uv_4.y), _S191)));
                                                    var _S195 : vec3<f32> = _S193.xyz;
                                                    var _S196 : f32 = _S193.w;
                                                    m_7.paint_0 = _S195 * mix(vec3<f32>(1.0499999523162842f, 0.92000001668930054f, 0.74000000953674316f), vec3<f32>(0.81999999284744263f, 0.89999997615814209f, 0.98000001907348633f), vec3<f32>(hash1_0(_S191 + 3.0f))) * vec3<f32>(_S171.colour_4.z) * vec3<f32>(mix(1.0f, 0.25f, _S196));
                                                    var _S197 : vec3<f32> = (vec3<f32>(1.0f, 0.5f, 0.15999999642372131f) * vec3<f32>(0.60000002384185791f) + _S195 * vec3<f32>(1.0f, 0.69999998807907104f, 0.30000001192092896f)) * vec3<f32>(_S196) * vec3<f32>(_S194) * vec3<f32>(1.8999999761581421f);
                                                    m_7.rough_0 = mix(0.85000002384185791f, 0.15000000596046448f, _S196);
                                                    m_7.mirror_0 = mix(0.20000000298023224f, 1.0f, _S196);
                                                    glow_1 = _S197;
                                                }
                                                else
                                                {
                                                    if(_S173 == i32(10))
                                                    {
                                                        var _S198 : vec3<f32> = _S178 * vec3<f32>((0.69999998807907104f + 1.6000000238418579f * _S171.colour_4.w));
                                                        m_7.paint_0 = vec3<f32>(0.019999999552965164f);
                                                        glow_1 = _S198;
                                                    }
                                                    else
                                                    {
                                                        glow_1 = _S179;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            roof_1 = 0.0f;
        }
    }
    var _S199 : bool;
    if(_S180)
    {
        _S199 = true;
    }
    else
    {
        _S199 = _S173 == i32(1);
    }
    if(_S199)
    {
        m_7.shade_0 = m_7.shade_0 * (0.55000001192092896f + 0.44999998807907104f * smoothstep(0.30000001192092896f, 1.0f, n_11.y));
    }
    if(_S174)
    {
        m_7.shade_0 = m_7.shade_0 * (0.44999998807907104f + 0.55000001192092896f * saturate((_S171.world_1.y - scene_0.rider_0.y) * 1.2999999523162842f));
        roof_1 = 0.0f;
    }
    var c_8 : vec3<f32> = through_air_0(lit_by_all_0(m_7, _S171.world_1, n_11, _S172, _S171.normal_3.w, roof_1, _S174) + glow_1, _S171.world_1);
    if(_S174)
    {
        roof_1 = 1.0f;
    }
    else
    {
        roof_1 = 0.0f;
    }
    var _S200 : pixelOutput_0 = pixelOutput_0( vec4<f32>(c_8, roof_1) );
    return _S200;
}

fn planted_0( q_3 : vec3<f32>,  t_0 : ptr<function, Plant_std430_0>) -> vec3<f32>
{
    var _S201 : f32 = (*t_0).look_0.x;
    var _S202 : f32 = sin(_S201);
    var _S203 : f32 = cos(_S201);
    var _S204 : f32 = q_3.x;
    var _S205 : f32 = q_3.z;
    var _S206 : vec3<f32> = vec3<f32>(_S204 * _S203 - _S205 * _S202, q_3.y, _S204 * _S202 + _S205 * _S203) * vec3<f32>((*t_0).at_1.w);
    var r_1 : vec3<f32> = _S206;
    var _S207 : f32 = _S206.y;
    r_1[i32(0)] = r_1[i32(0)] + sin(scene_0.sky_0.z * 1.2999999523162842f + (*t_0).look_0.z * 40.0f + (*t_0).at_1.x) * 0.0099999997764825821f * _S207 * _S207 * 0.11999999731779099f;
    return (*t_0).at_1.xyz + r_1;
}

struct Needle_0
{
    @builtin(position) clip_2 : vec4<f32>,
    @location(0) world_2 : vec3<f32>,
    @location(1) normal_4 : vec4<f32>,
    @location(2) colour_5 : vec4<f32>,
    @interpolate(flat) @location(3) what_2 : vec2<f32>,
};

struct vertexInput_2
{
    @location(0) position_2 : vec4<f32>,
    @location(1) normal_5 : vec4<f32>,
    @location(2) colour_6 : vec4<f32>,
};

@vertex
fn tree( _S208 : vertexInput_2, @builtin(instance_index) id_1 : u32) -> Needle_0
{
    var _S209 : Plant_std430_0 = plants_0[id_1];
    var o_3 : Needle_0;
    var _S210 : vec3<f32> = planted_0(_S208.position_2.xyz, &(_S209));
    o_3.world_2 = _S210;
    var _S211 : f32 = _S209.look_0.x;
    var _S212 : f32 = sin(_S211);
    var _S213 : f32 = cos(_S211);
    var _S214 : vec3<f32> = _S208.normal_5.xyz;
    var _S215 : f32 = _S214.x;
    var _S216 : f32 = _S214.z;
    o_3.normal_4 = vec4<f32>(_S215 * _S213 - _S216 * _S212, _S214.y, _S215 * _S212 + _S216 * _S213, _S209.look_0.y);
    o_3.colour_5 = _S208.colour_6;
    o_3.what_2 = vec2<f32>(_S208.position_2.w, _S209.look_0.z);
    var _S217 : Transform_std140_0 = frame_0.camera_0;
    var _S218 : vec4<f32> = Transform_apply_0(&(_S217), vec4<f32>(_S210, 1.0f));
    o_3.clip_2 = _S218;
    return o_3;
}

struct vertexOutput_1
{
    @builtin(position) output_2 : vec4<f32>,
};

struct vertexInput_3
{
    @location(0) position_3 : vec4<f32>,
    @location(1) normal_6 : vec4<f32>,
    @location(2) colour_7 : vec4<f32>,
};

@vertex
fn tree_cast( _S219 : vertexInput_3, @builtin(instance_index) id_2 : u32) -> vertexOutput_1
{
    var q_4 : vec3<f32> = _S219.position_3.xyz;
    var _S220 : Transform_std140_0 = frame_0.light_0;
    var _S221 : Plant_std430_0 = plants_0[id_2];
    var _S222 : vec3<f32> = planted_0(q_4, &(_S221));
    var _S223 : vec4<f32> = Transform_apply_0(&(_S220), vec4<f32>(_S222, 1.0f));
    var _S224 : vertexOutput_1 = vertexOutput_1( _S223 );
    return _S224;
}

fn coveredTwig_0( uv_5 : vec2<f32>) -> vec4<f32>
{
    var _S225 : vec4<f32> = picture_0(2.0f, uv_5, dpdx(uv_5), dpdy(uv_5));
    if(((_S225.w) < 0.5f))
    {
        discard;
    }
    return _S225;
}

struct pixelOutput_1
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) world_3 : vec3<f32>,
    @location(1) normal_7 : vec4<f32>,
    @location(2) colour_8 : vec4<f32>,
    @interpolate(flat) @location(3) what_3 : vec2<f32>,
};

@fragment
fn needles( _S226 : pixelInput_1, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_1
{
    var _S227 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S226.world_3);
    var n_12 : vec3<f32> = normalize(_S226.normal_7.xyz);
    var m_8 : Matter_0 = Matter_x24init_0(_S226.colour_8.xyz, 0.89999997615814209f, vec3<f32>(0.029999999329447746f), 0.0f, 1.0f, 0.0f);
    var n_13 : vec3<f32>;
    if(i32(_S226.what_3.x + 0.5f) == i32(6))
    {
        var _S228 : vec2<f32> = _S226.colour_8.xy;
        var _S229 : vec4<f32> = coveredTwig_0(_S228);
        var _S230 : f32 = _S226.what_3.y;
        m_8.paint_0 = _S229.xyz * mix(mix(vec3<f32>(1.0499999523162842f, 0.80000001192092896f, 0.75f), vec3<f32>(0.74000000953674316f, 0.41999998688697815f, 0.60000002384185791f), vec3<f32>(_S230)), vec3<f32>(0.41999998688697815f, 0.62000000476837158f, 0.69999998807907104f), vec3<f32>((step(0.80000001192092896f, _S230) * 0.75f))) * vec3<f32>((0.75f + 0.5f * _S226.colour_8.z)) * vec3<f32>((0.60000002384185791f + 0.5f * _S226.colour_8.w));
        m_8.thin_0 = 0.94999998807907104f;
        m_8.shade_0 = 0.34999999403953552f + 0.64999997615814209f * _S228.x;
        var _S231 : f32 = dot(n_12, _S227);
        if((_S231 < 0.0f))
        {
            n_13 = normalize(n_12 - vec3<f32>((2.0f * _S231)) * _S227 * vec3<f32>(0.80000001192092896f));
        }
        else
        {
            n_13 = n_12;
        }
    }
    else
    {
        n_13 = n_12;
    }
    var _S232 : pixelOutput_1 = pixelOutput_1( vec4<f32>(through_air_0(lit_by_all_0(m_8, _S226.world_3, n_13, _S227, _S226.normal_7.w, 0.0f, false), _S226.world_3), 0.0f) );
    return _S232;
}

fn hash3_0( p_20 : f32) -> vec3<f32>
{
    var q_5 : vec3<f32> = fract(vec3<f32>(p_20) * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_6 : vec3<f32> = q_5 + vec3<f32>(dot(q_5, q_5.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_6.xxy + q_6.yzz) * q_6.zyx);
}

struct Blade_0
{
    @builtin(position) clip_4 : vec4<f32>,
    @location(0) world_4 : vec3<f32>,
    @location(1) normal_8 : vec4<f32>,
    @location(2) colour_9 : vec4<f32>,
};

@vertex
fn tuft(@builtin(vertex_index) v_2 : u32, @builtin(instance_index) id_3 : u32) -> Blade_0
{
    var _S233 : Plant_std430_0 = plants_0[id_3];
    var _S234 : u32 = v_2 % u32(9);
    var _S235 : f32 = f32(v_2 / u32(9));
    var _S236 : vec3<f32> = hash3_0(f32(id_3) * 7.130000114440918f + _S235 * 1.7100000381469727f);
    var _S237 : f32 = _S236.x;
    var _S238 : f32 = _S233.look_0.x + _S235 * 2.4000000953674316f + _S237;
    var _S239 : f32 = cos(_S238);
    var _S240 : f32 = sin(_S238);
    var _S241 : vec3<f32> = vec3<f32>(_S239, 0.0f, _S240);
    var _S242 : f32 = _S233.at_1.w;
    var _S243 : f32 = (0.20000000298023224f + 0.25999999046325684f * _S236.y) * _S242;
    var _S244 : i32 = AT_1[_S234].y;
    var _S245 : f32 = f32(_S244) * 0.5f;
    var _S246 : vec3<f32> = _S233.at_1.xyz;
    var _S247 : vec3<f32> = _S246 - scene_0.rider_0.xyz;
    var _S248 : f32 = _S236.z;
    var _S249 : vec3<f32> = vec3<f32>(_S245);
    var _S250 : vec3<f32> = vec3<f32>(1.5f);
    var p_21 : vec3<f32> = _S246 + _S241 * vec3<f32>((0.05000000074505806f + 0.2199999988079071f * _S248 * _S242 * _S245 + 0.20000000298023224f * _S245 * _S245 * _S243)) + vec3<f32>(0.0f, _S243 * _S245 * (1.25f - 0.25f * _S245), 0.0f) + (vec3<f32>(0.10000000149011612f, 0.0f, 0.059999998658895493f) * vec3<f32>(sin(scene_0.sky_0.z * 2.2999999523162842f + _S233.at_1.x * 0.80000001192092896f + _S233.at_1.z * 0.60000002384185791f)) + normalize(scene_0.travel_0.xyz + vec3<f32>(9.9999997473787516e-05f)) * vec3<f32>((exp(- dot(_S247, _S247) * 0.10000000149011612f) * min(length(scene_0.travel_0.xyz) * 0.05000000074505806f, 1.2000000476837158f))) * vec3<f32>((0.69999998807907104f + 0.5f * sin(scene_0.sky_0.z * 31.0f + _S248 * 9.0f)))) * _S249 * _S249 * vec3<f32>(_S243) * _S250;
    var _S251 : vec3<f32> = vec3<f32>(- _S240, 0.0f, _S239) * vec3<f32>((f32(AT_1[_S234].x) - 0.5f)) * vec3<f32>(0.026000000536441803f) * vec3<f32>((1.0f - 0.75f * _S245)) * vec3<f32>(_S242);
    var _S252 : f32;
    if(_S244 == i32(2))
    {
        _S252 = 0.0f;
    }
    else
    {
        _S252 = 1.0f;
    }
    var p_22 : vec3<f32> = p_21 + _S251 * vec3<f32>(_S252) * _S250;
    var o_4 : Blade_0;
    o_4.world_4 = p_22;
    o_4.normal_8 = vec4<f32>(normalize(_S241 * vec3<f32>(0.5f) + vec3<f32>(0.0f, 0.89999997615814209f, 0.0f)), _S233.look_0.y);
    o_4.colour_9 = vec4<f32>(mix(vec3<f32>(0.40000000596046448f, 0.27000001072883606f, 0.085000000894069672f), vec3<f32>(0.37999999523162842f, 0.125f, 0.032000001519918442f), vec3<f32>(step(0.51999998092651367f, _S233.look_0.z))) * vec3<f32>((0.60000002384185791f + 0.60000002384185791f * _S237)), _S245);
    var _S253 : Transform_std140_0 = frame_0.camera_0;
    var _S254 : vec4<f32> = Transform_apply_0(&(_S253), vec4<f32>(p_22, 1.0f));
    o_4.clip_4 = _S254;
    return o_4;
}

struct pixelOutput_2
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) world_5 : vec3<f32>,
    @location(1) normal_9 : vec4<f32>,
    @location(2) colour_10 : vec4<f32>,
};

@fragment
fn blade( _S255 : pixelInput_2, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_2
{
    var _S256 : f32 = _S255.colour_10.w;
    var _S257 : pixelOutput_2 = pixelOutput_2( vec4<f32>(through_air_0(lit_by_all_0(Matter_x24init_0(_S255.colour_10.xyz * vec3<f32>((0.34999999403953552f + 0.75f * _S256)), 0.75f, vec3<f32>(0.029999999329447746f), 0.85000002384185791f, 0.34999999403953552f + 0.64999997615814209f * _S256, 0.0f), _S255.world_5, normalize(_S255.normal_9.xyz), normalize(frame_0.eye_0.xyz - _S255.world_5), _S255.normal_9.w, 0.0f, false), _S255.world_5), 0.0f) );
    return _S257;
}

struct Frond_0
{
    @builtin(position) clip_6 : vec4<f32>,
    @location(0) world_6 : vec3<f32>,
    @location(1) normal_10 : vec4<f32>,
    @location(2) uv_6 : vec4<f32>,
};

@vertex
fn frond(@builtin(vertex_index) v_3 : u32, @builtin(instance_index) id_4 : u32) -> Frond_0
{
    var _S258 : Plant_std430_0 = plants_0[id_4];
    var _S259 : u32 = v_3 % u32(6);
    var _S260 : f32 = _S258.look_0.x;
    var _S261 : f32 = _S260 + f32(v_3 / u32(6)) * 1.5707999467849731f;
    var _S262 : f32 = cos(_S261);
    var _S263 : f32 = sin(_S261);
    var _S264 : vec3<f32> = vec3<f32>(_S262, 0.0f, _S263);
    var _S265 : bool = ((_S258.look_0.z) < 0.5f);
    var _S266 : vec2<f32>;
    if(_S265)
    {
        _S266 = vec2<f32>(1.3500000238418579f, 0.80000001192092896f);
    }
    else
    {
        _S266 = vec2<f32>(1.0f, 0.94999998807907104f);
    }
    var _S267 : vec2<f32> = _S266 * vec2<f32>(_S258.at_1.w);
    var _S268 : vec3<f32> = _S258.at_1.xyz;
    var _S269 : vec3<f32> = _S268 - scene_0.rider_0.xyz;
    var _S270 : f32 = _S258.at_1.x;
    var o_5 : Frond_0;
    var _S271 : f32 = AT_0[_S259].x;
    var _S272 : f32 = AT_0[_S259].y;
    var _S273 : f32 = _S267.y;
    var _S274 : vec3<f32> = vec3<f32>(_S272);
    o_5.world_6 = _S268 + _S264 * vec3<f32>((_S271 - 0.5f)) * vec3<f32>(_S267.x) + vec3<f32>(0.0f, _S272 * _S273, 0.0f) + (vec3<f32>(0.090000003576278687f, 0.0f, 0.05000000074505806f) * vec3<f32>(sin(scene_0.sky_0.z * 1.8999999761581421f + _S270 * 0.80000001192092896f + _S258.at_1.z * 0.60000002384185791f)) + normalize(scene_0.travel_0.xyz + vec3<f32>(9.9999997473787516e-05f)) * vec3<f32>((exp(- dot(_S269, _S269) * 0.10000000149011612f) * min(length(scene_0.travel_0.xyz) * 0.05000000074505806f, 1.2000000476837158f))) * vec3<f32>((0.44999998807907104f + 0.30000001192092896f * sin(scene_0.sky_0.z * 27.0f + _S270 * 9.0f)))) * _S274 * _S274 * vec3<f32>(_S273);
    o_5.normal_10 = vec4<f32>(normalize(vec3<f32>(- _S263, 0.0f, _S262) * vec3<f32>(0.34999999403953552f) + vec3<f32>(0.0f, 1.0f, 0.0f)), _S258.look_0.y);
    var _S275 : f32 = 1.0f - _S272;
    var _S276 : f32;
    if(_S265)
    {
        _S276 = 3.0f;
    }
    else
    {
        _S276 = 4.0f;
    }
    o_5.uv_6 = vec4<f32>(_S271, _S275, _S276, fract(_S260 * 7.3000001907348633f));
    var _S277 : Transform_std140_0 = frame_0.camera_0;
    var _S278 : vec4<f32> = Transform_apply_0(&(_S277), vec4<f32>(o_5.world_6, 1.0f));
    o_5.clip_6 = _S278;
    return o_5;
}

struct pixelOutput_3
{
    @location(0) output_5 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) world_7 : vec3<f32>,
    @location(1) normal_11 : vec4<f32>,
    @location(2) uv_7 : vec4<f32>,
};

@fragment
fn frond_shade( _S279 : pixelInput_3, @builtin(position) clip_7 : vec4<f32>) -> pixelOutput_3
{
    var _S280 : vec2<f32> = _S279.uv_7.xy;
    var _S281 : vec4<f32> = picture_0(floor(_S279.uv_7.z + 0.5f), _S280, dpdx(_S280), dpdy(_S280));
    if(((_S281.w) < 0.5f))
    {
        discard;
    }
    var _S282 : f32 = 1.0f - _S279.uv_7.y;
    var _S283 : pixelOutput_3 = pixelOutput_3( vec4<f32>(through_air_0(lit_by_all_0(Matter_x24init_0(_S281.xyz * vec3<f32>((0.55000001192092896f + 0.44999998807907104f * _S279.uv_7.w)) * vec3<f32>((0.44999998807907104f + 0.60000002384185791f * _S282)), 0.80000001192092896f, vec3<f32>(0.029999999329447746f), 0.85000002384185791f, 0.30000001192092896f + 0.69999998807907104f * _S282, 0.0f), _S279.world_7, normalize(_S279.normal_11.xyz), normalize(frame_0.eye_0.xyz - _S279.world_7), _S279.normal_11.w, 0.0f, false), _S279.world_7), 0.0f) );
    return _S283;
}

struct Screen_0
{
    @builtin(position) clip_8 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn Screen_x24init_0( clip_9 : vec4<f32>,  ndc_1 : vec2<f32>) -> Screen_0
{
    var _S284 : Screen_0;
    _S284.clip_8 = clip_9;
    _S284.ndc_0 = ndc_1;
    return _S284;
}

@vertex
fn cover(@builtin(vertex_index) v_4 : u32) -> Screen_0
{
    var _S285 : vec2<f32> = vec2<f32>(f32((((v_4 << (u32(1)))) & (u32(2)))), f32((v_4 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Screen_x24init_0(vec4<f32>(_S285, scene_0.depth_0.x, 1.0f), _S285);
}

struct pixelOutput_4
{
    @location(0) output_6 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn heavens( _S286 : pixelInput_4, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_4
{
    var _S287 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S288 : vec4<f32> = Transform_apply_0(&(_S287), vec4<f32>(_S286.ndc_2, 0.5f, 1.0f));
    var _S289 : vec3<f32> = normalize(_S288.xyz / vec3<f32>(_S288.w) - frame_0.eye_0.xyz);
    var _S290 : f32 = scene_0.sky_0.y;
    var _S291 : f32 = _S289.x;
    var _S292 : f32 = _S289.y;
    var _S293 : f32 = _S289.z;
    var c_9 : vec3<f32> = air_colour_0(normalize(vec3<f32>(_S291, max(_S292, 0.0f), _S293)), 0.0f);
    var _S294 : f32 = dot(_S289, sun_ray_0());
    var _S295 : vec2<f32> = _S289.xz;
    var _S296 : vec2<f32> = sunset_0();
    var _S297 : f32 = pow(0.5f + 0.5f * dot(normalize(_S295 + vec2<f32>(9.9999997473787516e-06f)), _S296), 4.0f);
    var c_10 : vec3<f32>;
    if((_S292 > 0.0040000001899898052f))
    {
        var _S298 : vec2<f32> = _S295 / vec2<f32>((_S292 + 0.090000003576278687f));
        var _S299 : f32 = _S298.x;
        var _S300 : f32 = _S298.y;
        var _S301 : vec2<f32> = vec2<f32>(_S299 * 0.80000001192092896f + _S300 * 0.25f, _S300 * 0.33000001311302185f - _S299 * 0.10000000149011612f) + vec2<f32>((scene_0.sky_0.z * 0.0020000000949949026f));
        var _S302 : f32 = fbm_0(_S301 * vec2<f32>(1.1499999761581421f) + vec2<f32>(3.0f)) * 0.75f + fbm_0(_S301 * vec2<f32>(3.4000000953674316f, 5.1999998092651367f)) * 0.34999999403953552f;
        c_10 = mix(c_9, mix(vec3<f32>(0.20999999344348907f, 0.20000000298023224f, 0.30000001192092896f), vec3<f32>(2.0f, 0.80000001192092896f, 0.33000001311302185f), vec3<f32>(_S297)) * vec3<f32>(mix(1.0f, 0.41999998688697815f, _S290)) * vec3<f32>((0.55000001192092896f + 0.80000001192092896f * _S302)), vec3<f32>((smoothstep(0.46000000834465027f, 0.81999999284744263f, _S302) * smoothstep(0.0f, 0.10000000149011612f, _S292) * 0.77999997138977051f)));
    }
    else
    {
        c_10 = c_9;
    }
    var c_11 : vec3<f32> = c_10 + vec3<f32>(120.0f, 58.0f, 18.0f) * vec3<f32>((smoothstep(cos(0.019500000402331352f), cos(0.016499999910593033f), _S294) * scene_0.sunlight_0.w)) * vec3<f32>(smoothstep(-0.0040000001899898052f, 0.0099999997764825821f, _S292));
    var _S303 : f32 = atan2(_S291, _S293);
    var _S304 : f32 = _S292 / max(length(_S295), 0.0010000000474974513f);
    var i_3 : i32 = i32(0);
    c_10 = c_11;
    loop
    {
        if((i_3 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S305 : f32 = f32(i_3);
        var _S306 : f32 = _S303 * (5.1999998092651367f + 2.5999999046325684f * _S305) + 17.299999237060547f * _S305;
        var _S307 : f32 = (0.059999998658895493f - 0.013000000268220901f * _S305) * (0.34999999403953552f + 1.1000000238418579f * (abs(noise_0(vec2<f32>(_S306, _S305)) - 0.5f) * -1.1000000238418579f + 0.55000001192092896f) + 0.30000001192092896f * noise_0(vec2<f32>(_S306 * 4.0999999046325684f, _S305 + 9.0f)) + 0.10000000149011612f * noise_0(vec2<f32>(_S306 * 17.0f, _S305))) * (1.0f - 0.55000001192092896f * exp(- pow((_S303 - scene_0.place_0.z) * 3.2000000476837158f, 2.0f)));
        var _S308 : vec3<f32> = mix(c_10, mix(mix(air_colour_0(normalize(vec3<f32>(_S291, 0.014999999664723873f, _S293)), 0.69999998807907104f), vec3<f32>(0.029999999329447746f, 0.045000001788139343f, 0.094999998807907104f) * vec3<f32>(mix(1.7000000476837158f, 0.60000002384185791f, _S290)), vec3<f32>((0.30000001192092896f + 0.17000000178813934f * _S305))), air_colour_0(normalize(vec3<f32>(_S291, 0.0099999997764825821f, _S293)), 0.80000001192092896f) * vec3<f32>(0.80000001192092896f), vec3<f32>((exp(- max(_S304, 0.0f) * 32.0f) * 0.41999998688697815f))), vec3<f32>(smoothstep(_S307 + max((fwidth((_S304))), 0.00039999998989515007f), _S307 - 0.00039999998989515007f, _S304)));
        i_3 = i_3 + i32(1);
        c_10 = _S308;
    }
    var _S309 : f32 = frame_0.eye_0.y - scene_0.sky_0.w;
    var _S310 : bool;
    if((_S292 < 0.0f))
    {
        _S310 = (_S309 > 0.0f);
    }
    else
    {
        _S310 = false;
    }
    if(_S310)
    {
        var _S311 : f32 = _S309 / - _S292;
        var _S312 : vec2<f32> = frame_0.eye_0.xz + _S295 * vec2<f32>(_S311);
        var _S313 : f32 = _S311 * _S311 / max(_S309, 1.0f) * 0.001500000013038516f;
        var _S314 : f32 = scene_0.sky_0.z * 0.25f;
        var _S315 : vec2<f32> = vec2<f32>(0.010999999940395355f);
        var _S316 : vec2<f32> = vec2<f32>((_S314 * 0.0099999997764825821f));
        var _S317 : f32 = keep_0(90.0f, _S313);
        var _S318 : vec2<f32> = vec2<f32>(0.037000000476837158f);
        var _S319 : vec2<f32> = vec2<f32>((_S314 * 0.019999999552965164f));
        var _S320 : f32 = keep_0(25.0f, _S313);
        var _S321 : f32 = fbm_0(_S312 * _S315 + _S316) * _S317 + 0.44999998807907104f * fbm_0(_S312 * _S318 - _S319) * _S320;
        c_10 = mix(fog_colour_0(_S289, scene_0.sky_0.w) * vec3<f32>((0.72000002861022949f + 0.55000001192092896f * _S321)) + vec3<f32>(1.5f, 0.68000000715255737f, 0.2800000011920929f) * vec3<f32>(scene_0.sunlight_0.w) * vec3<f32>(saturate((_S321 - (fbm_0((_S312 + _S296 * vec2<f32>(9.0f)) * _S315 + _S316) * _S317 + 0.44999998807907104f * fbm_0((_S312 + _S296 * vec2<f32>(5.0f)) * _S318 - _S319) * _S320)) * 2.5999999046325684f + 0.10000000149011612f)) * vec3<f32>((0.34999999403953552f + _S297)), air_colour_0(normalize(vec3<f32>(_S291, 0.0080000003799796104f, _S293)), 0.60000002384185791f) * vec3<f32>(0.92000001668930054f), vec3<f32>((1.0f - exp(- _S311 * 0.00041999999666586518f))));
    }
    var _S322 : f32;
    if((_S309 > 0.0f))
    {
        _S322 = 0.0f;
    }
    else
    {
        _S322 = 1.0f - exp(- fog_depth_0(frame_0.eye_0.y, frame_0.eye_0.y + _S292 * 4000.0f, 4000.0f));
    }
    var _S323 : pixelOutput_4 = pixelOutput_4( vec4<f32>(mix(c_10, fog_colour_0(_S289, frame_0.eye_0.y), vec3<f32>(_S322)) + lamp_air_0(_S289, min(4000.0f, 400.0f)), 0.0f) );
    return _S323;
}

struct Glint_0
{
    @builtin(position) clip_11 : vec4<f32>,
    @location(0) at_3 : vec2<f32>,
    @location(1) colour_11 : vec4<f32>,
};

fn smear_0( now_0 : vec3<f32>,  then_0 : vec3<f32>,  size_4 : f32,  colour_12 : vec4<f32>,  v_5 : u32) -> Glint_0
{
    var _S324 : Transform_std140_0 = frame_0.camera_0;
    var _S325 : vec4<f32> = Transform_apply_0(&(_S324), vec4<f32>(now_0, 1.0f));
    var _S326 : Transform_std140_0 = scene_0.before_0;
    var _S327 : vec4<f32> = Transform_apply_0(&(_S326), vec4<f32>(then_0, 1.0f));
    var o_6 : Glint_0;
    o_6.at_3 = Q_0[v_5];
    o_6.colour_11 = colour_12;
    var _S328 : f32 = _S325.w;
    var _S329 : bool;
    if((_S328 < 0.11999999731779099f))
    {
        _S329 = true;
    }
    else
    {
        _S329 = ((_S327.w) < 0.11999999731779099f);
    }
    if(_S329)
    {
        o_6.clip_11 = vec4<f32>(0.0f, 0.0f, 2.0f, 1.0f);
        return o_6;
    }
    var _S330 : vec2<f32> = vec2<f32>(_S328);
    var _S331 : vec2<f32> = vec2<f32>(frame_0.motion_0.w / frame_0.motion_0.z, 1.0f);
    var _S332 : vec2<f32> = _S325.xy / _S330 * _S331;
    var _S333 : vec2<f32> = _S327.xy / vec2<f32>(_S327.w) * _S331;
    var along_0 : vec2<f32> = _S332 - _S333;
    var _S334 : f32 = length(along_0);
    var along_1 : vec2<f32>;
    if((_S334 > 9.9999997473787516e-06f))
    {
        along_1 = along_0 / vec2<f32>(_S334);
    }
    else
    {
        along_1 = vec2<f32>(1.0f, 0.0f);
    }
    var wide_0 : f32 = size_4 / _S328 * 1.3500000238418579f;
    var wide_1 : f32;
    if((o_6.colour_11.w) == 0.0f)
    {
        wide_1 = min(wide_0, 0.0060000000521540642f);
    }
    else
    {
        wide_1 = wide_0;
    }
    var _S335 : f32 = max(wide_1, frame_0.motion_0.w * 1.1000000238418579f);
    o_6.colour_11 = o_6.colour_11 * vec4<f32>((wide_1 * wide_1 / (_S335 * (_S335 + _S334 * 0.5f))));
    var _S336 : f32 = Q_0[v_5].y;
    var _S337 : vec2<f32>;
    if((_S336 > 0.0f))
    {
        _S337 = _S332;
    }
    else
    {
        _S337 = _S333;
    }
    var _S338 : vec2<f32> = vec2<f32>(_S335);
    o_6.clip_11 = vec4<f32>((_S337 + along_1 * vec2<f32>(_S336) * _S338 + vec2<f32>(- along_1.y, along_1.x) * vec2<f32>(Q_0[v_5].x) * _S338) / _S331 * _S330, _S325.z, _S328);
    return o_6;
}

@vertex
fn streak(@builtin(vertex_index) v_6 : u32, @builtin(instance_index) id_5 : u32) -> Glint_0
{
    var _S339 : Streak_std430_0 = streaks_0[id_5];
    var _S340 : vec3<f32> = _S339.at_2.xyz;
    return smear_0(_S340, _S340 - _S339.velocity_0.xyz * vec3<f32>(scene_0.travel_0.w), _S339.at_2.w, _S339.colour_0, v_6);
}

fn hidden_0( at_4 : vec4<f32>,  soft_3 : f32) -> f32
{
    var _S341 : vec3<i32> = vec3<i32>(vec2<i32>(at_4.xy), i32(0));
    var _S342 : f32 = (textureLoad((depths_0), ((_S341)).xy, ((_S341)).z)).x;
    return saturate(1.0f + (at_4.w - _S342) / max(_S342 * soft_3, 9.9999997473787516e-06f));
}

struct pixelOutput_5
{
    @location(0) output_7 : vec4<f32>,
};

struct pixelInput_5
{
    @location(0) at_5 : vec2<f32>,
    @location(1) colour_13 : vec4<f32>,
};

@fragment
fn streak_shade( _S343 : pixelInput_5, @builtin(position) clip_12 : vec4<f32>) -> pixelOutput_5
{
    var _S344 : f32 = _S343.at_5.x;
    var _S345 : f32 = _S343.at_5.y;
    var _S346 : vec4<f32> = vec4<f32>((saturate(1.0f - _S344 * _S344) * saturate(1.1499999761581421f - _S345 * _S345)));
    var _S347 : vec4<f32> = _S343.colour_13 * _S346 * _S346;
    var _S348 : f32;
    if(((_S343.colour_13.w) > 0.0f))
    {
        _S348 = 0.11999999731779099f;
    }
    else
    {
        _S348 = 0.0099999997764825821f;
    }
    var _S349 : pixelOutput_5 = pixelOutput_5( _S347 * vec4<f32>(hidden_0(clip_12, _S348)) );
    return _S349;
}

@vertex
fn mote(@builtin(vertex_index) v_7 : u32, @builtin(instance_index) id_6 : u32) -> Glint_0
{
    var _S350 : f32 = f32(id_6);
    var _S351 : vec3<f32> = hash3_0(_S350 + 3.0f);
    var _S352 : vec3<f32> = hash3_0(_S350 * 1.7000000476837158f + 91.0f);
    var _S353 : f32 = scene_0.sky_0.z;
    var _S354 : f32 = sin(_S353 * 1.1000000238418579f + _S351.x * 40.0f);
    var _S355 : f32 = _S351.y;
    var _S356 : f32 = _S353 * 0.89999997615814209f + _S351.z * 40.0f;
    var _S357 : vec3<f32> = vec3<f32>(0.5f * _S354, -0.75f - 0.5f * _S355, 0.5f * cos(_S356));
    var _S358 : vec3<f32> = frame_0.eye_0.xyz + normalize(scene_0.travel_0.xyz + vec3<f32>(0.0f, 0.0f, 0.0010000000474974513f)) * vec3<f32>(9.0f);
    var _S359 : vec3<f32> = _S358 + (fract((_S351 * vec3<f32>(19.0f, 9.0f, 24.0f) + vec3<f32>(0.0f, -0.89999997615814209f * _S353 * (0.60000002384185791f + _S355), 0.0f) + vec3<f32>(_S354, 0.0f, sin(_S356)) * vec3<f32>(0.44999998807907104f) - _S358) / vec3<f32>(19.0f, 9.0f, 24.0f)) - vec3<f32>(0.5f)) * vec3<f32>(19.0f, 9.0f, 24.0f);
    var _S360 : f32 = min(min(1.0f - abs(_S359.x - _S358.x) / 19.0f * 2.0f, 1.0f - abs(_S359.y - _S358.y) / 9.0f * 2.0f), 1.0f - abs(_S359.z - _S358.z) / 24.0f * 2.0f);
    var _S361 : vec3<f32> = vec3<f32>(0.62000000476837158f, 0.33000001311302185f, 0.059999998658895493f) * (vec3<f32>(0.30000001192092896f, 0.34000000357627869f, 0.46000000834465027f) * vec3<f32>(mix(1.0f, 0.40000000596046448f, scene_0.sky_0.y)) + scene_0.sunlight_0.xyz * vec3<f32>((scene_0.sunlight_0.w * visibility_0(_S359, vec3<f32>(0.0f, 1.0f, 0.0f)))) * vec3<f32>((0.10000000149011612f + 0.75f * pow(max(dot(normalize(_S359 - frame_0.eye_0.xyz), sun_ray_0()), 0.0f), 6.0f))));
    var i_4 : i32 = i32(0);
    var c_12 : vec3<f32> = _S361;
    loop
    {
        if((i_4 < i32(12)))
        {
        }
        else
        {
            break;
        }
        var _S362 : i32 = i_4;
        var _S363 : vec3<f32> = scene_0.lamps_0.data_0[_S362].at_0.xyz - _S359;
        if(((scene_0.lamps_0.data_0[_S362].glow_0.w) > 0.0f))
        {
            c_12 = c_12 + vec3<f32>(0.60000002384185791f, 0.40000000596046448f, 0.20000000298023224f) * scene_0.lamps_0.data_0[_S362].glow_0.xyz / vec3<f32>((dot(_S363, _S363) + 0.30000001192092896f)) * vec3<f32>(0.11999999731779099f);
        }
        i_4 = i_4 + i32(1);
    }
    return smear_0(_S359, _S359 - _S357 * vec3<f32>(scene_0.travel_0.w), 0.0035000001080334187f + 0.0054999999701976776f * _S352.z * (0.5f + 0.5f * abs(sin(_S353 * (5.0f + 6.0f * _S352.x) + _S352.y * 30.0f))), vec4<f32>(c_12, 0.85000002384185791f) * vec4<f32>(saturate(_S360 * 6.0f)) * vec4<f32>(0.89999997615814209f), v_7);
}

struct pixelOutput_6
{
    @location(0) output_8 : vec4<f32>,
};

struct pixelInput_6
{
    @location(0) at_6 : vec2<f32>,
    @location(1) colour_14 : vec4<f32>,
};

@fragment
fn mote_shade( _S364 : pixelInput_6, @builtin(position) clip_13 : vec4<f32>) -> pixelOutput_6
{
    var _S365 : f32 = _S364.at_6.x;
    var _S366 : pixelOutput_6 = pixelOutput_6( _S364.colour_14 * vec4<f32>((1.0f - _S365 * _S365)) * vec4<f32>(smoothstep(1.0f, 0.30000001192092896f, abs(_S364.at_6.y))) * vec4<f32>(hidden_0(clip_13, 0.019999999552965164f)) );
    return _S366;
}

struct vertexInput_4
{
    @location(0) position_4 : vec4<f32>,
    @location(1) normal_12 : vec4<f32>,
    @location(2) colour_15 : vec4<f32>,
};

@vertex
fn track( _S367 : vertexInput_4) -> Point_0
{
    var o_7 : Point_0;
    var _S368 : vec3<f32> = _S367.position_4.xyz;
    o_7.world_0 = _S368;
    var _S369 : Transform_std140_0 = frame_0.camera_0;
    var _S370 : vec4<f32> = Transform_apply_0(&(_S369), vec4<f32>(_S368, 1.0f));
    o_7.clip_0 = _S370;
    o_7.clip_0[i32(2)] = o_7.clip_0[i32(2)] + scene_0.depth_0.y * _S370.w;
    o_7.normal_0 = _S367.normal_12;
    o_7.colour_1 = _S367.colour_15;
    var _S371 : vec2<f32> = vec2<f32>(0.0f);
    o_7.uv_0 = _S371;
    o_7.what_0 = _S371;
    return o_7;
}

struct pixelOutput_7
{
    @location(0) output_9 : vec4<f32>,
};

struct pixelInput_7
{
    @location(0) world_8 : vec3<f32>,
    @location(1) normal_13 : vec4<f32>,
    @location(2) colour_16 : vec4<f32>,
    @interpolate(flat) @location(3) what_4 : vec2<f32>,
    @location(4) uv_8 : vec2<f32>,
};

@fragment
fn track_shade( _S372 : pixelInput_7, @builtin(position) clip_14 : vec4<f32>) -> pixelOutput_7
{
    var _S373 : f32 = _S372.colour_16.x;
    var _S374 : f32 = _S372.colour_16.y;
    var _S375 : f32 = _S372.colour_16.z;
    var _S376 : f32 = saturate(1.6000000238418579f - _S375 * 0.55000001192092896f) * _S372.colour_16.w;
    var _S377 : f32 = smoothstep(1.0f, 0.55000001192092896f, abs(_S373));
    var _S378 : f32 = saturate(_S374 * 1.5f - 0.25f) * smoothstep(0.25f, 0.69999998807907104f, noise_0(vec2<f32>(_S373 * 9.0f, dot(_S372.world_8.xz, vec2<f32>(0.89999997615814209f, 1.2999999523162842f)) * 3.0f)) + 0.25f * _S374);
    var _S379 : vec3<f32> = vec3<f32>(_S378);
    var _S380 : vec3<f32> = vec3<f32>(_S377);
    var _S381 : pixelOutput_7 = pixelOutput_7( vec4<f32>((vec3<f32>(0.34000000357627869f, 0.33000001311302185f, 0.33000001311302185f) * _S379 * _S380 * vec3<f32>((0.11999999731779099f + 0.5f * scene_0.sunlight_0.w + 0.25f * (1.0f - scene_0.sky_0.y))) + vec3<f32>(7.0f, 1.8999999761581421f, 0.2800000011920929f) * _S379 * _S380 * vec3<f32>(exp(- _S375 * 9.0f))) * vec3<f32>(_S376), saturate(_S377 * 0.30000001192092896f * (1.0f - _S378) + _S378 * _S377 * 0.55000001192092896f) * _S376) );
    return _S381;
}

struct Branch_0
{
    @builtin(position) clip_15 : vec4<f32>,
    @location(0) uv_9 : vec2<f32>,
    @interpolate(flat) @location(1) kind_0 : f32,
};

struct vertexInput_5
{
    @location(0) position_5 : vec4<f32>,
    @location(1) normal_14 : vec4<f32>,
    @location(2) colour_17 : vec4<f32>,
};

@vertex
fn branch_cast( _S382 : vertexInput_5, @builtin(instance_index) id_7 : u32) -> Branch_0
{
    var o_8 : Branch_0;
    var _S383 : Transform_std140_0 = frame_0.light_0;
    var _S384 : vec3<f32> = _S382.position_5.xyz;
    var _S385 : Plant_std430_0 = plants_0[id_7];
    var _S386 : vec3<f32> = planted_0(_S384, &(_S385));
    var _S387 : vec4<f32> = Transform_apply_0(&(_S383), vec4<f32>(_S386, 1.0f));
    o_8.clip_15 = _S387;
    o_8.uv_9 = _S382.colour_17.xy;
    o_8.kind_0 = _S382.position_5.w;
    return o_8;
}

struct pixelInput_8
{
    @location(0) uv_10 : vec2<f32>,
    @interpolate(flat) @location(1) kind_1 : f32,
};

@fragment
fn branch_cover( _S388 : pixelInput_8, @builtin(position) clip_16 : vec4<f32>)
{
    if(i32(_S388.kind_1 + 0.5f) == i32(6))
    {
        var _S389 : vec4<f32> = coveredTwig_0(_S388.uv_10);
    }
    return;
}
