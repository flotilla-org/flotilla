@binding(1) @group(2) var field_0 : texture_storage_2d<rgba16float, write>;

@binding(2) @group(2) var<uniform> tile_0 : vec4<f32>;
struct Wave_std430_0
{
    @align(16) k_0 : vec4<f32>,
};

@binding(0) @group(2) var<storage, read> waves_0 : array<Wave_std430_0>;

@binding(4) @group(2) var<uniform> plane_0 : vec4<f32>;
struct Lamp_std140_0
{
    @align(16) at_0 : vec4<f32>,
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
@binding(1) @group(1) var swell_0 : texture_2d<f32>;

@binding(5) @group(1) var tiled_0 : sampler;

@binding(2) @group(1) var ripple_0 : texture_2d<f32>;

@binding(3) @group(2) var sheet_0 : texture_storage_2d<rgba16float, write>;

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
@binding(4) @group(1) var heavens_0 : texture_2d<f32>;

@binding(6) @group(1) var clamped_0 : sampler;

@binding(3) @group(1) var caustics_0 : texture_2d_array<f32>;

@compute
@workgroup_size(8, 8, 1)
fn raise(@builtin(global_invocation_id) id_0 : vec3<u32>)
{
    var width_0 : u32;
    var height_0 : u32;
    {var dim = textureDimensions((field_0));((width_0)) = dim.x;((height_0)) = dim.y;};
    var _S1 : vec2<u32> = id_0.xy;
    var _S2 : vec2<f32> = (vec2<f32>(_S1) + vec2<f32>(0.5f)) / vec2<f32>(f32(width_0), f32(height_0)) * vec2<f32>(tile_0.x);
    var _S3 : vec3<f32> = vec3<f32>(0.0f);
    var first_0 : u32 = u32(tile_0.y);
    var _S4 : u32 = first_0 + u32(tile_0.z);
    var i_0 : u32 = first_0;
    var sum_0 : vec3<f32> = _S3;
    loop
    {
        if((i_0 < _S4))
        {
        }
        else
        {
            break;
        }
        var _S5 : Wave_std430_0 = waves_0[i_0];
        var _S6 : vec2<f32> = _S5.k_0.xy;
        var phase_0 : f32 = dot(_S6, _S2) - _S5.k_0.w;
        var sum_1 : vec3<f32> = sum_0 + vec3<f32>(_S5.k_0.z) * vec3<f32>(cos(phase_0), - _S6 * vec2<f32>(sin(phase_0)));
        i_0 = i_0 + u32(1);
        sum_0 = sum_1;
    }
    var _S7 : f32 = sum_0.x;
    var coarse_0 : f32 = round(_S7 * 64.0f) / 64.0f;
    textureStore((field_0), (_S1), (vec4<f32>(coarse_0, sum_0.yz, _S7 - coarse_0)));
    return;
}

struct Front_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) start_0 : vec2<f32>,
};

@vertex
fn refractFront(@builtin(vertex_index) id_1 : u32) -> Front_0
{
    var _S8 : vec4<f32> = plane_0;
    var cells_0 : u32 = u32(plane_0.z);
    var _S9 : u32 = cells_0 + u32(1);
    var _S10 : u32 = id_1 % _S9;
    var _S11 : u32 = id_1 / _S9;
    var uv_0 : vec2<f32> = vec2<f32>(vec2<u32>(_S10, _S11)) / vec2<f32>(f32(cells_0)) * vec2<f32>(1.1200000047683716f) - vec2<f32>(0.059999998658895493f);
    var q_0 : vec2<f32> = uv_0 * vec2<f32>(water_0.tiles_0.x);
    var a_0 : vec4<f32> = (textureSampleLevel((swell_0), (tiled_0), (uv_0), (0.0f)));
    var b_0 : vec4<f32> = (textureSampleLevel((ripple_0), (tiled_0), (q_0 / vec2<f32>(water_0.tiles_0.y)), (3.4000000953674316f)));
    var flat_0 : vec3<f32> = refract(- water_0.air_0.xyz, vec3<f32>(0.0f, 1.0f, 0.0f), 0.75018757581710815f);
    var ray_0 : vec3<f32> = refract(- water_0.air_0.xyz, normalize(vec3<f32>(- a_0.y - b_0.y, 1.0f, - a_0.z - b_0.z)), 1.0f / _S8.y);
    var hit_0 : vec2<f32> = q_0 + (ray_0.xz / vec2<f32>(- ray_0.y) - flat_0.xz / vec2<f32>(- flat_0.y)) * vec2<f32>(_S8.x);
    var f_0 : Front_0;
    f_0.start_0 = q_0;
    var at_1 : vec2<f32> = hit_0 / vec2<f32>(water_0.tiles_0.x);
    f_0.clip_0 = vec4<f32>(at_1.x * 2.0f - 1.0f, 1.0f - at_1.y * 2.0f, 0.5f, 1.0f);
    return f_0;
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) start_1 : vec2<f32>,
};

