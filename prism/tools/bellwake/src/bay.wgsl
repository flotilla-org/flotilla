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
struct Weather_std140_0
{
    @align(16) boat_0 : vec4<f32>,
    @align(16) clock_0 : vec4<f32>,
};

@binding(0) @group(1) var<uniform> scene_0 : Weather_std140_0;
@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

@binding(0) @group(2) var plate_0 : texture_2d<f32>;

@binding(1) @group(2) var glow_0 : texture_2d<f32>;

@binding(2) @group(2) var linearClamp_0 : sampler;

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

struct Surface_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) p_1 : vec3<f32>,
    @interpolate(flat) @location(1) key_0 : vec2<u32>,
};

fn Surface_x24init_0( clip_1 : vec4<f32>,  p_2 : vec3<f32>,  key_1 : vec2<u32>) -> Surface_0
{
    var _S1 : Surface_0;
    _S1.clip_0 = clip_1;
    _S1.p_1 = p_2;
    _S1.key_0 = key_1;
    return _S1;
}

struct vertexInput_0
{
    @location(0) p_3 : vec3<f32>,
    @interpolate(flat) @location(1) colour_0 : u32,
};

@vertex
fn place( _S2 : vertexInput_0, @builtin(instance_index) instance_0 : u32) -> Surface_0
{
    var _S3 : vec3<f32> = _S2.p_3 * vec3<f32>(1.0f, 1.0f, -1.0f);
    var q_0 : vec3<f32> = _S3;
    if(instance_0 == u32(1))
    {
        q_0[i32(1)] = - q_0.y;
    }
    var _S4 : Transform_std140_0 = frame_0.camera_0;
    var _S5 : vec4<f32> = Transform_apply_0(&(_S4), vec4<f32>(q_0, 1.0f));
    return Surface_x24init_0(_S5, _S3, vec2<u32>(_S2.colour_0, instance_0));
}

struct vertexOutput_0
{
    @builtin(position) output_0 : vec4<f32>,
};

struct vertexInput_1
{
    @location(0) p_4 : vec3<f32>,
    @interpolate(flat) @location(1) colour_1 : u32,
};

@vertex
fn castSun( _S6 : vertexInput_1) -> vertexOutput_0
{
    var _S7 : Transform_std140_0 = frame_0.light_0;
    var _S8 : vec4<f32> = Transform_apply_0(&(_S7), vec4<f32>(_S6.p_4 * vec3<f32>(1.0f, 1.0f, -1.0f), 1.0f));
    var _S9 : vertexOutput_0 = vertexOutput_0( _S8 );
    return _S9;
}

fn pigment_0( word_0 : u32) -> vec3<f32>
{
    var _S10 : vec3<f32> = vec3<f32>(f32((((word_0 >> (u32(16)))) & (u32(255)))), f32((((word_0 >> (u32(8)))) & (u32(255)))), f32((word_0 & (u32(255))))) / vec3<f32>(255.0f);
    return _S10 * _S10;
}

