@binding(2) @group(2) var<storage, read_write> cells_0 : array<atomic<i32>>;

struct Swim_std140_0
{
    @align(16) step_0 : vec4<f32>,
    @align(16) centre_0 : vec4<f32>,
    @align(16) shape_0 : vec4<f32>,
    @align(16) threats_0 : array<vec4<f32>, i32(4)>,
    @align(16) darts_0 : array<vec4<f32>, i32(4)>,
    @align(16) lens_0 : vec4<f32>,
    @align(16) grid_0 : vec4<f32>,
};

@binding(0) @group(2) var<uniform> swim_0 : Swim_std140_0;
struct Fish_std430_0
{
    @align(16) at_0 : vec4<f32>,
    @align(16) going_0 : vec4<f32>,
};

@binding(1) @group(2) var<storage, read_write> fish_0 : array<Fish_std430_0>;

struct Lamp_std140_0
{
    @align(16) at_1 : vec4<f32>,
    @align(16) glow_0 : vec4<f32>,
};

struct _Array_std140_Lamp24_0
{
    @align(16) data_0 : array<Lamp_std140_0, i32(24)>,
};

struct Water_std140_0
{
    @align(16) clock_0 : vec4<f32>,
    @align(16) air_0 : vec4<f32>,
    @align(16) sunlight_0 : vec4<f32>,
    @align(16) ambient_0 : vec4<f32>,
    @align(16) focus_0 : vec4<f32>,
    @align(16) tiles_0 : vec4<f32>,
    @align(16) shoal_0 : vec4<f32>,
    @align(16) burst_0 : vec4<f32>,
    @align(16) vent_0 : vec4<f32>,
    @align(16) spiral_0 : vec4<f32>,
    @align(16) deep_0 : vec4<f32>,
    @align(16) lamps_0 : _Array_std140_Lamp24_0,
    @align(16) attenuation_0 : vec4<f32>,
    @align(16) extinction_0 : vec4<f32>,
    @align(16) scattering_0 : vec4<f32>,
};

@binding(0) @group(1) var<uniform> water_0 : Water_std140_0;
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
@binding(4) @group(2) var<storage, read_write> chosen_0 : array<u32>;

@binding(3) @group(2) var<storage, read_write> draws_0 : array<atomic<u32>>;

@binding(7) @group(2) var<uniform> batch_0 : vec4<f32>;
@binding(6) @group(2) var<storage, read> visible_0 : array<u32>;

@binding(5) @group(2) var<storage, read> school_0 : array<Fish_std430_0>;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

@binding(3) @group(1) var caustics_0 : texture_2d_array<f32>;

@binding(5) @group(1) var tiled_0 : sampler;

@compute
@workgroup_size(64, 1, 1)
fn clearCells(@builtin(global_invocation_id) id_0 : vec3<u32>)
{
    atomicStore(&(cells_0[id_0.x]), i32(0));
    return;
}

fn hash3_0( n_0 : u32) -> vec3<f32>
{
    var _S1 : vec3<u32> = (vec3<u32>(n_0, n_0 * u32(2654435769), n_0 * u32(2246822507)) + vec3<u32>(u32(1), u32(7), u32(31))) * vec3<u32>(u32(1664525)) + vec3<u32>(u32(1013904223));
    var h_0 : vec3<u32> = _S1;
    h_0[i32(0)] = h_0[i32(0)] + _S1.y * _S1.z;
    h_0[i32(1)] = h_0[i32(1)] + h_0.z * h_0.x;
    h_0[i32(2)] = h_0[i32(2)] + h_0.x * h_0.y;
    var _S2 : vec3<u32> = (h_0 ^ (((h_0 >> (vec3<u32>(u32(16)))))));
    h_0 = _S2;
    h_0[i32(0)] = h_0[i32(0)] + _S2.y * _S2.z;
    h_0[i32(1)] = h_0[i32(1)] + h_0.z * h_0.x;
    h_0[i32(2)] = h_0[i32(2)] + h_0.x * h_0.y;
    return vec3<f32>((h_0 >> (vec3<u32>(u32(8))))) / vec3<f32>(1.6777216e+07f);
}

struct Fish_0
{
     at_0 : vec4<f32>,
     going_0 : vec4<f32>,
};

@compute
@workgroup_size(64, 1, 1)
fn spawn(@builtin(global_invocation_id) id_1 : vec3<u32>)
{
    var _S3 : u32 = id_1.x;
    if((_S3 >= u32(swim_0.step_0.z)))
    {
        return;
    }
    var h_1 : vec3<f32> = hash3_0(_S3);
    var g_0 : vec3<f32> = hash3_0(_S3 + u32(7919));
    var a_0 : f32 = 6.2831854820251465f * h_1.x;
    var r_0 : f32 = mix(swim_0.step_0.w + 0.30000001192092896f, swim_0.shape_0.x, sqrt(h_1.y));
    var f_0 : Fish_0;
    var _S4 : f32 = cos(a_0);
    var _S5 : f32 = sin(a_0);
    f_0.at_0 = vec4<f32>(swim_0.centre_0.xyz + vec3<f32>(r_0 * _S4, (h_1.z * 2.0f - 1.0f) * swim_0.shape_0.y * 0.80000001192092896f, r_0 * _S5), 6.2831854820251465f * g_0.x);
    f_0.going_0 = vec4<f32>(vec3<f32>(- _S5, 0.0f, _S4) * vec3<f32>((1.2000000476837158f + 0.40000000596046448f * g_0.y)), 0.0f);
    fish_0[_S3].at_0 = f_0.at_0;
    fish_0[_S3].going_0 = f_0.going_0;
    return;
}