@fragment
fn focusFront( _S12 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var x_1 : vec2<f32> = dpdx(_S12.start_1);
    var y_1 : vec2<f32> = dpdy(_S12.start_1);
    var texel_0 : f32 = water_0.tiles_0.x / plane_0.w;
    var _S13 : pixelOutput_0 = pixelOutput_0( vec4<f32>(vec3<f32>(min(abs(x_1.x * y_1.y - x_1.y * y_1.x) / (texel_0 * texel_0), 24.0f)), 1.0f) );
    return _S13;
}

fn skyRay_0( uv_1 : vec2<f32>) -> vec3<f32>
{
    var e_0 : vec2<f32> = uv_1 * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    var _S14 : f32 = e_0.x;
    var _S15 : f32 = e_0.y;
    var p_0 : vec2<f32> = vec2<f32>(_S14 + _S15, _S14 - _S15) * vec2<f32>(0.5f);
    var _S16 : f32 = p_0.x;
    var _S17 : f32 = p_0.y;
    return normalize(vec3<f32>(_S16, 1.0f - abs(_S16) - abs(_S17), _S17));
}

fn lattice_0( q_1 : vec2<f32>) -> f32
{
    var _S18 : vec2<i32> = vec2<i32>(floor(q_1));
    var h_0 : vec4<u32> = (((vec4<u32>(vec4<i32>(_S18.x)) + vec4<u32>(u32(0), u32(1), u32(0), u32(1))) * vec4<u32>(u32(2654435769))) ^ (((vec4<u32>(vec4<i32>(_S18.y)) + vec4<u32>(u32(0), u32(0), u32(1), u32(1))) * vec4<u32>(u32(2246822507)))));
    var h_1 : vec4<u32> = ((h_0 ^ (((h_0 >> (vec4<u32>(u32(16)))))))) * vec4<u32>(u32(2146121005));
    var v_0 : vec4<f32> = vec4<f32>(((((h_1 ^ (((h_1 >> (vec4<u32>(u32(15)))))))) * vec4<u32>(u32(2221713035))) >> (vec4<u32>(u32(8))))) / vec4<f32>(1.6777216e+07f);
    var u_0 : vec2<f32> = fract(q_1);
    var u_1 : vec2<f32> = u_0 * u_0 * u_0 * (u_0 * (u_0 * vec2<f32>(6.0f) - vec2<f32>(15.0f)) + vec2<f32>(10.0f));
    var _S19 : f32 = u_1.x;
    return mix(mix(v_0.x, v_0.y, _S19), mix(v_0.z, v_0.w, _S19), u_1.y);
}