fn visibility_0( p_5 : vec3<f32>,  n_0 : vec3<f32>) -> f32
{
    var _S11 : Transform_std140_0 = frame_0.light_0;
    var _S12 : vec4<f32> = Transform_apply_0(&(_S11), vec4<f32>(p_5 + vec3<f32>(0.018999999389052391f) * n_0, 1.0f));
    var _S13 : vec2<f32> = _S12.xy;
    var _S14 : vec2<f32> = _S13 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S15 : bool;
    if((any((((abs(_S13)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S15 = true;
    }
    else
    {
        _S15 = ((_S12.z) <= 0.0f);
    }
    if(_S15)
    {
        _S15 = true;
    }
    else
    {
        _S15 = ((_S12.z) >= 1.0f);
    }
    if(_S15)
    {
        return 1.0f;
    }
    var _S16 : f32 = _S12.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S14), (_S16), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn horizon_0() -> vec3<f32>
{
    return mix(vec3<f32>(1.0f, 0.5899999737739563f, 0.39500001072883606f), vec3<f32>(0.20100000500679016f, 0.068000003695487976f, 0.19900000095367432f), vec3<f32>(scene_0.boat_0.w));
}

struct pixelOutput_0
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) p_6 : vec3<f32>,
    @interpolate(flat) @location(1) key_2 : vec2<u32>,
};

@fragment
fn gouache( _S17 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S18 : f32 = scene_0.boat_0.w;
    var _S19 : u32 = _S17.key_2.x;
    var _S20 : u32 = (((_S19 >> (u32(24)))) & (u32(127)));
    var _S21 : bool = (_S17.key_2.y) == u32(1);
    var eye_1 : vec3<f32> = frame_0.eye_0.xyz;
    if(_S21)
    {
        eye_1[i32(1)] = - eye_1.y;
    }
    var _S22 : f32 = length(eye_1 - _S17.p_6);
    var _S23 : vec3<f32> = (eye_1 - _S17.p_6) / vec3<f32>(max(_S22, 0.0010000000474974513f));
    var normal_0 : vec3<f32> = normalize(cross(dpdx(_S17.p_6), dpdy(_S17.p_6)) + vec3<f32>(9.99999993922529029e-09f, 0.0f, 0.0f));
    var _S24 : f32;
    if(((dot(normal_0, _S23)) < 0.0f))
    {
        _S24 = -1.0f;
    }
    else
    {
        _S24 = 1.0f;
    }
    var normal_1 : vec3<f32> = normal_0 * vec3<f32>(_S24);
    var _S25 : vec3<f32> = pigment_0(_S19);
    var _S26 : vec3<f32> = scene_0.boat_0.xyz - frame_0.eye_0.xyz;
    var _S27 : f32 = dot(_S17.p_6 - frame_0.eye_0.xyz, _S26) / dot(_S26, _S26);
    var _S28 : f32 = _S17.p_6.y;
    var _S29 : bool;
    if((_S28 < 0.0f))
    {
        _S29 = true;
    }
    else
    {
        if((_S19 < u32(2147483648)))
        {
            _S29 = _S20 != u32(6);
        }
        else
        {
            _S29 = false;
        }
        if(_S29)
        {
            _S29 = (_S27 < 0.74000000953674316f);
        }
        else
        {
            _S29 = false;
        }
        if(_S29)
        {
            _S29 = ((length(_S17.p_6.xz - frame_0.eye_0.xz)) < 6.0999999046325684f);
        }
        else
        {
            _S29 = false;
        }
        if(_S29)
        {
            _S29 = (_S28 > 0.38999998569488525f);
        }
        else
        {
            _S29 = false;
        }
        if(_S29)
        {
            _S29 = _S20 != u32(4);
        }
        else
        {
            _S29 = false;
        }
    }
    if(_S29)
    {
        discard;
    }
    var _S30 : f32 = dot(normal_1, frame_0.sun_0.xyz);
    var _S31 : f32 = 0.15000000596046448f + 0.85000002384185791f * saturate(0.55000001192092896f + _S30 * 0.6600000262260437f) * (0.33000001311302185f + 0.67000001668930054f * visibility_0(_S17.p_6, normal_1));
    var _S32 : vec3<f32> = vec3<f32>(_S31);
    var c_0 : vec3<f32> = _S25 * mix(vec3<f32>(0.40999999642372131f, 0.41999998688697815f, 0.75999999046325684f), vec3<f32>(1.2400000095367432f, 1.0449999570846558f, 0.86000001430511475f), _S32) * vec3<f32>((0.2800000011920929f + 0.77999997138977051f * _S31)) + vec3<f32>(0.026000000536441803f, 0.013000000268220901f, 0.041000001132488251f) * vec3<f32>((1.0f - _S31));
    var _S33 : vec3<f32> = vec3<f32>(1.0f);
    var _S34 : bool = _S20 == u32(6);
    var c_1 : vec3<f32>;
    if(_S34)
    {
        c_1 = vec3<f32>(0.81999999284744263f, 0.72000002861022949f, 0.86000001430511475f);
    }
    else
    {
        c_1 = vec3<f32>(0.164000004529953f, 0.2199999988079071f, 0.56000000238418579f);
    }
    var _S35 : vec3<f32> = vec3<f32>(_S18);
    var c_2 : vec3<f32> = c_0 * mix(_S33, c_1, _S35);
    if(_S34)
    {
        c_1 = c_2 + (_S25 * vec3<f32>(0.34000000357627869f, 0.25999999046325684f, 0.25f) + vec3<f32>(0.016000000759959221f, 0.0060000000521540642f, 0.0040000001899898052f));
    }
    else
    {
        c_1 = c_2;
    }
    var c_3 : vec3<f32> = c_1 + vec3<f32>((pow(1.0f - saturate(dot(normal_1, _S23)), 3.0f) * saturate(_S30 + 0.23000000417232513f))) * mix(vec3<f32>(0.44999998807907104f, 0.33000001311302185f, 0.15000000596046448f), vec3<f32>(0.10999999940395355f, 0.20999999344348907f, 0.34000000357627869f), _S35);
    if(_S20 == u32(1))
    {
        c_1 = _S25 * vec3<f32>((0.77999997138977051f + _S18 * 2.5999999046325684f));
    }
    else
    {
        c_1 = c_3;
    }
    if(_S20 == u32(2))
    {
        c_1 = _S25 * vec3<f32>((1.5399999618530273f + _S18 * 1.1000000238418579f));
    }
    if(_S20 == u32(3))
    {
        var _S36 : vec3<f32> = vec3<f32>((0.15000000596046448f + 0.72000002861022949f * saturate(0.64999997615814209f + dot(normal_1, vec3<f32>(-0.25f, 0.82999998331069946f, 0.49000000953674316f)) * 0.85000002384185791f)));
        c_1 = mix(mix(vec3<f32>(0.9100000262260437f, 0.35499998927116394f, 0.29499998688697815f), vec3<f32>(1.1200000047683716f, 0.88999998569488525f, 0.64999997615814209f), _S36), mix(vec3<f32>(0.061999998986721039f, 0.048000000417232513f, 0.1679999977350235f), vec3<f32>(0.18899999558925629f, 0.096000000834465027f, 0.22800000011920929f), _S36), _S35);
    }
    else
    {
        if(_S20 == u32(5))
        {
            c_1 = mix(mix(_S25 * vec3<f32>((0.49000000953674316f + 0.38999998569488525f * _S31)), vec3<f32>(0.008999999612569809f, 0.010999999940395355f, 0.074000000953674316f) + _S25 * vec3<f32>(0.14000000059604645f) * _S32, _S35), horizon_0(), vec3<f32>((0.18000000715255737f + 0.44999998807907104f * exp(- _S28 * 0.082999996840953827f))));
        }
        else
        {
            c_1 = mix(c_1, horizon_0(), vec3<f32>(((1.0f - exp(-0.0060000000521540642f * max(0.0f, _S22 - 10.0f))) * 0.86000001430511475f)));
        }
    }
    if(_S20 == u32(4))
    {
        c_1 = mix(_S25, vec3<f32>(0.079999998211860657f, 0.93999999761581421f, 1.3400000333786011f), _S35);
    }
    if(_S20 == u32(8))
    {
        c_1 = _S25 * vec3<f32>((0.52999997138977051f + 0.62999999523162842f * _S31)) + vec3<f32>(0.016000000759959221f, 0.041999999433755875f, 0.086000002920627594f) * _S32;
    }
    if(_S20 == u32(7))
    {
        c_1 = _S25 * vec3<f32>(3.0f);
    }
    if(_S21)
    {
        _S24 = 0.0f;
    }
    else
    {
        _S24 = 1.0f;
    }
    var _S37 : pixelOutput_0 = pixelOutput_0( vec4<f32>(c_1, _S24) );
    return _S37;
}

struct Screen_0
{
    @builtin(position) clip_3 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn Screen_x24init_0( clip_4 : vec4<f32>,  ndc_1 : vec2<f32>) -> Screen_0
{
    var _S38 : Screen_0;
    _S38.clip_3 = clip_4;
    _S38.ndc_0 = ndc_1;
    return _S38;
}

@vertex
fn cover(@builtin(vertex_index) v_0 : u32) -> Screen_0
{
    var _S39 : vec2<f32> = vec2<f32>(f32((((v_0 << (u32(1)))) & (u32(2)))), f32((v_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Screen_x24init_0(vec4<f32>(_S39, 1.0f, 1.0f), _S39);
}

fn ray_0( ndc_2 : vec2<f32>) -> vec3<f32>
{
    var _S40 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S41 : vec4<f32> = Transform_apply_0(&(_S40), vec4<f32>(ndc_2, 1.0f, 1.0f));
    return normalize(_S41.xyz - frame_0.eye_0.xyz * vec3<f32>(_S41.w));
}

fn skyColor_0( d_0 : vec3<f32>) -> vec3<f32>
{
    var _S42 : f32 = scene_0.boat_0.w;
    return mix(horizon_0(), mix(vec3<f32>(0.035999998450279236f, 0.40799999237060547f, 0.74800002574920654f), vec3<f32>(0.0030000000260770321f, 0.008999999612569809f, 0.054000001400709152f), vec3<f32>(_S42)), vec3<f32>(smoothstep(0.0099999997764825821f, 0.2800000011920929f, saturate(d_0.y)))) + vec3<f32>(0.60000002384185791f, 0.30000001192092896f, 0.059999998658895493f) * vec3<f32>(exp(-3.2000000476837158f * length(d_0 - vec3<f32>(-0.33100000023841858f, 0.1379999965429306f, 0.93400001525878906f)))) * vec3<f32>((1.0f - _S42));
}

fn hash_0( p_7 : vec2<f32>) -> f32
{
    var q_1 : vec3<f32> = fract(p_7.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var _S43 : vec3<f32> = q_1.yzx + vec3<f32>(33.330001831054688f);
    var q_2 : vec3<f32> = q_1 + vec3<f32>(fma(q_1.z, _S43.z, fma(q_1.y, _S43.y, q_1.x * _S43.x)));
    return fract((q_2.x + q_2.y) * q_2.z);
}

struct pixelOutput_1
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn sky( _S44 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_1
{
    var _S45 : vec3<f32> = ray_0(_S44.ndc_3);
    var d_1 : vec3<f32> = _S45;
    var _S46 : f32 = _S45.y;
    var _S47 : f32 = step(0.0f, _S46);
    d_1[i32(1)] = abs(_S46);
    var _S48 : f32 = scene_0.boat_0.w;
    var _S49 : f32 = length(d_1 - vec3<f32>(-0.33100000023841858f, 0.1379999965429306f, 0.93400001525878906f));
    var _S50 : vec3<f32> = vec3<f32>(_S48);
    var _S51 : vec2<f32> = d_1.xz / vec2<f32>((0.75f + d_1.y)) * vec2<f32>(208.0f);
    var _S52 : f32 = hash_0(floor(_S51));
    var _S53 : pixelOutput_1 = pixelOutput_1( vec4<f32>(mix(horizon_0(), mix(skyColor_0(d_1) + mix(vec3<f32>(0.61000001430511475f, 0.2800000011920929f, 0.05000000074505806f), vec3<f32>(0.15999999642372131f, 0.36000001430511475f, 0.54000002145767212f), _S50) * vec3<f32>(exp(-9.0f * _S49)), mix(vec3<f32>(2.2000000476837158f, 1.6000000238418579f, 0.74000000953674316f), vec3<f32>(1.4500000476837158f, 1.7100000381469727f, 2.0299999713897705f), _S50), vec3<f32>((1.0f - smoothstep(0.075999997556209564f, 0.078000001609325409f, _S49)))) + vec3<f32>((smoothstep(0.18000000715255737f, 0.77999997138977051f, _S48) * step(0.93999999761581421f, _S52) * (1.0f - smoothstep(0.0f, 0.18000000715255737f, length(fract(_S51) - vec2<f32>(0.5f)))) * (1.0f + 0.57999998331069946f * sin(241.0f * _S52 + scene_0.clock_0.x * 2.0f)))), vec3<f32>(smoothstep(0.0f, 0.094999998807907104f, d_1.y))), _S47) );
    return _S53;
}

fn noise_0( p_8 : vec2<f32>) -> f32
{
    var _S54 : vec2<i32> = vec2<i32>(floor(p_8));
    var _S55 : vec2<f32> = fract(p_8);
    var _S56 : vec2<f32> = _S55 * _S55 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * _S55);
    var _S57 : f32 = _S56.x;
    return mix(mix(hash_0(vec2<f32>(_S54)), hash_0(vec2<f32>(_S54 + vec2<i32>(i32(1), i32(0)))), _S57), mix(hash_0(vec2<f32>(_S54 + vec2<i32>(i32(0), i32(1)))), hash_0(vec2<f32>(_S54 + vec2<i32>(i32(1)))), _S57), _S56.y);
}

fn sea_0( rayD_0 : vec3<f32>,  at_0 : vec2<i32>,  original_0 : vec3<f32>) -> vec3<f32>
{
    var _S58 : f32 = scene_0.clock_0.x;
    var _S59 : f32 = - rayD_0.y;
    var _S60 : f32 = saturate(_S59 * 1.559999942779541f);
    var _S61 : f32 = frame_0.eye_0.y / max(0.012000000104308128f, _S59);
    var _S62 : vec2<f32> = rayD_0.xz;
    var _S63 : vec2<f32> = frame_0.eye_0.xz + vec2<f32>(_S61) * _S62;
    var _S64 : vec2<f32> = _S63 * vec2<f32>(0.81999999284744263f) + vec2<f32>(0.25999999046325684f * _S58, -0.18000000715255737f * _S58);
    var _S65 : f32 = noise_0(_S64 * vec2<f32>(0.86000001430511475f));
    var _S66 : f32 = noise_0(_S64 * vec2<f32>(1.8400000333786011f) + vec2<f32>((_S65 * 2.0f)) + vec2<f32>(0.0f, _S58 * 0.47999998927116394f));
    var _S67 : f32 = noise_0(_S63 * vec2<f32>(6.1999998092651367f) + vec2<f32>(_S58, -0.76999998092651367f * _S58) + vec2<f32>((_S66 * 3.0f)));
    var _S68 : vec2<f32> = vec2<f32>(_S65 - 0.5f, (_S66 - 0.5f) * 1.2400000095367432f + (_S67 - 0.5f) * 0.5899999737739563f);
    var _S69 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(clamp(at_0 + vec2<i32>(_S68 * vec2<f32>((0.004999999888241291f + 0.028000000864267349f * _S60)) / vec2<f32>(frame_0.motion_0.w)), vec2<i32>(i32(0)), vec2<i32>(vec2<f32>(1.0f) / frame_0.motion_0.zw) - vec2<i32>(i32(1)))), u32(0)));
    var _S70 : vec4<f32> = (textureLoad((plate_0), ((_S69)).xy, ((_S69)).z));
    var _S71 : vec3<f32> = vec3<f32>(scene_0.boat_0.w);
    var _S72 : f32 = noise_0(vec2<f32>(0.14499999582767487f) * _S63 + vec2<f32>((_S65 * 0.43999999761581421f)));
    var _S73 : f32 = smoothstep(0.70999997854232788f, 0.81000000238418579f, _S67 * 0.44999998807907104f + _S66 * 0.6600000262260437f) * (1.0f - smoothstep(30.0f, 92.0f, _S61));
    var _S74 : f32 = length(_S63 - scene_0.boat_0.xz);
    return mix((mix(mix(_S70.xyz, original_0, vec3<f32>(_S70.w)), mix(mix(vec3<f32>(0.004999999888241291f, 0.19499999284744263f, 0.26499998569488525f), vec3<f32>(0.0030000000260770321f, 0.016000000759959221f, 0.068000003695487976f), _S71), mix(vec3<f32>(0.012000000104308128f, 0.51999998092651367f, 0.41299998760223389f), vec3<f32>(0.008999999612569809f, 0.093999996781349182f, 0.15899999439716339f), _S71), vec3<f32>((_S72 * _S72))) + vec3<f32>(0.029999999329447746f, 0.068999998271465302f, 0.079000003635883331f) * vec3<f32>((_S66 - 0.25999999046325684f)), vec3<f32>((0.2800000011920929f + 0.56000000238418579f * sqrt(_S60)))) + vec3<f32>(0.27000001072883606f, 0.47999998927116394f, 0.51999998092651367f) * vec3<f32>(_S73) * vec3<f32>(_S60) + mix(vec3<f32>(1.0f, 0.56999999284744263f, 0.15000000596046448f), vec3<f32>(0.31999999284744263f, 0.68999999761581421f, 1.0f), _S71) * vec3<f32>(exp(-7.6999998092651367f * length(_S62 - vec2<f32>(-0.33100000023841858f, 0.93400001525878906f) + _S68 * vec2<f32>(0.2199999988079071f)))) * vec3<f32>((0.18999999761581421f + _S73 * 3.5999999046325684f))) * vec3<f32>((1.0f - (0.43999999761581421f - 0.2800000011920929f * saturate(scene_0.boat_0.y / 3.0f)) * exp(-0.81000000238418579f * _S74 * _S74))), horizon_0(), vec3<f32>(smoothstep(90.0f, 175.0f, _S61)));
}

fn scatter_0( uv_0 : vec2<f32>) -> vec3<f32>
{
    const _S75 : vec2<f32> = vec2<f32>(-2.0f, -2.0f);
    var _S76 : vec2<f32> = vec2<f32>(6.0f);
    const _S77 : vec2<f32> = vec2<f32>(-1.0f, -2.0f);
    const _S78 : vec2<f32> = vec2<f32>(0.0f, -2.0f);
    const _S79 : vec2<f32> = vec2<f32>(1.0f, -2.0f);
    const _S80 : vec2<f32> = vec2<f32>(2.0f, -2.0f);
    const _S81 : vec2<f32> = vec2<f32>(-2.0f, -1.0f);
    const _S82 : vec2<f32> = vec2<f32>(-1.0f, -1.0f);
    const _S83 : vec2<f32> = vec2<f32>(0.0f, -1.0f);
    const _S84 : vec2<f32> = vec2<f32>(1.0f, -1.0f);
    const _S85 : vec2<f32> = vec2<f32>(2.0f, -1.0f);
    const _S86 : vec2<f32> = vec2<f32>(-2.0f, 0.0f);
    const _S87 : vec2<f32> = vec2<f32>(-1.0f, 0.0f);
    const _S88 : vec2<f32> = vec2<f32>(0.0f, 0.0f);
    const _S89 : vec2<f32> = vec2<f32>(1.0f, 0.0f);
    const _S90 : vec2<f32> = vec2<f32>(2.0f, 0.0f);
    const _S91 : vec2<f32> = vec2<f32>(-2.0f, 1.0f);
    const _S92 : vec2<f32> = vec2<f32>(-1.0f, 1.0f);
    const _S93 : vec2<f32> = vec2<f32>(0.0f, 1.0f);
    const _S94 : vec2<f32> = vec2<f32>(1.0f, 1.0f);
    const _S95 : vec2<f32> = vec2<f32>(2.0f, 1.0f);
    const _S96 : vec2<f32> = vec2<f32>(-2.0f, 2.0f);
    const _S97 : vec2<f32> = vec2<f32>(-1.0f, 2.0f);
    const _S98 : vec2<f32> = vec2<f32>(0.0f, 2.0f);
    const _S99 : vec2<f32> = vec2<f32>(1.0f, 2.0f);
    const _S100 : vec2<f32> = vec2<f32>(2.0f, 2.0f);
    return ((textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S75 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S75, _S75))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S77 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S77, _S77))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S78 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S78, _S78))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S79 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S79, _S79))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S80 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S80, _S80))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S81 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S81, _S81))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S82 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S82, _S82))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S83 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S83, _S83))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S84 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S84, _S84))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S85 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S85, _S85))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S86 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S86, _S86))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S87 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S87, _S87))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S88 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S88, _S88))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S89 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S89, _S89))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S90 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S90, _S90))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S91 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S91, _S91))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S92 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S92, _S92))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S93 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S93, _S93))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S94, _S94))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S95 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S95, _S95))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S96 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S96, _S96))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S97 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S97, _S97))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S98 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S98, _S98))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S99 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S99, _S99))) + (textureSampleLevel((glow_0), (linearClamp_0), (uv_0 + _S100 * frame_0.motion_0.zw * _S76), (0.0f))).xyz * vec3<f32>(exp(-0.54000002145767212f * dot(_S100, _S100)))) * vec3<f32>(0.075000002980232239f);
}