fn gridTurn_0( v_0 : vec3<f32>) -> vec3<f32>
{
    var _S6 : f32 = v_0.x;
    var _S7 : f32 = v_0.z;
    return vec3<f32>(swim_0.grid_0.z * _S6 + swim_0.grid_0.w * _S7, v_0.y, swim_0.grid_0.z * _S7 - swim_0.grid_0.w * _S6);
}

fn cellSpace_0( p_0 : vec3<f32>) -> vec3<f32>
{
    return gridTurn_0(p_0 - swim_0.centre_0.xyz) / vec3<f32>(0.55000001192092896f) + vec3<f32>(32.0f) + swim_0.grid_0.xyx * vec3<f32>(1.0f, 1.0f, 0.61799997091293335f);
}

fn cellIndex_0( c_0 : vec3<i32>) -> i32
{
    var _S8 : vec3<i32> = clamp(c_0, vec3<i32>(i32(0)), vec3<i32>(i32(63)));
    return i32(4) * (_S8.x + i32(64) * (_S8.y + i32(64) * _S8.z));
}

@compute
@workgroup_size(64, 1, 1)
fn deposit(@builtin(global_invocation_id) id_2 : vec3<u32>)
{
    var _S9 : u32 = id_2.x;
    if((_S9 >= u32(swim_0.step_0.z)))
    {
        return;
    }
    var f_1 : Fish_std430_0 = fish_0[_S9];
    var c_1 : i32 = cellIndex_0(vec3<i32>(floor(cellSpace_0(fish_0[_S9].at_0.xyz))));
    var _S10 : i32 = atomicAdd(&(cells_0[c_1]), i32(256));
    var _S11 : vec3<i32> = vec3<i32>(round(f_1.going_0.xyz * vec3<f32>(256.0f)));
    var _S12 : i32 = atomicAdd(&(cells_0[c_1 + i32(1)]), _S11.x);
    var _S13 : i32 = atomicAdd(&(cells_0[c_1 + i32(2)]), _S11.y);
    var _S14 : i32 = atomicAdd(&(cells_0[c_1 + i32(3)]), _S11.z);
    return;
}

fn gridBack_0( v_1 : vec3<f32>) -> vec3<f32>
{
    var _S15 : f32 = v_1.x;
    var _S16 : f32 = v_1.z;
    return vec3<f32>(swim_0.grid_0.z * _S15 - swim_0.grid_0.w * _S16, v_1.y, swim_0.grid_0.z * _S16 + swim_0.grid_0.w * _S15);
}

fn value_0( i_0 : vec3<i32>) -> f32
{
    var h_2 : vec3<u32> = vec3<u32>(i_0) * vec3<u32>(u32(2654435769), u32(2246822507), u32(3266489909));
    var x_1 : u32 = ((((h_2.x) ^ ((h_2.y)))) ^ ((h_2.z)));
    var x_2 : u32 = ((x_1 ^ (((x_1 >> (u32(15))))))) * u32(739982445);
    var x_3 : u32 = ((x_2 ^ (((x_2 >> (u32(12))))))) * u32(695872825);
    return f32((((x_3 ^ (((x_3 >> (u32(15))))))) >> (u32(8)))) / 1.6777216e+07f;
}

fn noise_0( p_1 : vec3<f32>) -> f32
{
    var _S17 : vec3<i32> = vec3<i32>(floor(p_1));
    var f_2 : vec3<f32> = fract(p_1);
    var f_3 : vec3<f32> = f_2 * f_2 * (vec3<f32>(3.0f) - vec3<f32>(2.0f) * f_2);
    var _S18 : f32 = f_3.x;
    var _S19 : f32 = f_3.y;
    return mix(mix(mix(value_0(_S17), value_0(_S17 + vec3<i32>(i32(1), i32(0), i32(0))), _S18), mix(value_0(_S17 + vec3<i32>(i32(0), i32(1), i32(0))), value_0(_S17 + vec3<i32>(i32(1), i32(1), i32(0))), _S18), _S19), mix(mix(value_0(_S17 + vec3<i32>(i32(0), i32(0), i32(1))), value_0(_S17 + vec3<i32>(i32(1), i32(0), i32(1))), _S18), mix(value_0(_S17 + vec3<i32>(i32(0), i32(1), i32(1))), value_0(_S17 + vec3<i32>(i32(1), i32(1), i32(1))), _S18), _S19), f_3.z);
}

fn eddies_0( p_2 : vec3<f32>) -> vec3<f32>
{
    var _S20 : f32 = p_2.x;
    var _S21 : f32 = p_2.y;
    var _S22 : f32 = p_2.z;
    var _S23 : vec3<f32> = vec3<f32>(0.36000001430511475f * _S20 + 0.47999998927116394f * _S21 - 0.80000001192092896f * _S22, -0.80000001192092896f * _S20 + 0.60000002384185791f * _S21, 0.47999998927116394f * _S20 + 0.63999998569488525f * _S21 + 0.60000002384185791f * _S22);
    return vec3<f32>(2.0f) * vec3<f32>(noise_0(_S23), noise_0(_S23 + vec3<f32>(31.700000762939453f)), noise_0(_S23 + vec3<f32>(77.099998474121094f))) - vec3<f32>(1.0f);
}

