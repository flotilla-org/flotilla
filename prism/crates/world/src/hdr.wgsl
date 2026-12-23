@binding(0) @group(1) var image_0 : texture_2d<f32>;

@binding(3) @group(1) var clamped_0 : sampler;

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
struct Settings_std140_0
{
    @align(16) exposure_0 : f32,
    @align(4) bloom_0 : f32,
    @align(8) vignette_0 : f32,
    @align(4) reserved_0 : f32,
};

@binding(2) @group(1) var<uniform> settings_0 : Settings_std140_0;
@binding(1) @group(1) var halo_0 : texture_2d<f32>;

struct ScreenPoint_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

@vertex
fn cover(@builtin(vertex_index) id_0 : u32) -> ScreenPoint_0
{
    var s_0 : ScreenPoint_0;
    var _S1 : vec2<f32> = vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    s_0.ndc_0 = _S1;
    s_0.clip_0 = vec4<f32>(_S1, 0.5f, 1.0f);
    return s_0;
}

fn texel_0( t_0 : texture_2d<f32>) -> vec2<f32>
{
    var w_1 : u32;
    var h_0 : u32;
    {var dim = textureDimensions((t_0));((w_1)) = dim.x;((h_0)) = dim.y;};
    return vec2<f32>(1.0f) / vec2<f32>(f32(w_1), f32(h_0));
}

fn tame_0( c_0 : vec3<f32>) -> vec3<f32>
{
    return c_0 / vec3<f32>((1.0f + max(c_0.x, max(c_0.y, c_0.z)) * 0.019999999552965164f));
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) ndc_1 : vec2<f32>,
};