struct pixelOutput_2
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn tide( _S101 : pixelInput_2, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_2
{
    var _S102 : vec2<f32> = clip_6.xy;
    var _S103 : vec2<i32> = vec2<i32>(_S102);
    var _S104 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S103), u32(0)));
    var _S105 : vec4<f32> = (textureLoad((plate_0), ((_S104)).xy, ((_S104)).z));
    var c_4 : vec3<f32> = _S105.xyz;
    var _S106 : f32 = _S105.w;
    var c_5 : vec3<f32>;
    if((_S106 < 0.99900001287460327f))
    {
        c_5 = mix(sea_0(ray_0(_S101.ndc_4), _S103, c_4), c_4, vec3<f32>(_S106));
    }
    else
    {
        c_5 = c_4;
    }
    var c_6 : vec3<f32> = (c_5 + scatter_0(_S102 * frame_0.motion_0.zw) * vec3<f32>(mix(0.25999999046325684f, 1.1200000047683716f, scene_0.boat_0.w))) * vec3<f32>((1.0f - 0.086999997496604919f * dot(_S101.ndc_4, _S101.ndc_4)));
    var _S107 : pixelOutput_2 = pixelOutput_2( vec4<f32>(saturate(c_6 + vec3<f32>((hash_0(_S102) - 0.5f)) * (vec3<f32>(0.012000000104308128f) + c_6 * vec3<f32>(0.034000001847743988f))), 1.0f) );
    return _S107;
}