@compute
@workgroup_size(64, 1, 1)
fn advance(@builtin(global_invocation_id) id_3 : vec3<u32>)
{
    var _S24 : u32 = id_3.x;
    if((_S24 >= u32(swim_0.step_0.z)))
    {
        return;
    }
    var f_4 : Fish_0;
    f_4.at_0 = fish_0[_S24].at_0;
    f_4.going_0 = fish_0[_S24].going_0;
    var p_3 : vec3<f32> = f_4.at_0.xyz;
    var v_2 : vec3<f32> = f_4.going_0.xyz;
    var dt_0 : f32 = swim_0.step_0.y;
    var quirk_0 : vec3<f32> = hash3_0(_S24);
    var _S25 : vec3<f32> = vec3<f32>(0.5f);
    var g_1 : vec3<f32> = cellSpace_0(p_3) - _S25;
    var _S26 : vec3<i32> = vec3<i32>(floor(g_1));
    var _S27 : vec3<f32> = g_1 - vec3<f32>(_S26);
    var _S28 : vec3<f32> = vec3<f32>(0.0f);
    var i_1 : i32 = i32(0);
    var rho_0 : f32 = 0.0f;
    var flow_0 : vec3<f32> = _S28;
    var slope_0 : vec3<f32> = _S28;
    loop
    {
        if((i_1 < i32(8)))
        {
        }
        else
        {
            break;
        }
        var o_0 : vec3<i32> = vec3<i32>((i_1 & (i32(1))), (((i_1 >> (u32(1)))) & (i32(1))), (((i_1 >> (u32(2)))) & (i32(1))));
        var c_2 : i32 = cellIndex_0(_S26 + o_0);
        var _S29 : vec3<f32> = vec3<f32>(1.0f);
        var _S30 : vec3<f32> = vec3<f32>(o_0);
        var w_1 : vec3<f32> = mix(_S29 - _S27, _S27, _S30);
        var _S31 : i32 = atomicLoad(&(cells_0[c_2]));
        var n_1 : f32 = f32(_S31) / 256.0f;
        var _S32 : f32 = w_1.x;
        var _S33 : f32 = w_1.y;
        var _S34 : f32 = _S32 * _S33;
        var _S35 : f32 = w_1.z;
        var weight_0 : f32 = _S34 * _S35;
        var rho_1 : f32 = rho_0 + weight_0 * n_1;
        var _S36 : i32 = atomicLoad(&(cells_0[c_2 + i32(1)]));
        var _S37 : f32 = f32(_S36);
        var _S38 : i32 = atomicLoad(&(cells_0[c_2 + i32(2)]));
        var _S39 : f32 = f32(_S38);
        var _S40 : i32 = atomicLoad(&(cells_0[c_2 + i32(3)]));
        var flow_1 : vec3<f32> = flow_0 + vec3<f32>(weight_0) * vec3<f32>(_S37, _S39, f32(_S40)) / vec3<f32>(256.0f);
        var slope_1 : vec3<f32> = slope_0 + vec3<f32>(n_1) * (vec3<f32>(2.0f) * _S30 - _S29) * vec3<f32>(_S33 * _S35, _S32 * _S35, _S34);
        i_1 = i_1 + i32(1);
        rho_0 = rho_1;
        flow_0 = flow_1;
        slope_0 = slope_1;
    }
    var slope_2 : vec3<f32> = gridBack_0(slope_0);
    var q_0 : vec3<f32> = p_3 - swim_0.centre_0.xyz;
    var radial_0 : f32 = length(q_0.xz);
    var _S41 : f32 = q_0.x;
    var _S42 : f32 = q_0.z;
    var out3_0 : vec3<f32> = vec3<f32>(_S41, 0.0f, _S42) / vec3<f32>(max(radial_0, 0.05000000074505806f));
    var cruise_0 : f32 = mix(1.1499999761581421f, 1.6499999761581421f, quirk_0.x);
    var a_1 : vec3<f32> = vec3<f32>(2.2000000476837158f) * (flow_0 / vec3<f32>(max(rho_0, 0.0010000000474974513f)) - v_2) * vec3<f32>(saturate(rho_0 * 0.5f));
    var crowd_0 : f32 = rho_0 / swim_0.shape_0.w;
    var _S43 : vec3<f32> = slope_2 / vec3<f32>(swim_0.shape_0.w);
    if((crowd_0 > 1.0f))
    {
        rho_0 = 5.5f * min(crowd_0 - 1.0f, 3.0f);
    }
    else
    {
        rho_0 = -0.34999999403953552f;
    }
    var _S44 : f32 = q_0.y;
    var hollow_0 : f32 = swim_0.step_0.w * (1.0f + 0.2800000011920929f * sin(_S44 * 0.55000001192092896f + swim_0.step_0.x * 0.5f) + 0.18000000715255737f * sin(atan2(_S42, _S41) * 2.0f + swim_0.step_0.x * 0.33000001311302185f));
    var waist_0 : f32 = 1.0f + 0.17000000178813934f * sin(_S44 * 0.62000000476837158f - swim_0.step_0.x * 0.40999999642372131f);
    a_1 = a_1 - _S43 * vec3<f32>(rho_0) + vec3<f32>(0.85000002384185791f) * (vec3<f32>(- out3_0.z, 0.0f, out3_0.x) * vec3<f32>(swim_0.centre_0.w) * vec3<f32>(cruise_0) - v_2) + out3_0 * vec3<f32>(5.0f) * vec3<f32>(max(hollow_0 - radial_0, 0.0f)) - normalize(q_0 / (swim_0.shape_0.xyz * swim_0.shape_0.xyz) + vec3<f32>(9.9999997473787516e-06f)) * vec3<f32>(7.0f) * vec3<f32>(max(length(q_0 / (swim_0.shape_0.xyz * vec3<f32>(waist_0, 1.0f, waist_0))) - 0.92000001668930054f, 0.0f)) - out3_0 * vec3<f32>(0.89999997615814209f) * vec3<f32>((1.0f - smoothstep(0.20000000298023224f, 1.0f, crowd_0))) * vec3<f32>(smoothstep(hollow_0, hollow_0 + 1.5f, radial_0)) + eddies_0(p_3 * vec3<f32>(0.41999998688697815f) + vec3<f32>(0.0f, swim_0.step_0.x * 0.20999999344348907f, quirk_0.z * 0.30000001192092896f)) * vec3<f32>(1.1499999761581421f) + (quirk_0 - _S25) * vec3<f32>(0.69999998807907104f);
    a_1[i32(1)] = a_1[i32(1)] - 6.0f * max(p_3.y + 1.1000000238418579f, 0.0f);
    var alarm_0 : f32 = 0.0f;
    i_1 = i32(0);
    loop
    {
        if((i_1 < i32(5)))
        {
        }
        else
        {
            break;
        }
        var _S45 : bool = (i_1 < i32(4));
        var t_0 : vec4<f32>;
        if(_S45)
        {
            t_0 = swim_0.threats_0[i_1];
        }
        else
        {
            t_0 = swim_0.lens_0;
        }
        var _S46 : f32 = t_0.w;
        if((_S46 <= 0.0f))
        {
            i_1 = i_1 + i32(1);
            continue;
        }
        var dart_0 : vec3<f32>;
        if(_S45)
        {
            dart_0 = swim_0.darts_0[i_1].xyz;
        }
        else
        {
            dart_0 = _S28;
        }
        var d_0 : vec3<f32> = p_3 - t_0.xyz - dart_0 * vec3<f32>(0.2199999988079071f);
        var r_1 : f32 = length(d_0);
        var near_0 : f32 = saturate(1.0f - r_1 / _S46);
        if((near_0 <= 0.0f))
        {
            i_1 = i_1 + i32(1);
            continue;
        }
        var away_0 : vec3<f32> = d_0 / vec3<f32>(max(r_1, 0.05000000074505806f));
        var _S47 : vec3<f32> = vec3<f32>(near_0);
        var _S48 : vec3<f32> = (away_0 * vec3<f32>(46.0f) + normalize(dart_0 - away_0 * vec3<f32>(dot(dart_0, away_0)) + vec3<f32>(9.9999997473787516e-05f)) * vec3<f32>(9.0f)) * _S47 * _S47;
        if(_S45)
        {
            rho_0 = 1.0f;
        }
        else
        {
            rho_0 = 0.80000001192092896f;
        }
        a_1 = a_1 + _S48 * vec3<f32>(rho_0);
        alarm_0 = max(alarm_0, near_0);
        i_1 = i_1 + i32(1);
    }
    var speed_0 : f32 = length(v_2);
    var brisk_0 : f32 = cruise_0 + 5.1999998092651367f * alarm_0;
    var _S49 : vec3<f32> = v_2 / vec3<f32>(max(speed_0, 0.05000000074505806f)) * vec3<f32>((brisk_0 - speed_0));
    if((speed_0 > brisk_0))
    {
        rho_0 = 1.5f;
    }
    else
    {
        rho_0 = 3.0f;
    }
    var _S50 : vec3<f32> = a_1 + _S49 * vec3<f32>(rho_0);
    var _S51 : vec3<f32> = _S50 * vec3<f32>(min(1.0f, (9.0f + 40.0f * alarm_0) / max(length(_S50), 0.0010000000474974513f)));
    a_1 = _S51;
    var _S52 : vec3<f32> = vec3<f32>(dt_0);
    v_2 = v_2 + _S51 * _S52;
    v_2[i32(1)] = v_2[i32(1)] * (1.0f - 0.55000001192092896f * dt_0);
    var speed_1 : f32 = length(v_2);
    var _S53 : vec3<f32> = v_2 * vec3<f32>((clamp(speed_1, 0.44999998807907104f, 7.0f) / max(speed_1, 0.0010000000474974513f)));
    v_2 = _S53;
    var p_4 : vec3<f32> = p_3 + _S53 * _S52;
    var bank_0 : f32 = clamp(dot(_S51, normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), normalize(_S53)) + vec3<f32>(9.9999997473787516e-05f))) * 0.15999999642372131f + 0.34999999403953552f * (noise_0(p_4 * vec3<f32>(0.80000001192092896f) + vec3<f32>((swim_0.step_0.x * 0.60000002384185791f))) - 0.5f), -1.1499999761581421f, 1.1499999761581421f);
    f_4.at_0 = vec4<f32>(p_4, ((((f_4.at_0.w + dt_0 * (6.0f + 5.4000000953674316f * speed_1))) % ((402.12387084960938f)))));
    f_4.going_0 = vec4<f32>(_S53, mix(f_4.going_0.w, bank_0, 1.0f - exp(-7.0f * dt_0)));
    fish_0[_S24].at_0 = f_4.at_0;
    fish_0[_S24].going_0 = f_4.going_0;
    return;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_5 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_5.x) + (*this_0).y_0 * vec4<f32>(p_5.y) + (*this_0).z_0 * vec4<f32>(p_5.z) + (*this_0).w_0 * vec4<f32>(p_5.w);
}