fn billows_0( q_2 : vec2<f32>,  octaves_0 : i32) -> f32
{
    var _S20 : vec2<f32> = q_2;
    var i_1 : i32 = i32(0);
    var weight_0 : f32 = 0.5f;
    var sum_2 : f32 = 0.0f;
    loop
    {
        if((i_1 < octaves_0))
        {
        }
        else
        {
            break;
        }
        var sum_3 : f32 = sum_2 + weight_0 * lattice_0(_S20);
        var _S21 : f32 = _S20.x;
        var _S22 : f32 = _S20.y;
        var _S23 : vec2<f32> = vec2<f32>(0.80000001192092896f * _S21 - 0.60000002384185791f * _S22, 0.60000002384185791f * _S21 + 0.80000001192092896f * _S22) * vec2<f32>(2.0699999332427979f) + vec2<f32>(17.299999237060547f);
        var weight_1 : f32 = weight_0 * 0.51999998092651367f;
        var _S24 : i32 = i_1 + i32(1);
        _S20 = _S23;
        i_1 = _S24;
        weight_0 = weight_1;
        sum_2 = sum_3;
    }
    return sum_2;
}

fn cloudDensity_0( p_1 : vec2<f32>) -> f32
{
    var _S25 : vec2<f32> = p_1 * vec2<f32>(0.69999998807907104f);
    return smoothstep(0.44999998807907104f, 0.77999997138977051f, billows_0(p_1 * vec2<f32>(0.62000000476837158f, 1.1499999761581421f) + vec2<f32>(1.8999999761581421f) * (vec2<f32>(billows_0(_S25 + vec2<f32>(3.0999999046325684f), i32(4)), billows_0(_S25 + vec2<f32>(41.700000762939453f), i32(4))) - vec2<f32>(0.5f)), i32(8)));
}

@compute
@workgroup_size(8, 8, 1)
fn evening(@builtin(global_invocation_id) id_2 : vec3<u32>)
{
    var width_1 : u32;
    var height_1 : u32;
    {var dim = textureDimensions((sheet_0));((width_1)) = dim.x;((height_1)) = dim.y;};
    var _S26 : vec2<u32> = id_2.xy;
    var r_0 : vec3<f32> = skyRay_0((vec2<f32>(_S26) + vec2<f32>(0.5f)) / vec2<f32>(f32(width_1), f32(height_1)));
    var sun_1 : vec3<f32> = water_0.air_0.xyz;
    var _S27 : vec2<f32> = r_0.xz;
    var _S28 : vec2<f32> = normalize(sun_1.xz);
    var toward_0 : f32 = 0.5f + 0.5f * dot(normalize(_S27 + vec2<f32>(9.9999997473787516e-06f)), _S28);
    var _S29 : f32 = r_0.y;
    var _S30 : f32 = - _S29;
    var low_0 : f32 = exp(_S30 * 5.1999998092651367f);
    var _S31 : vec3<f32> = vec3<f32>((toward_0 * toward_0));
    var _S32 : f32 = max(dot(r_0, sun_1), 0.0f);
    var sky_0 : vec3<f32> = mix(mix(vec3<f32>(0.052000001072883606f, 0.13500000536441803f, 0.33500000834465027f), mix(vec3<f32>(0.34000000357627869f, 0.27000001072883606f, 0.40000000596046448f), vec3<f32>(1.3200000524520874f, 0.60000002384185791f, 0.23499999940395355f), _S31), vec3<f32>(saturate(low_0 * 0.86000001430511475f))), mix(vec3<f32>(0.41999998688697815f, 0.33000001311302185f, 0.43999999761581421f), vec3<f32>(1.8999999761581421f, 1.0199999809265137f, 0.46000000834465027f), _S31), vec3<f32>((exp(_S30 * 19.0f) * 0.72000002861022949f))) + vec3<f32>(1.5f, 0.72000002861022949f, 0.25f) * vec3<f32>((0.34000000357627869f * pow(_S32, 7.0f) + 0.94999998807907104f * pow(_S32, 60.0f) + 2.5999999046325684f * pow(_S32, 700.0f)));
    var sky_1 : vec3<f32>;
    if((_S29 > 0.012000000104308128f))
    {
        var p_2 : vec2<f32> = _S27 / vec2<f32>((_S29 + 0.090000003576278687f)) * vec2<f32>(1.0499999523162842f) + vec2<f32>(3.7000000476837158f, 9.1999998092651367f);
        var d_0 : f32 = cloudDensity_0(p_2);
        var i_2 : i32 = i32(1);
        var shade_0 : f32 = 0.0f;
        loop
        {
            if((i_2 <= i32(4)))
            {
            }
            else
            {
                break;
            }
            var shade_1 : f32 = shade_0 + cloudDensity_0(p_2 + _S28 * vec2<f32>((0.10999999940395355f * f32(i_2))));
            i_2 = i_2 + i32(1);
            shade_0 = shade_1;
        }
        var _S33 : vec3<f32> = vec3<f32>((exp(-0.94999998807907104f * shade_0) * (0.55000001192092896f + 0.44999998807907104f * toward_0)));
        var veil_0 : f32 = d_0 * 0.93000000715255737f * smoothstep(0.012000000104308128f, 0.10000000149011612f, _S29);
        var c_0 : vec2<f32> = _S27 / vec2<f32>((_S29 + 0.30000001192092896f)) * vec2<f32>(1.3999999761581421f, 4.5999999046325684f);
        sky_1 = mix(sky_0, mix(vec3<f32>(0.13500000536441803f, 0.125f, 0.20999999344348907f), vec3<f32>(0.37999999523162842f, 0.23999999463558197f, 0.27000001072883606f), vec3<f32>(low_0)) + vec3<f32>(2.3499999046325684f, 1.0199999809265137f, 0.41999998688697815f) * _S33 + vec3<f32>(2.9000000953674316f, 1.6000000238418579f, 0.75f) * vec3<f32>(pow(_S32, 14.0f)) * vec3<f32>((1.0f - 0.80000001192092896f * d_0)) * _S33, vec3<f32>(veil_0)) + vec3<f32>(0.55000001192092896f, 0.33000001311302185f, 0.27000001072883606f) * vec3<f32>(smoothstep(0.5f, 0.86000001430511475f, billows_0(c_0 + vec2<f32>((2.0f * billows_0(c_0 * vec2<f32>(0.40000000596046448f), i32(3)))), i32(6)))) * vec3<f32>(0.41999998688697815f) * vec3<f32>((1.0f - veil_0)) * vec3<f32>(smoothstep(0.05000000074505806f, 0.40000000596046448f, _S29));
    }
    else
    {
        sky_1 = sky_0;
    }
    textureStore((sheet_0), (_S26), (vec4<f32>(sky_1, 1.0f)));
    return;
}