struct Pen_0
{
    @builtin(position) clip_7 : vec4<f32>,
    @location(0) point_0 : vec2<f32>,
    @interpolate(flat) @location(1) size_0 : vec2<f32>,
    @interpolate(flat) @location(2) colour_2 : vec3<f32>,
};

fn Pen_x24init_0( clip_8 : vec4<f32>,  point_1 : vec2<f32>,  size_1 : vec2<f32>,  colour_3 : vec3<f32>) -> Pen_0
{
    var _S108 : Pen_0;
    _S108.clip_7 = clip_8;
    _S108.point_0 = point_1;
    _S108.size_0 = size_1;
    _S108.colour_2 = colour_3;
    return _S108;
}

struct vertexInput_2
{
    @location(0) ends_0 : vec4<f32>,
    @location(1) radius_0 : f32,
    @interpolate(flat) @location(2) colour_4 : u32,
};

@vertex
fn rule( _S109 : vertexInput_2, @builtin(vertex_index) id_0 : u32) -> Pen_0
{
    var _S110 : vec2<f32> = _S109.ends_0.xy;
    var _S111 : vec2<f32> = _S109.ends_0.zw - _S110;
    var _S112 : f32 = length(_S111);
    var _S113 : vec2<f32>;
    if((_S112 > 9.9999997473787516e-05f))
    {
        _S113 = _S111 / vec2<f32>(max(_S112, 9.9999997473787516e-06f));
    }
    else
    {
        _S113 = vec2<f32>(1.0f, 0.0f);
    }
    var _S114 : vec2<f32> = vec2<f32>(- _S113.y, _S113.x);
    var _S115 : f32 = min(1.0f / (720.0f * frame_0.motion_0.w), 1.0f / (1152.0f * frame_0.motion_0.z));
    var _S116 : bool;
    if(id_0 == u32(1))
    {
        _S116 = true;
    }
    else
    {
        _S116 = id_0 == u32(2);
    }
    if(_S116)
    {
        _S116 = true;
    }
    else
    {
        _S116 = id_0 == u32(4);
    }
    var _S117 : f32;
    if(_S116)
    {
        _S117 = 1.0f;
    }
    else
    {
        _S117 = 0.0f;
    }
    if(id_0 == u32(2))
    {
        _S116 = true;
    }
    else
    {
        _S116 = id_0 == u32(4);
    }
    if(_S116)
    {
        _S116 = true;
    }
    else
    {
        _S116 = id_0 == u32(5);
    }
    var _S118 : f32;
    if(_S116)
    {
        _S118 = 1.0f;
    }
    else
    {
        _S118 = -1.0f;
    }
    var _S119 : f32 = _S109.radius_0 + 1.0f / _S115;
    var _S120 : f32 = mix(- _S119, _S112 + _S119, _S117);
    var _S121 : f32 = _S119 * _S118;
    var _S122 : vec2<f32> = vec2<f32>(_S115);
    return Pen_x24init_0(vec4<f32>((_S110 + _S113 * vec2<f32>(_S120) + _S114 * vec2<f32>(_S121)) * _S122 * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f), 0.0f, 1.0f), vec2<f32>(_S120, _S121) * _S122, vec2<f32>(_S112, _S109.radius_0) * _S122, pigment_0(_S109.colour_4));
}