fn bodyLength_0( i_2 : u32) -> f32
{
    return mix(0.17000000178813934f, 0.25499999523162842f, hash3_0(i_2 + u32(104729)).y);
}

fn detailLevel_0( id_4 : vec3<u32>) -> u32
{
    var _S54 : u32 = id_4.x;
    if((_S54 >= u32(swim_0.step_0.z)))
    {
        return u32(3);
    }
    var p_6 : vec3<f32> = fish_0[_S54].at_0.xyz + fish_0[_S54].going_0.xyz * vec3<f32>(water_0.shoal_0.w);
    var _S55 : Transform_std140_0 = frame_0.camera_0;
    var _S56 : vec4<f32> = Transform_apply_0(&(_S55), vec4<f32>(p_6, 1.0f));
    var margin_0 : f32 = 0.30000001192092896f * max(frame_0.camera_0.x_0.x, 1.0f) + 0.60000002384185791f;
    var _S57 : f32 = _S56.w;
    var _S58 : bool;
    if((_S57 < -0.30000001192092896f))
    {
        _S58 = true;
    }
    else
    {
        _S58 = (any((((abs(_S56.xy)) > vec2<f32>((_S57 + margin_0))))));
    }
    if(_S58)
    {
        return u32(3);
    }
    var pixels_0 : f32 = bodyLength_0(_S54) / max(_S57, 0.05000000074505806f) * length(vec3<f32>(frame_0.camera_0.x_0.y, frame_0.camera_0.y_0.y, frame_0.camera_0.z_0.y)) * 0.5f / frame_0.motion_0.w;
    if((pixels_0 < 0.80000001192092896f))
    {
        return u32(3);
    }
    var level_0 : u32;
    if((pixels_0 > 150.0f))
    {
        level_0 = u32(0);
    }
    else
    {
        if((pixels_0 > 24.0f))
        {
            level_0 = u32(1);
        }
        else
        {
            level_0 = u32(2);
        }
    }
    return level_0;
}