fn clearDepth_0() -> f32
{
    return step(0.0f, - frame_0.inverseCamera_0.z_0.w);
}

struct ScreenPoint_0
{
    @builtin(position) clip_2 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn fullscreen_0( id_3 : u32,  z_1 : f32) -> ScreenPoint_0
{
    var s_0 : ScreenPoint_0;
    var _S34 : vec2<f32> = vec2<f32>(f32((((id_3 << (u32(1)))) & (u32(2)))), f32((id_3 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_0.ndc_0 = _S34;
    s_0.clip_2 = vec4<f32>(_S34, z_1, 1.0f);
    return s_0;
}

@vertex
fn skyScreen(@builtin(vertex_index) id_4 : u32) -> ScreenPoint_0
{
    return fullscreen_0(id_4, max(9.9999997473787516e-06f, 0.99998998641967773f * clearDepth_0()));
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_3 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_3.x) + (*this_0).y_0 * vec4<f32>(p_3.y) + (*this_0).z_0 * vec4<f32>(p_3.z) + (*this_0).w_0 * vec4<f32>(p_3.w);
}

fn viewRay_0( ndc_1 : vec2<f32>) -> vec3<f32>
{
    var _S35 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S36 : vec4<f32> = Transform_apply_0(&(_S35), vec4<f32>(ndc_1, 0.5f, 1.0f));
    return normalize(_S36.xyz - frame_0.eye_0.xyz * vec3<f32>(_S36.w));
}

fn skyUV_0( r_1 : vec3<f32>) -> vec2<f32>
{
    var _S37 : f32 = r_1.x;
    var _S38 : f32 = r_1.z;
    var p_4 : vec2<f32> = vec2<f32>(_S37, _S38) / vec2<f32>((abs(_S37) + max(abs(r_1.y), 0.00050000002374872565f) + abs(_S38)));
    var _S39 : f32 = p_4.x;
    var _S40 : f32 = p_4.y;
    var _S41 : vec2<f32> = vec2<f32>(0.5f);
    return vec2<f32>(_S39 + _S40, _S39 - _S40) * _S41 + _S41;
}

fn airRadiance_0( r_2 : vec3<f32>,  lod_0 : f32) -> vec3<f32>
{
    return (textureSampleLevel((heavens_0), (clamped_0), (skyUV_0(r_2)), (lod_0))).xyz;
}

fn sunDisc_0( r_3 : vec3<f32>,  softness_0 : f32) -> vec3<f32>
{
    var a_1 : f32 = 5.999999848427251e-05f + softness_0;
    return vec3<f32>(1.0f, 0.69999998807907104f, 0.40000000596046448f) * vec3<f32>((0.00419999985024333f / a_1)) * vec3<f32>(exp(- (1.0f - dot(r_3, water_0.air_0.xyz)) / a_1));
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn openSky( _S42 : pixelInput_1, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_1
{
    var r_4 : vec3<f32> = viewRay_0(_S42.ndc_2);
    var _S43 : pixelOutput_1 = pixelOutput_1( vec4<f32>(airRadiance_0(r_4, 0.0f) + min(sunDisc_0(r_4, 1.9999999494757503e-05f), vec3<f32>(55.0f)), 0.0f) );
    return _S43;
}

fn cameraForward_0() -> vec3<f32>
{
    return normalize(vec3<f32>(frame_0.camera_0.x_0.w, frame_0.camera_0.y_0.w, frame_0.camera_0.z_0.w));
}

fn meshLevels_0( r_5 : f32) -> vec2<f32>
{
    return max(vec2<f32>(0.0f), log2(vec2<f32>((max(r_5 * max(0.016362462192773819f, 0.037700001150369644f), 9.9999997473787516e-05f) * 512.0f)) / water_0.tiles_0.xy));
}

fn crest_0( t_0 : texture_2d<f32>,  uv_2 : vec2<f32>,  lod_1 : f32) -> f32
{
    const parts_0 : vec4<f32> = vec4<f32>(1.0f, 0.0f, 0.0f, 1.0f);
    var plain_0 : f32 = dot((textureSampleLevel((t_0), (tiled_0), (uv_2), (lod_1))), parts_0);
    if((lod_1 >= 1.0f))
    {
        return plain_0;
    }
    var width_2 : u32;
    var height_2 : u32;
    {var dim = textureDimensions((t_0));((width_2)) = dim.x;((height_2)) = dim.y;};
    var _S44 : vec2<f32> = vec2<f32>(f32(width_2));
    var _S45 : vec2<f32> = vec2<f32>(0.5f);
    var x_2 : vec2<f32> = uv_2 * _S44 - _S45;
    var f_1 : vec2<f32> = fract(x_2);
    var x_3 : vec2<f32> = x_2 - f_1;
    var _S46 : vec2<f32> = vec2<f32>(1.0f);
    var g_0 : vec2<f32> = _S46 - f_1;
    var _S47 : vec2<f32> = vec2<f32>(6.0f);
    var a_2 : vec2<f32> = g_0 * g_0 * g_0 / _S47;
    var b_1 : vec2<f32> = (vec2<f32>(4.0f) - vec2<f32>(3.0f) * f_1 * f_1 * (vec2<f32>(2.0f) - f_1)) / _S47;
    var d_1 : vec2<f32> = f_1 * f_1 * f_1 / _S47;
    var l_0 : vec2<f32> = a_2 + b_1;
    var r_6 : vec2<f32> = _S46 - a_2 - b_1 - d_1 + d_1;
    var lo_0 : vec2<f32> = (x_3 - _S45 + b_1 / l_0) / _S44;
    var hi_0 : vec2<f32> = (x_3 + vec2<f32>(1.5f) + d_1 / r_6) / _S44;
    var _S48 : f32 = l_0.x;
    var _S49 : f32 = r_6.x;
    return mix(l_0.y * (_S48 * dot((textureSampleLevel((t_0), (tiled_0), (lo_0), (0.0f))), parts_0) + _S49 * dot((textureSampleLevel((t_0), (tiled_0), (vec2<f32>(hi_0.x, lo_0.y)), (0.0f))), parts_0)) + r_6.y * (_S48 * dot((textureSampleLevel((t_0), (tiled_0), (vec2<f32>(lo_0.x, hi_0.y)), (0.0f))), parts_0) + _S49 * dot((textureSampleLevel((t_0), (tiled_0), (hi_0), (0.0f))), parts_0)), plain_0, saturate(lod_1));
}

fn waveHeight_0( q_3 : vec2<f32>,  lod_2 : vec2<f32>) -> f32
{
    return crest_0(swell_0, q_3 / vec2<f32>(water_0.tiles_0.x), lod_2.x) + crest_0(ripple_0, q_3 / vec2<f32>(water_0.tiles_0.y), lod_2.y);
}

struct Sea_0
{
    @builtin(position) clip_4 : vec4<f32>,
    @location(0) p_5 : vec3<f32>,
    @location(1) q_4 : vec2<f32>,
};

@vertex
fn sea(@builtin(vertex_index) id_5 : u32) -> Sea_0
{
    var ring_0 : u32 = id_5 / u32(385);
    var spoke_0 : u32 = id_5 % u32(385);
    var r_7 : f32;
    if(ring_0 == u32(0))
    {
        r_7 = 0.0f;
    }
    else
    {
        r_7 = 0.029999999329447746f * pow(5800.0f, f32(ring_0) / 230.0f);
    }
    var u_2 : f32 = f32(spoke_0) / 384.0f * 2.0f - 1.0f;
    var ahead_0 : vec3<f32> = cameraForward_0();
    var a_3 : f32 = atan2(ahead_0.z, ahead_0.x) + 3.1415927410125732f * u_2 * (0.30000001192092896f + 0.69999998807907104f * u_2 * u_2 * u_2 * u_2);
    var q_5 : vec2<f32> = frame_0.eye_0.xz + vec2<f32>(r_7) * vec2<f32>(cos(a_3), sin(a_3));
    var s_1 : Sea_0;
    var _S50 : vec3<f32> = vec3<f32>(q_5.x, waveHeight_0(q_5, meshLevels_0(r_7)), q_5.y);
    s_1.p_5 = _S50;
    s_1.q_4 = q_5;
    var _S51 : Transform_std140_0 = frame_0.camera_0;
    var _S52 : vec4<f32> = Transform_apply_0(&(_S51), vec4<f32>(_S50, 1.0f));
    s_1.clip_4 = _S52;
    return s_1;
}

fn submergedField_0( ray_1 : vec3<f32>) -> vec3<f32>
{
    var up_0 : f32 = 0.5f + 0.5f * ray_1.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_0 * up_0 * up_0)));
}

fn downwelling_0( y_2 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_2 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn waterRadiance_0( ray_2 : vec3<f32>,  y_3 : f32) -> vec3<f32>
{
    return submergedField_0(ray_2) * downwelling_0(y_3, water_0.attenuation_0) * (water_0.extinction_0.xyz / (water_0.extinction_0.xyz - vec3<f32>(0.89999997615814209f) * water_0.attenuation_0.xyz * vec3<f32>(ray_2.y))) * water_0.ambient_0.xyz;
}

fn causticLight_0( p_6 : vec3<f32>,  lod_3 : f32) -> vec3<f32>
{
    var _S53 : f32 = max(- p_6.y, 0.0f);
    var uv_3 : vec2<f32> = (p_6.xz + frame_0.sun_0.xz / vec2<f32>(frame_0.sun_0.y) * vec2<f32>(_S53)) / vec2<f32>(water_0.tiles_0.x);
    var slice_0 : f32;
    if((_S53 < 10.0f))
    {
        slice_0 = saturate((_S53 - 3.0f) / 7.0f);
    }
    else
    {
        slice_0 = 1.0f + saturate((_S53 - 10.0f) / 20.0f);
    }
    var a_4 : f32 = floor(slice_0);
    var _S54 : f32 = lod_3 + 2.5999999046325684f * saturate((_S53 - 14.0f) / 45.0f);
    var _S55 : vec3<f32> = vec3<f32>(uv_3, a_4);
    var _S56 : vec3<f32> = vec3<f32>(uv_3, min(a_4 + 1.0f, 2.0f));
    return mix(vec3<f32>(1.0f), mix((textureSampleLevel((caustics_0), (tiled_0), ((_S55)).xy, i32(((_S55)).z), (_S54))).xyz, (textureSampleLevel((caustics_0), (tiled_0), ((_S56)).xy, i32(((_S56)).z), (_S54))).xyz, vec3<f32>((slice_0 - a_4))), vec3<f32>((water_0.air_0.w * smoothstep(0.0f, 1.2000000476837158f, _S53))));
}

struct Cut_0
{
    @location(0) color_0 : vec4<f32>,
    @builtin(sample_mask) samples_0 : u32,
};

struct pixelInput_2
{
    @location(0) p_7 : vec3<f32>,
    @location(1) q_6 : vec2<f32>,
};

@fragment
fn meniscus( _S57 : pixelInput_2, @builtin(front_facing) front_0 : bool, @builtin(position) clip_5 : vec4<f32>) -> Cut_0
{
    var u_3 : vec2<f32> = _S57.q_6 / vec2<f32>(water_0.tiles_0.x);
    var v_1 : vec2<f32> = _S57.q_6 / vec2<f32>(water_0.tiles_0.y);
    var a_5 : vec4<f32> = (textureSample((swell_0), (tiled_0), (u_3)));
    var b_2 : vec4<f32> = (textureSample((ripple_0), (tiled_0), (v_1)));
    var lost_0 : f32 = 0.008500000461935997f * smoothstep(0.0f, 7.0f, log2(max(length(dpdx(v_1)), length(dpdy(v_1))) * 512.0f + 9.9999997473787516e-05f));
    var n_0 : vec3<f32> = normalize(vec3<f32>(- a_5.y - b_2.y, 1.0f, - a_5.z - b_2.z));
    var delta_0 : vec3<f32> = frame_0.eye_0.xyz - _S57.p_7;
    var range_0 : f32 = length(delta_0);
    var cut_0 : f32 = saturate((range_0 - 0.10999999940395355f) / ((fwidth((range_0))) + 9.99999997475242708e-07f) + 0.5f);
    var o_0 : Cut_0;
    o_0.samples_0 = ((u32(1) << (u32(round(cut_0 * 4.0f))))) - u32(1);
    if((cut_0 <= 0.125f))
    {
        discard;
    }
    var v3_0 : vec3<f32> = delta_0 / vec3<f32>(range_0);
    var invw_0 : f32 = - clip_5.w;
    var mesh_0 : vec2<f32> = meshLevels_0(length(_S57.q_6 - frame_0.eye_0.xz));
    var ma_0 : vec4<f32> = (textureSampleLevel((swell_0), (tiled_0), (u_3), (mesh_0.x)));
    var mb_0 : vec4<f32> = (textureSampleLevel((ripple_0), (tiled_0), (v_1), (mesh_0.y)));
    var _S58 : bool;
    if(((dot(vec3<f32>(- ma_0.y - mb_0.y, 1.0f, - ma_0.z - mb_0.z), delta_0)) > 0.0f))
    {
        _S58 = !front_0;
    }
    else
    {
        _S58 = false;
    }
    var n_1 : vec3<f32>;
    if(_S58)
    {
        var _S59 : f32 = dot(n_0, v3_0);
        if((_S59 < 0.019999999552965164f))
        {
            n_1 = normalize(n_0 + v3_0 * vec3<f32>((0.019999999552965164f - _S59)));
        }
        else
        {
            n_1 = n_0;
        }
        var _S60 : vec3<f32> = - v3_0;
        var _S61 : vec3<f32> = reflect(_S60, n_1);
        var r_8 : vec3<f32> = _S61;
        r_8[i32(1)] = abs(_S61.y);
        o_0.color_0 = vec4<f32>(mix(airRadiance_0(normalize(vec3<f32>(- v3_0.x, 0.012000000104308128f, - v3_0.z)), 2.0f), mix(submergedField_0(refract(_S60, n_1, 0.75f)) * vec3<f32>(0.30000001192092896f, 0.41999998688697815f, 0.43999999761581421f) + vec3<f32>(0.05000000074505806f, 0.36000001430511475f, 0.30000001192092896f) * vec3<f32>(pow(saturate(dot(_S60, normalize(water_0.air_0.xyz + vec3<f32>(0.0f, 0.10000000149011612f, 0.0f)))), 3.0f)) * vec3<f32>(saturate(0.25f + 2.5999999046325684f * _S57.p_7.y + 0.60000002384185791f * length(n_1.xz))) * vec3<f32>(0.89999997615814209f), airRadiance_0(r_8, sqrt(lost_0) * 26.0f) + min(sunDisc_0(r_8, 0.00039999998989515007f + lost_0), vec3<f32>(40.0f)), vec3<f32>((0.019999999552965164f + 0.98000001907348633f * pow(1.0f - saturate(dot(n_1, v3_0)), 5.0f)))), vec3<f32>(exp(- range_0 * range_0 * 5.5000000429572538e-05f))), invw_0);
        return o_0;
    }
    var up_1 : vec3<f32> = - v3_0;
    var _S62 : f32 = dot(up_1, n_0);
    if((_S62 < 0.0099999997764825821f))
    {
        n_1 = normalize(n_0 + up_1 * vec3<f32>((0.0099999997764825821f - _S62)));
    }
    else
    {
        n_1 = n_0;
    }
    var cosine_0 : f32 = dot(up_1, n_1);
    var k_1 : f32 = 1.0f - 1.7768888473510742f * (1.0f - cosine_0 * cosine_0);
    var r_9 : vec3<f32> = reflect(up_1, - n_1);
    var c_1 : vec3<f32> = waterRadiance_0(normalize(vec3<f32>(r_9.x, - abs(r_9.y), r_9.z)), _S57.p_7.y) * vec3<f32>(1.1499999761581421f) * (vec3<f32>(0.75f) + vec3<f32>(0.25f) * causticLight_0(_S57.p_7 - vec3<f32>(0.0f, 5.0f, 0.0f), 1.5f));
    var edge_0 : f32 = (fwidth((k_1))) + 9.9999997473787516e-05f + lost_0 * 2.0f;
    var window_0 : f32 = smoothstep(- edge_0, edge_0, k_1);
    var c_2 : vec3<f32>;
    if((window_0 > 0.0f))
    {
        var ct_0 : f32 = sqrt(max(k_1, 0.0f));
        var _S63 : f32 = 1.3329999446868896f * cosine_0;
        var _S64 : vec3<f32> = normalize(vec3<f32>(1.3329999446868896f) * up_1 + vec3<f32>((ct_0 - _S63)) * n_1);
        var t_1 : vec3<f32> = _S64;
        var rs_0 : f32 = (_S63 - ct_0) / (_S63 + ct_0);
        var _S65 : f32 = 1.3329999446868896f * ct_0;
        var rp_0 : f32 = (cosine_0 - _S65) / (cosine_0 + _S65);
        var f_2 : f32 = saturate(0.5f * (rs_0 * rs_0 + rp_0 * rp_0));
        t_1[i32(1)] = max(_S64.y, 0.0040000001899898052f);
        c_2 = mix(c_1, airRadiance_0(t_1, sqrt(lost_0) * 18.0f) * vec3<f32>(1.25f) + min(sunDisc_0(normalize(t_1), 0.00044999999227002263f + lost_0 * 0.60000002384185791f), vec3<f32>(90.0f)), vec3<f32>((window_0 * (1.0f - f_2))));
    }
    else
    {
        c_2 = c_1;
    }
    o_0.color_0 = vec4<f32>(c_2, invw_0);
    return o_0;
}