struct pixelOutput_3
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) point_2 : vec2<f32>,
    @interpolate(flat) @location(1) size_2 : vec2<f32>,
    @interpolate(flat) @location(2) colour_5 : vec3<f32>,
};

@fragment
fn letter( _S123 : pixelInput_3, @builtin(position) clip_9 : vec4<f32>) -> pixelOutput_3
{
    var _S124 : f32 = saturate(0.5f + _S123.size_2.y - length(_S123.point_2 - vec2<f32>(clamp(_S123.point_2.x, 0.0f, _S123.size_2.x), 0.0f)));
    var _S125 : pixelOutput_3 = pixelOutput_3( vec4<f32>(_S123.colour_5 * vec3<f32>(_S124), _S124) );
    return _S125;
}

struct pixelOutput_4
{
    @location(0) output_5 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) ndc_5 : vec2<f32>,
};

@fragment
fn lights( _S126 : pixelInput_4, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_4
{
    var _S127 : vec2<i32> = vec2<i32>(clip_10.xy) * vec2<i32>(i32(4));
    var _S128 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127), u32(0)));
    var _S129 : vec3<f32> = (textureLoad((plate_0), ((_S128)).xy, ((_S128)).z)).xyz;
    var _S130 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(1), i32(0))), u32(0)));
    var _S131 : vec3<f32> = (textureLoad((plate_0), ((_S130)).xy, ((_S130)).z)).xyz;
    var _S132 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(2), i32(0))), u32(0)));
    var _S133 : vec3<f32> = (textureLoad((plate_0), ((_S132)).xy, ((_S132)).z)).xyz;
    var _S134 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(3), i32(0))), u32(0)));
    var _S135 : vec3<f32> = (textureLoad((plate_0), ((_S134)).xy, ((_S134)).z)).xyz;
    var _S136 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(0), i32(1))), u32(0)));
    var _S137 : vec3<f32> = (textureLoad((plate_0), ((_S136)).xy, ((_S136)).z)).xyz;
    var _S138 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(1), i32(1))), u32(0)));
    var _S139 : vec3<f32> = (textureLoad((plate_0), ((_S138)).xy, ((_S138)).z)).xyz;
    var _S140 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(2), i32(1))), u32(0)));
    var _S141 : vec3<f32> = (textureLoad((plate_0), ((_S140)).xy, ((_S140)).z)).xyz;
    var _S142 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(3), i32(1))), u32(0)));
    var _S143 : vec3<f32> = (textureLoad((plate_0), ((_S142)).xy, ((_S142)).z)).xyz;
    var _S144 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(0), i32(2))), u32(0)));
    var _S145 : vec3<f32> = (textureLoad((plate_0), ((_S144)).xy, ((_S144)).z)).xyz;
    var _S146 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(1), i32(2))), u32(0)));
    var _S147 : vec3<f32> = (textureLoad((plate_0), ((_S146)).xy, ((_S146)).z)).xyz;
    var _S148 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(2), i32(2))), u32(0)));
    var _S149 : vec3<f32> = (textureLoad((plate_0), ((_S148)).xy, ((_S148)).z)).xyz;
    var _S150 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(3), i32(2))), u32(0)));
    var _S151 : vec3<f32> = (textureLoad((plate_0), ((_S150)).xy, ((_S150)).z)).xyz;
    var _S152 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(0), i32(3))), u32(0)));
    var _S153 : vec3<f32> = (textureLoad((plate_0), ((_S152)).xy, ((_S152)).z)).xyz;
    var _S154 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(1), i32(3))), u32(0)));
    var _S155 : vec3<f32> = (textureLoad((plate_0), ((_S154)).xy, ((_S154)).z)).xyz;
    var _S156 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(2), i32(3))), u32(0)));
    var _S157 : vec3<f32> = (textureLoad((plate_0), ((_S156)).xy, ((_S156)).z)).xyz;
    var _S158 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S127 + vec2<i32>(i32(3), i32(3))), u32(0)));
    var _S159 : vec3<f32> = (textureLoad((plate_0), ((_S158)).xy, ((_S158)).z)).xyz;
    var _S160 : pixelOutput_4 = pixelOutput_4( vec4<f32>((_S129 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S129.x, max(_S129.y, _S129.z)))) + _S131 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S131.x, max(_S131.y, _S131.z)))) + _S133 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S133.x, max(_S133.y, _S133.z)))) + _S135 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S135.x, max(_S135.y, _S135.z)))) + _S137 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S137.x, max(_S137.y, _S137.z)))) + _S139 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S139.x, max(_S139.y, _S139.z)))) + _S141 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S141.x, max(_S141.y, _S141.z)))) + _S143 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S143.x, max(_S143.y, _S143.z)))) + _S145 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S145.x, max(_S145.y, _S145.z)))) + _S147 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S147.x, max(_S147.y, _S147.z)))) + _S149 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S149.x, max(_S149.y, _S149.z)))) + _S151 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S151.x, max(_S151.y, _S151.z)))) + _S153 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S153.x, max(_S153.y, _S153.z)))) + _S155 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S155.x, max(_S155.y, _S155.z)))) + _S157 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S157.x, max(_S157.y, _S157.z)))) + _S159 * vec3<f32>(smoothstep(1.0f, 1.4500000476837158f, max(_S159.x, max(_S159.y, _S159.z))))) / vec3<f32>(16.0f), 1.0f) );
    return _S160;
}