var<workgroup> ranks_0 : array<u32, i32(64)>;

fn scanBlock_0( lane_0 : u32,  initial_0 : u32)
{
    ranks_0[lane_0] = initial_0;
    workgroupBarrier();
    var n_2 : u32 = u32(1);
    loop
    {
        if((n_2 < u32(64)))
        {
        }
        else
        {
            break;
        }
        var _S59 : u32 = ranks_0[lane_0];
        var _S60 : u32;
        if((lane_0 >= n_2))
        {
            _S60 = ranks_0[((lane_0 - n_2) & (u32(63)))];
        }
        else
        {
            _S60 = u32(0);
        }
        var sum_0 : u32 = _S59 + _S60;
        workgroupBarrier();
        ranks_0[lane_0] = sum_0;
        workgroupBarrier();
        n_2 = n_2 * u32(2);
    }
    return;
}

@compute
@workgroup_size(64, 1, 1)
fn choose(@builtin(global_invocation_id) id_5 : vec3<u32>, @builtin(local_invocation_index) lane_1 : u32)
{
    var count_0 : u32 = u32(swim_0.step_0.z);
    var level_1 : u32 = detailLevel_0(id_5);
    var bit_0 : u32;
    if((level_1 < u32(3)))
    {
        bit_0 = (u32(1) << ((u32(8) * level_1)));
    }
    else
    {
        bit_0 = u32(0);
    }
    scanBlock_0(lane_1, bit_0);
    var _S61 : u32 = id_5.x;
    if((_S61 < count_0))
    {
        chosen_0[u32(3) * count_0 + _S61] = (((level_1 << (u32(8)))) | ((((((ranks_0[lane_1] - bit_0) >> ((u32(8) * level_1)))) & (u32(255))))));
    }
    if(lane_1 == u32(63))
    {
        var _S62 : u32 = u32(4) * count_0 + u32(3) * (_S61 / u32(64));
        var l_0 : u32 = u32(0);
        loop
        {
            if((l_0 < u32(3)))
            {
            }
            else
            {
                break;
            }
            chosen_0[_S62 + l_0] = ((((ranks_0[lane_1]) >> ((u32(8) * l_0)))) & (u32(255)));
            l_0 = l_0 + u32(1);
        }
    }
    return;
}

@compute
@workgroup_size(64, 1, 1)
fn offsets(@builtin(workgroup_id) group_0 : vec3<u32>, @builtin(local_invocation_index) lane_2 : u32)
{
    var count_1 : u32 = u32(swim_0.step_0.z);
    var blocks_0 : u32 = (count_1 + u32(63)) / u32(64);
    var lo_0 : u32 = blocks_0 * lane_2 / u32(64);
    var _S63 : u32 = blocks_0 * (lane_2 + u32(1)) / u32(64);
    var _S64 : u32 = group_0.x;
    var _S65 : u32 = u32(4) * count_1 + _S64;
    var i_3 : u32 = lo_0;
    var total_0 : u32 = u32(0);
    loop
    {
        if((i_3 < _S63))
        {
        }
        else
        {
            break;
        }
        var total_1 : u32 = total_0 + chosen_0[_S65 + u32(3) * i_3];
        i_3 = i_3 + u32(1);
        total_0 = total_1;
    }
    scanBlock_0(lane_2, total_0);
    if(lane_2 == u32(63))
    {
        atomicStore(&(draws_0[_S64 * u32(5) + u32(1)]), ranks_0[lane_2]);
    }
    var _S66 : u32 = ranks_0[lane_2] - total_0;
    i_3 = lo_0;
    var offset_0 : u32 = _S66;
    loop
    {
        if((i_3 < _S63))
        {
        }
        else
        {
            break;
        }
        var address_0 : u32 = _S65 + u32(3) * i_3;
        var size_0 : u32 = chosen_0[address_0];
        chosen_0[address_0] = offset_0;
        var offset_1 : u32 = offset_0 + size_0;
        i_3 = i_3 + u32(1);
        offset_0 = offset_1;
    }
    return;
}