@fragment
fn shrink( _S2 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var i_0 : i32;
    var _S3 : vec2<f32> = _S2.ndc_1 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S4 : vec2<f32> = texel_0(image_0);
    var _S5 : vec3<f32> = vec3<f32>(0.0f);
    var j_0 : i32 = i32(-1);
    var sum_0 : vec3<f32> = _S5;
    loop
    {
        if((j_0 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        i_0 = i32(-1);
        loop
        {
            if((i_0 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var _S6 : f32;
            if(i_0 == i32(0))
            {
                _S6 = 2.0f;
            }
            else
            {
                _S6 = 1.0f;
            }
            var _S7 : f32;
            if(j_0 == i32(0))
            {
                _S7 = 2.0f;
            }
            else
            {
                _S7 = 1.0f;
            }
            var sum_1 : vec3<f32> = sum_0 + vec3<f32>((_S6 * _S7 / 32.0f)) * tame_0((textureSampleLevel((image_0), (clamped_0), (_S3 + vec2<f32>(2.0f) * _S4 * vec2<f32>(f32(i_0), f32(j_0))), (0.0f))).xyz);
            i_0 = i_0 + i32(1);
            sum_0 = sum_1;
        }
        j_0 = j_0 + i32(1);
    }
    i_0 = i32(0);
    loop
    {
        if((i_0 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var sum_2 : vec3<f32> = sum_0 + vec3<f32>(0.125f) * tame_0((textureSampleLevel((image_0), (clamped_0), (_S3 + _S4 * vec2<f32>(f32((i_0 & (i32(1)))) * 2.0f - 1.0f, f32((i_0 >> (u32(1)))) * 2.0f - 1.0f)), (0.0f))).xyz);
        i_0 = i_0 + i32(1);
        sum_0 = sum_2;
    }
    var _S8 : pixelOutput_0 = pixelOutput_0( vec4<f32>(sum_0, 1.0f) );
    return _S8;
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
fn widen( _S9 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S10 : vec2<f32> = _S9.ndc_2 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S11 : vec2<f32> = texel_0(image_0);
    var _S12 : vec3<f32> = vec3<f32>(0.0f);
    var j_1 : i32 = i32(-1);
    var sum_3 : vec3<f32> = _S12;
    loop
    {
        if((j_1 <= i32(1)))
        {
        }
        else
        {
            break;
        }
        var i_1 : i32 = i32(-1);
        loop
        {
            if((i_1 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var _S13 : f32;
            if(i_1 == i32(0))
            {
                _S13 = 2.0f;
            }
            else
            {
                _S13 = 1.0f;
            }
            var _S14 : f32;
            if(j_1 == i32(0))
            {
                _S14 = 2.0f;
            }
            else
            {
                _S14 = 1.0f;
            }
            var sum_4 : vec3<f32> = sum_3 + vec3<f32>((_S13 * _S14 / 16.0f)) * (textureSampleLevel((image_0), (clamped_0), (_S10 + _S11 * vec2<f32>(f32(i_1), f32(j_1))), (0.0f))).xyz;
            i_1 = i_1 + i32(1);
            sum_3 = sum_4;
        }
        j_1 = j_1 + i32(1);
    }
    var _S15 : pixelOutput_1 = pixelOutput_1( vec4<f32>(sum_3, 1.0f) );
    return _S15;
}

fn perceived_0( c_1 : vec3<f32>) -> f32
{
    var y_1 : f32 = dot(c_1, vec3<f32>(0.30000001192092896f, 0.44999998807907104f, 0.25f)) * settings_0.exposure_0;
    return sqrt(y_1 / (1.0f + y_1));
}

fn smoothed_0( uv_0 : vec2<f32>,  mid_0 : vec3<f32>) -> vec3<f32>
{
    var d_0 : vec2<f32> = frame_0.motion_0.zw;
    var m_0 : f32 = perceived_0(mid_0);
    var a_0 : f32 = perceived_0((textureSampleLevel((image_0), (clamped_0), (uv_0 + d_0 * vec2<f32>(-0.5f, -0.5f)), (0.0f))).xyz);
    var b_0 : f32 = perceived_0((textureSampleLevel((image_0), (clamped_0), (uv_0 + d_0 * vec2<f32>(0.5f, -0.5f)), (0.0f))).xyz);
    var c_2 : f32 = perceived_0((textureSampleLevel((image_0), (clamped_0), (uv_0 + d_0 * vec2<f32>(-0.5f, 0.5f)), (0.0f))).xyz);
    var e_0 : f32 = perceived_0((textureSampleLevel((image_0), (clamped_0), (uv_0 + d_0 * vec2<f32>(0.5f, 0.5f)), (0.0f))).xyz);
    var _S16 : f32 = max(m_0, max(max(a_0, b_0), max(c_2, e_0)));
    var _S17 : f32 = min(m_0, min(min(a_0, b_0), min(c_2, e_0)));
    if(((_S16 - _S17) < (max(0.02199999988079071f, 0.090000003576278687f * _S16))))
    {
        return mid_0;
    }
    var along_0 : vec2<f32> = normalize(vec2<f32>(c_2 + e_0 - a_0 - b_0, a_0 + c_2 - b_0 - e_0) + vec2<f32>(9.99999997475242708e-07f));
    var _S18 : vec2<f32> = along_0 * d_0 * vec2<f32>(0.5f);
    var _S19 : vec3<f32> = vec3<f32>(0.5f);
    var near_0 : vec3<f32> = _S19 * ((textureSampleLevel((image_0), (clamped_0), (uv_0 + _S18), (0.0f))).xyz + (textureSampleLevel((image_0), (clamped_0), (uv_0 - _S18), (0.0f))).xyz);
    var _S20 : vec2<f32> = clamp(along_0 / vec2<f32>(max(min(abs(along_0.x), abs(along_0.y)) * 4.0f, 0.11999999731779099f)), vec2<f32>(-4.0f), vec2<f32>(4.0f)) * d_0;
    var wide_0 : vec3<f32> = _S19 * near_0 + vec3<f32>(0.25f) * ((textureSampleLevel((image_0), (clamped_0), (uv_0 + _S20), (0.0f))).xyz + (textureSampleLevel((image_0), (clamped_0), (uv_0 - _S20), (0.0f))).xyz);
    var w_2 : f32 = perceived_0(wide_0);
    var _S21 : bool;
    if((w_2 < _S17))
    {
        _S21 = true;
    }
    else
    {
        _S21 = (w_2 > _S16);
    }
    var _S22 : vec3<f32>;
    if(_S21)
    {
        _S22 = near_0;
    }
    else
    {
        _S22 = wide_0;
    }
    return _S22;
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn expose( _S23 : pixelInput_2, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_2
{
    var uv_1 : vec2<f32> = _S23.ndc_3 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S24 : vec3<i32> = vec3<i32>(vec2<i32>(clip_3.xy), i32(0));
    var _S25 : vec4<f32> = (textureLoad((image_0), ((_S24)).xy, ((_S24)).z));
    var c_3 : vec4<f32> = _S25;
    var _S26 : vec3<f32> = smoothed_0(uv_1, _S25.xyz);
    c_3.x = _S26.x;
    c_3.y = _S26.y;
    c_3.z = _S26.z;
    var q_0 : vec2<f32> = _S23.ndc_3 * vec2<f32>(1.0f, frame_0.motion_0.z / frame_0.motion_0.w * 1.0499999523162842f);
    var _S27 : f32 = 1.0f + 0.41999998688697815f * dot(q_0, q_0);
    var x_1 : vec3<f32> = mix(c_3.xyz, (textureSampleLevel((halo_0), (clamped_0), (uv_1), (0.0f))).xyz / vec3<f32>(7.0f), vec3<f32>(settings_0.bloom_0)) * vec3<f32>(settings_0.exposure_0) * vec3<f32>(mix(1.0f, 1.0f / (_S27 * _S27), settings_0.vignette_0));
    var _S28 : f32 = max(x_1.x, max(x_1.y, x_1.z));
    var _S29 : pixelOutput_2 = pixelOutput_2( vec4<f32>(mix(mix(x_1, vec3<f32>(dot(x_1, vec3<f32>(0.25f, 0.44999998807907104f, 0.30000001192092896f))), vec3<f32>(0.05000000074505806f)), vec3<f32>(_S28), vec3<f32>((0.62000000476837158f * smoothstep(0.34999999403953552f, 5.0f, _S28)))), c_3.w) );
    return _S29;
}