@compute
@workgroup_size(64, 1, 1)
fn scatterFish(@builtin(global_invocation_id) id_6 : vec3<u32>)
{
    var count_2 : u32 = u32(swim_0.step_0.z);
    var _S67 : u32 = id_6.x;
    if((_S67 >= count_2))
    {
        return;
    }
    var rank_0 : u32 = chosen_0[u32(3) * count_2 + _S67];
    var level_2 : u32 = (chosen_0[u32(3) * count_2 + _S67] >> (u32(8)));
    if((level_2 >= u32(3)))
    {
        return;
    }
    chosen_0[level_2 * count_2 + chosen_0[u32(4) * count_2 + u32(3) * (_S67 / u32(64)) + level_2] + ((rank_0 & (u32(255))))] = _S67;
    return;
}

struct Pose_0
{
     p_7 : vec3<f32>,
     n_3 : vec3<f32>,
     up_0 : vec3<f32>,
     size_1 : f32,
};

fn swimming_0( i_4 : u32,  v_3 : vec3<f32>,  n_4 : vec3<f32>,  scale_0 : f32,  lead_0 : f32) -> Pose_0
{
    var _S68 : vec3<f32> = v_3;
    var f_5 : Fish_std430_0 = school_0[i_4];
    var size_2 : f32 = bodyLength_0(i_4) * scale_0;
    var _S69 : vec3<f32> = f_5.going_0.xyz;
    var z_1 : vec3<f32> = normalize(_S69);
    var x_4 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), z_1) + vec3<f32>(9.9999997473787516e-05f));
    var y_1 : vec3<f32> = cross(z_1, x_4);
    var _S70 : f32 = f_5.going_0.w;
    var _S71 : vec3<f32> = vec3<f32>(cos(_S70));
    var _S72 : vec3<f32> = vec3<f32>(sin(_S70));
    var right_0 : vec3<f32> = x_4 * _S71 + y_1 * _S72;
    var up_1 : vec3<f32> = y_1 * _S71 - x_4 * _S72;
    var _S73 : f32 = v_3.z;
    var tail_0 : f32 = saturate(0.55000001192092896f - _S73);
    var phase_0 : f32 = f_5.at_0.w + _S73 * 5.1999998092651367f;
    var _S74 : f32 = 0.054999999701976776f + 0.012000000104308128f * length(_S69);
    var reach_0 : f32 = _S74 * tail_0 * tail_0;
    var _S75 : f32 = sin(phase_0);
    var lean_0 : f32 = reach_0 * 5.1999998092651367f * cos(phase_0) - 2.0f * _S74 * tail_0 * _S75;
    _S68[i32(0)] = _S68[i32(0)] + reach_0 * _S75;
    var _S76 : vec3<f32> = normalize(n_4 - vec3<f32>(0.0f, 0.0f, n_4.x * lean_0));
    var o_1 : Pose_0;
    o_1.size_1 = size_2;
    o_1.p_7 = f_5.at_0.xyz + _S69 * vec3<f32>(lead_0) + vec3<f32>(size_2) * (right_0 * vec3<f32>(_S68.x) + up_1 * vec3<f32>(_S68.y) + z_1 * vec3<f32>(_S68.z));
    o_1.n_3 = right_0 * vec3<f32>(_S76.x) + up_1 * vec3<f32>(_S76.y) + z_1 * vec3<f32>(_S76.z);
    o_1.up_0 = up_1;
    return o_1;
}

struct Scale_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) p_8 : vec3<f32>,
    @location(1) n_5 : vec3<f32>,
    @location(2) skin_0 : vec4<f32>,
    @location(3) up_2 : vec3<f32>,
};

struct vertexInput_0
{
    @location(0) point_0 : vec4<f32>,
    @location(1) normal_0 : vec4<f32>,
};

@vertex
fn fishView( _S77 : vertexInput_0, @builtin(instance_index) k_0 : u32) -> Scale_0
{
    var i_5 : u32 = visible_0[u32(batch_0.x) + k_0];
    var o_2 : Pose_0 = swimming_0(i_5, _S77.point_0.xyz, _S77.normal_0.xyz, 1.0f, water_0.shoal_0.w);
    var s_0 : Scale_0;
    s_0.p_8 = o_2.p_7;
    s_0.n_5 = o_2.n_3;
    s_0.up_2 = o_2.up_0;
    s_0.skin_0 = vec4<f32>(_S77.point_0.z, _S77.point_0.y, o_2.size_1, f32((i_5 & (u32(1023)))) / 1023.0f);
    var _S78 : Transform_std140_0 = frame_0.camera_0;
    var _S79 : vec4<f32> = Transform_apply_0(&(_S78), vec4<f32>(o_2.p_7, 1.0f));
    s_0.clip_0 = _S79;
    return s_0;
}

struct vertexOutput_0
{
    @builtin(position) output_0 : vec4<f32>,
};

struct vertexInput_1
{
    @location(0) point_1 : vec4<f32>,
    @location(1) normal_1 : vec4<f32>,
};

@vertex
fn fishShadow( _S80 : vertexInput_1, @builtin(instance_index) k_1 : u32) -> vertexOutput_0
{
    var o_3 : Pose_0 = swimming_0(k_1 * u32(batch_0.z), _S80.point_1.xyz, _S80.normal_1.xyz, batch_0.y, water_0.shoal_0.w);
    var _S81 : Transform_std140_0 = frame_0.light_0;
    var _S82 : vec4<f32> = Transform_apply_0(&(_S81), vec4<f32>(o_3.p_7, 1.0f));
    var _S83 : vertexOutput_0 = vertexOutput_0( _S82 );
    return _S83;
}

fn visibility_0( p_9 : vec3<f32>,  n_6 : vec3<f32>) -> f32
{
    var _S84 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S85 : f32 = dot(n_6, frame_0.sun_0.xyz);
    var _S86 : bool;
    if(_S84)
    {
        _S86 = (_S85 < 0.0f);
    }
    else
    {
        _S86 = false;
    }
    var _S87 : vec3<f32>;
    if(_S86)
    {
        _S87 = - n_6;
    }
    else
    {
        _S87 = n_6;
    }
    var _S88 : Transform_std140_0 = frame_0.light_0;
    var _S89 : vec4<f32> = Transform_apply_0(&(_S88), vec4<f32>(p_9 + vec3<f32>(0.018999999389052391f) * _S87, 1.0f));
    var _S90 : vec2<f32> = _S89.xy;
    var _S91 : vec2<f32> = _S90 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S90)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S86 = true;
    }
    else
    {
        _S86 = ((_S89.z) <= 0.0f);
    }
    if(_S86)
    {
        _S86 = true;
    }
    else
    {
        _S86 = ((_S89.z) >= 1.0f);
    }
    if(_S86)
    {
        return 1.0f;
    }
    var _S92 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S84)
    {
        var _S93 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S94 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S87, _S93), - dot(_S87, _S94)) / vec2<f32>(dot(_S93, _S93), dot(_S94, _S94)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S85))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S92;
    }
    var _S95 : f32 = _S89.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S91), (_S95 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn sunAt_0( y_2 : f32) -> vec3<f32>
{
    return water_0.sunlight_0.xyz * exp(vec3<f32>(min(y_2 - water_0.attenuation_0.w, 0.0f)) * water_0.attenuation_0.xyz / vec3<f32>(frame_0.sun_0.y) * vec3<f32>(0.80000001192092896f));
}

fn causticLight_0( p_10 : vec3<f32>,  lod_0 : f32) -> vec3<f32>
{
    var _S96 : f32 = max(- p_10.y, 0.0f);
    var uv_0 : vec2<f32> = (p_10.xz + frame_0.sun_0.xz / vec2<f32>(frame_0.sun_0.y) * vec2<f32>(_S96)) / vec2<f32>(water_0.tiles_0.x);
    var slice_0 : f32;
    if((_S96 < 10.0f))
    {
        slice_0 = saturate((_S96 - 3.0f) / 7.0f);
    }
    else
    {
        slice_0 = 1.0f + saturate((_S96 - 10.0f) / 20.0f);
    }
    var a_2 : f32 = floor(slice_0);
    var _S97 : f32 = lod_0 + 2.5999999046325684f * saturate((_S96 - 14.0f) / 45.0f);
    var _S98 : vec3<f32> = vec3<f32>(uv_0, a_2);
    var _S99 : vec3<f32> = vec3<f32>(uv_0, min(a_2 + 1.0f, 2.0f));
    return mix(vec3<f32>(1.0f), mix((textureSampleLevel((caustics_0), (tiled_0), ((_S98)).xy, i32(((_S98)).z), (_S97))).xyz, (textureSampleLevel((caustics_0), (tiled_0), ((_S99)).xy, i32(((_S99)).z), (_S97))).xyz, vec3<f32>((slice_0 - a_2))), vec3<f32>((water_0.air_0.w * smoothstep(0.0f, 1.2000000476837158f, _S96))));
}

fn soften3_0( c_3 : vec3<f32>) -> vec3<f32>
{
    return mix(vec3<f32>(dot(c_3, vec3<f32>(0.3333333432674408f))), c_3, vec3<f32>(0.2199999988079071f));
}

fn submergedField_0( ray_0 : vec3<f32>) -> vec3<f32>
{
    var up_3 : f32 = 0.5f + 0.5f * ray_0.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_3 * up_3 * up_3)));
}

fn downwelling_0( y_3 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_3 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn waterRadiance_0( ray_1 : vec3<f32>,  y_4 : f32) -> vec3<f32>
{
    return submergedField_0(ray_1) * downwelling_0(y_4, water_0.attenuation_0) * (water_0.extinction_0.xyz / (water_0.extinction_0.xyz - vec3<f32>(0.89999997615814209f) * water_0.attenuation_0.xyz * vec3<f32>(ray_1.y))) * water_0.ambient_0.xyz;
}

fn lampLight_0( p_11 : vec3<f32>,  n_7 : vec3<f32>,  wrap_0 : f32) -> vec3<f32>
{
    var _S100 : vec3<f32> = vec3<f32>(0.0f);
    var i_6 : u32 = u32(0);
    var sum_1 : vec3<f32> = _S100;
    loop
    {
        if((i_6 < u32(water_0.focus_0.z)))
        {
        }
        else
        {
            break;
        }
        var d_1 : vec3<f32> = water_0.lamps_0.data_0[i_6].at_1.xyz - p_11;
        var _S101 : f32 = water_0.lamps_0.data_0[i_6].at_1.w;
        var r2_0 : f32 = dot(d_1, d_1) + _S101 * _S101;
        var r_2 : f32 = sqrt(r2_0);
        var sum_2 : vec3<f32> = sum_1 + water_0.lamps_0.data_0[i_6].glow_0.xyz * vec3<f32>((saturate((dot(n_7, d_1) / r_2 + wrap_0) / (1.0f + wrap_0)) / r2_0)) * exp(vec3<f32>(- r_2) * water_0.extinction_0.xyz);
        i_6 = i_6 + u32(1);
        sum_1 = sum_2;
    }
    return sum_1;
}

struct pixelOutput_0
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) p_12 : vec3<f32>,
    @location(1) n_8 : vec3<f32>,
    @location(2) skin_1 : vec4<f32>,
    @location(3) up_4 : vec3<f32>,
};

@fragment
fn silver( _S102 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var v_4 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S102.p_12);
    var n_9 : vec3<f32> = normalize(_S102.n_8);
    var n_10 : vec3<f32>;
    if(((dot(n_9, v_4)) < 0.0f))
    {
        n_10 = - n_9;
    }
    else
    {
        n_10 = n_9;
    }
    var _S103 : f32 = _S102.skin_1.y;
    var y_5 : f32 = _S103 / 0.11500000208616257f;
    var along_0 : f32 = _S102.skin_1.x;
    var detail_0 : f32 = saturate(1.0f - ((fwidth((along_0))) + 9.9999997473787516e-05f) * 26.0f);
    var _S104 : f32 = _S103 * 150.0f;
    var plate_0 : vec2<f32> = vec2<f32>(along_0 * 46.0f, _S104);
    plate_0[i32(0)] = plate_0[i32(0)] + 0.5f * floor(_S104) % 2.0f;
    var h_3 : vec3<f32> = hash3_0(u32(i32(floor(plate_0.x)) + i32(4096)) * u32(8192) + u32(i32(floor(plate_0.y)) + i32(4096)));
    var _S105 : vec3<f32> = vec3<f32>(detail_0);
    var n_11 : vec3<f32> = normalize(n_10 + (h_3 - vec3<f32>(0.5f)) * vec3<f32>(0.34000000357627869f, 0.23999999463558197f, 0.34000000357627869f) * _S105);
    var r_3 : vec3<f32> = reflect(- v_4, n_11);
    var sun_1 : vec3<f32> = frame_0.sun_0.xyz;
    var _S106 : f32 = _S102.p_12.y;
    var light_1 : vec3<f32> = sunAt_0(_S106) * soften3_0(causticLight_0(_S102.p_12, 1.0f)) * vec3<f32>(visibility_0(_S102.p_12, n_11));
    var mirror_0 : vec3<f32> = waterRadiance_0(normalize(r_3 + vec3<f32>(0.0f, 0.60000002384185791f, 0.0f)), _S106);
    var rs_0 : f32 = saturate(dot(r_3, sun_1));
    var _S107 : vec3<f32> = waterRadiance_0(n_11, _S106);
    var _S108 : f32 = saturate(dot(n_11, sun_1));
    var flank_0 : vec3<f32> = mix(vec3<f32>(0.93000000715255737f, 0.95999997854232788f, 0.93999999761581421f), vec3<f32>(1.0f, 0.86000001430511475f, 0.6600000262260437f), vec3<f32>((saturate(0.5f + 0.5f * sin(9.0f * saturate(dot(n_11, v_4)) + 4.0f * along_0 + _S102.skin_1.w * 5.0f)) * 0.34999999403953552f))) * (mirror_0 * vec3<f32>(1.1200000047683716f) + light_1 * vec3<f32>((1.1000000238418579f * pow(rs_0, 7.0f) + 7.0f * pow(rs_0, 60.0f))) * vec3<f32>(0.41999998688697815f)) + (_S107 * vec3<f32>(0.10000000149011612f) + light_1 * vec3<f32>(0.15999999642372131f) * vec3<f32>(_S108));
    var dorsal_0 : vec3<f32> = (vec3<f32>(0.019999999552965164f, 0.061999998986721039f, 0.070000000298023224f) + vec3<f32>(0.019999999552965164f, 0.05000000074505806f, 0.029999999329447746f) * vec3<f32>(h_3.x) * _S105) * (_S107 * vec3<f32>(1.5f) + light_1 * vec3<f32>((0.55000001192092896f * _S108 + 0.5f * pow(rs_0, 24.0f))));
    var eye_1 : f32 = length(vec2<f32>(along_0 - 0.4050000011920929f, _S103 - 0.012000000104308128f));
    var c_4 : vec3<f32> = mix(mix(flank_0, dorsal_0, vec3<f32>(smoothstep(0.25999999046325684f, 0.6600000262260437f, y_5 + 0.11999999731779099f * sin(along_0 * 37.0f) * detail_0))) * vec3<f32>((1.0f - 0.72000002861022949f * (smoothstep(0.02199999988079071f, 0.0099999997764825821f, length(vec2<f32>((fract(along_0 * 9.0f) - 0.5f) / 9.0f, _S103 - 0.02199999988079071f))) * step(-0.25f, along_0) * step(along_0, 0.27000001072883606f)) * detail_0)) * vec3<f32>((1.0f - 0.34999999403953552f * smoothstep(0.012000000104308128f, 0.0f, abs(along_0 - 0.31000000238418579f + 0.60000002384185791f * _S103 * _S103 * 30.0f)) * detail_0)), vec3<f32>(0.0040000001899898052f), vec3<f32>((smoothstep(0.016499999910593033f, 0.012500000186264515f, eye_1) * detail_0)));
    var _S109 : vec3<f32> = vec3<f32>(0.30000001192092896f);
    var _S110 : pixelOutput_0 = pixelOutput_0( vec4<f32>(mix(mix(c_4, c_4 * vec3<f32>(2.2000000476837158f) + mirror_0 * _S109, vec3<f32>((smoothstep(0.0040000001899898052f, 0.0f, abs(eye_1 - 0.018500000238418579f)) * detail_0 * 0.5f))), dorsal_0 * vec3<f32>(1.3999999761581421f) + flank_0 * vec3<f32>(0.11999999731779099f), vec3<f32>((smoothstep(-0.36000001430511475f, -0.41999998688697815f, along_0) * 0.75f))) + lampLight_0(_S102.p_12, n_11, 0.30000001192092896f) * _S109, - clip_1.w) );
    return _S110;
}
