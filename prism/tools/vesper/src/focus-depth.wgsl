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
@binding(1) @group(1) var axial_0 : texture_2d<f32>;

@binding(0) @group(1) var source_0 : texture_2d<f32>;

const corners_0 : array<vec2<f32>, i32(6)> = array<vec2<f32>, i32(6)>( vec2<f32>(-1.0f, -1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(1.0f, 1.0f) );
fn random3_0( p_0 : f32) -> vec3<f32>
{
    var q_0 : vec3<f32> = fract(vec3<f32>(p_0) * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_1 : vec3<f32> = q_0 + vec3<f32>(dot(q_0, q_0.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_1.xxy + q_1.yzz) * q_1.zyx);
}

fn radial_0( a_0 : f32) -> vec3<f32>
{
    return vec3<f32>(cos(a_0), 0.0f, sin(a_0));
}

fn filament_0( i_0 : f32,  u_0 : f32) -> vec3<f32>
{
    var _S1 : f32 = sqrt((i_0 + 0.5f) / 377.0f);
    var _S2 : f32 = i_0 * 2.3999631404876709f;
    var _S3 : vec3<f32> = random3_0(i_0 + 5.0f);
    var _S4 : f32 = frame_0.motion_0.x;
    var _S5 : f32 = smoothstep(8.0f + 2.0f * (1.0f - _S1), 12.0f + _S3.y * 2.0f, _S4);
    var _S6 : f32 = sin(_S4 * 3.2000000476837158f - _S1 * 7.0f + _S2 + 0.60000002384185791f * _S3.x);
    var _S7 : f32 = 0.12999999523162842f * _S6;
    return radial_0(_S2 + u_0 * (0.44999998807907104f + 0.14000000059604645f * _S5 * _S6)) * vec3<f32>((_S1 * (0.43000000715255737f + u_0 * u_0 * (0.11999999731779099f + _S5 * (0.4699999988079071f + _S7))))) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((0.44999998807907104f + u_0 * (0.6600000262260437f + 0.28999999165534973f * _S1 * _S1 + 0.20000000298023224f * _S3.z + _S5 * (0.82999998331069946f - 0.64999997615814209f * _S1 + _S7))));
}

fn flight_0( t_0 : f32) -> vec3<f32>
{
    var _S8 : f32 = smoothstep(16.0f, 24.0f, t_0);
    return vec3<f32>(-0.2199999988079071f - 5.0f * _S8, 3.8499999046325684f + 1.5f * _S8 + 0.15000000596046448f * sin(t_0 * 3.0f), 0.41999998688697815f * sin(t_0 * 1.5299999713897705f));
}

fn moth_0( r_0 : vec3<f32>,  s_0 : vec3<f32>,  t_1 : f32,  colour_0 : ptr<function, vec3<f32>>,  size_0 : ptr<function, f32>) -> vec3<f32>
{
    var _S9 : f32;
    if(((r_0.x) < 0.5f))
    {
        _S9 = -1.0f;
    }
    else
    {
        _S9 = 1.0f;
    }
    var _S10 : bool = ((s_0.z) < 0.57999998331069946f);
    var _S11 : f32 = sqrt(s_0.y);
    var _S12 : f32 = r_0.z * 2.0f - 1.0f;
    var _S13 : f32 = pow(sin(3.1415927410125732f * _S11), 0.62000000476837158f);
    var along_0 : f32;
    if(_S10)
    {
        along_0 = 2.2799999713897705f;
    }
    else
    {
        along_0 = 1.4800000190734863f;
    }
    var _S14 : f32 = _S11 * along_0;
    if(_S10)
    {
        along_0 = 0.18999999761581421f + _S11 * 1.3799999952316284f + _S12 * _S13 * 0.73000001907348633f;
    }
    else
    {
        along_0 = -0.079999998211860657f - _S11 * 0.63999998569488525f + _S12 * _S13 * 0.77999997138977051f;
    }
    if(!_S10)
    {
        var _S15 : f32 = _S11 - 0.79000002145767212f;
        along_0 = along_0 - 1.0700000524520874f * exp(-115.0f * _S15 * _S15) * pow(saturate(- _S12), 3.0f);
    }
    var _S16 : f32 = length(vec2<f32>(_S11 - 0.73000001907348633f, _S12 * 0.23999999463558197f + 0.029999999329447746f));
    var _S17 : f32 = cos(23.0f * _S11 + _S12 * _S12 * 2.0f);
    var _S18 : f32 = pow(0.5f + 0.5f * cos(_S12 * 23.0f + 3.0f * _S11), 8.0f);
    var _S19 : f32 = step(0.93000000715255737f, abs(_S12)) + step(0.95499998331069946f, _S11);
    (*colour_0) = mix(vec3<f32>(0.028000000864267349f, 0.51999998092651367f, 0.63999998569488525f), vec3<f32>(0.25f, 3.0f, 2.7000000476837158f), vec3<f32>(s_0.x));
    (*size_0) = 0.56000000238418579f + _S18 * 0.40999999642372131f + 0.20999999344348907f * _S17;
    var _S20 : bool;
    if((_S17 > 0.86000001430511475f))
    {
        _S20 = true;
    }
    else
    {
        _S20 = (_S19 > 0.0f);
    }
    if(_S20)
    {
        (*colour_0) = vec3<f32>(3.7999999523162842f, 1.4800000190734863f, 0.2199999988079071f);
        (*size_0) = 0.85000002384185791f;
    }
    var span_0 : f32;
    if((_S16 < 0.11400000005960464f))
    {
        if((_S16 < 0.072999998927116394f))
        {
            span_0 = 0.090000003576278687f;
        }
        else
        {
            span_0 = 1.0f;
        }
        (*size_0) = span_0;
        (*colour_0) = vec3<f32>(5.0f, 2.4000000953674316f, 0.55000001192092896f);
    }
    if((_S16 < 0.030999999493360519f))
    {
        (*size_0) = 1.0f;
        (*colour_0) = vec3<f32>(0.5f, 4.0f, 4.0f);
    }
    var _S21 : f32 = r_0.y;
    if((_S21 < 0.079999998211860657f))
    {
        var _S22 : f32 = 0.061999998986721039f * _S12 * sin(_S11 * 3.1415927410125732f);
        var _S23 : f32 = 1.4299999475479126f * _S11 - 0.86000001430511475f;
        if((_S21 < 0.02199999988079071f))
        {
            var _S24 : f32 = 0.49000000953674316f + 0.77999997138977051f * _S11;
            span_0 = 0.41999998688697815f * _S11 * _S11;
            along_0 = _S24;
        }
        else
        {
            span_0 = _S22;
            along_0 = _S23;
        }
        (*colour_0) = vec3<f32>(4.0f, 2.2999999523162842f, 0.75999999046325684f);
        (*size_0) = 0.85000002384185791f;
    }
    else
    {
        span_0 = _S14;
    }
    var _S25 : vec3<f32> = radial_0(0.23000000417232513f * sin(t_1 * 1.5399999618530273f));
    var _S26 : f32 = 0.37000000476837158f + 0.55000001192092896f * sin(t_1 * 5.5999999046325684f - 2.5999999046325684f * smoothstep(21.0f, 24.0f, t_1) - 0.64999997615814209f * _S11 + 0.36000001430511475f * along_0) + _S9 * (0.15999999642372131f * sin(t_1 * 1.8999999761581421f));
    return flight_0(t_1) - _S25 * vec3<f32>(along_0) + cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S25) * vec3<f32>((_S9 * span_0 * cos(_S26))) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((span_0 * sin(_S26) + 0.2199999988079071f * along_0 + 0.05000000074505806f * _S21));
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_1 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_1.x) + (*this_0).y_0 * vec4<f32>(p_1.y) + (*this_0).z_0 * vec4<f32>(p_1.z) + (*this_0).w_0 * vec4<f32>(p_1.w);
}

fn focusRadius_0( reciprocal_0 : f32,  t_2 : f32) -> f32
{
    return min(1.0f, abs(reciprocal_0 - 1.0f / max(0.20000000298023224f, length(frame_0.eye_0.xyz - vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((1.5499999523162842f + 0.25f * smoothstep(6.0f, 12.0f, t_2)))) - 0.95999997854232788f * (1.0f - smoothstep(2.0f, 8.0f, t_2)))) * 19.0f) * 0.004999999888241291f * (1.0f - smoothstep(14.0f, 17.0f, t_2));
}

struct Dust_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) uv_0 : vec2<f32>,
    @location(1) tint_0 : vec4<f32>,
};

fn Dust_x24init_0( clip_1 : vec4<f32>,  uv_1 : vec2<f32>,  tint_1 : vec4<f32>) -> Dust_0
{
    var _S27 : Dust_0;
    _S27.clip_0 = clip_1;
    _S27.uv_0 = uv_1;
    _S27.tint_0 = tint_1;
    return _S27;
}

@vertex
fn grain(@builtin(vertex_index) v_0 : u32, @builtin(instance_index) i_1 : u32) -> Dust_0
{
    var _S28 : f32 = f32(i_1);
    var _S29 : vec3<f32> = random3_0(_S28 + 82.0f);
    var _S30 : vec3<f32> = random3_0(_S28 + 4371.0f);
    var _S31 : f32 = frame_0.motion_0.x;
    var _S32 : f32 = _S29.x;
    var _S33 : f32 = max(0.0f, _S31 - 11.800000190734863f - _S32 * 3.0f);
    var _S34 : f32 = 6.2800002098083496f * _S29.y;
    var _S35 : f32 = _S30.z;
    var p_2 : vec3<f32> = filament_0(f32(i_1 % u32(377)), 1.0f) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>(0.12999999523162842f) + vec3<f32>(_S33) * (radial_0(_S34 + _S33 * 0.37000000476837158f) * vec3<f32>((0.34000000357627869f + _S35 * 0.77999997138977051f)) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((0.17000000178813934f + 0.62999999523162842f * _S30.x)));
    var _S36 : f32 = smoothstep(0.0f, 0.43000000715255737f, _S33) * (1.0f - smoothstep(3.0f, 7.0f, _S33));
    var p_3 : vec3<f32>;
    var strength_0 : f32;
    if((i_1 < u32(1300)))
    {
        var _S37 : f32 = 0.10999999940395355f + 0.079999998211860657f * sin(_S34 + _S31);
        p_3 = (_S29 - vec3<f32>(0.5f)) * vec3<f32>(17.0f) + vec3<f32>(0.38999998569488525f) * radial_0(_S34 + _S31 * 0.4699999988079071f) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>(0.11999999731779099f) * vec3<f32>(_S31);
        strength_0 = _S37;
    }
    else
    {
        p_3 = p_2;
        strength_0 = _S36;
    }
    var _S38 : f32 = _S30.y;
    var colour_1 : vec3<f32> = vec3<f32>(6.0f, 2.7999999523162842f, 0.47999998927116394f) * vec3<f32>((0.5f + _S38));
    var size_1 : f32 = 0.010999999940395355f + 0.027000000700354576f * _S38 * _S38;
    var colour_2 : vec3<f32>;
    var size_2 : f32;
    if((i_1 >= u32(3200)))
    {
        var _S39 : f32 = smoothstep(13.800000190734863f + 0.89999997615814209f * _S35, 16.899999618530273f + 0.80000001192092896f * _S32, _S31);
        var tint_2 : vec3<f32>;
        var scale_0 : f32;
        var _S40 : vec3<f32> = moth_0(_S30, _S29, _S31, &(tint_2), &(scale_0));
        var _S41 : vec3<f32> = vec3<f32>(_S39);
        var p_4 : vec3<f32> = mix(p_3, _S40, _S41);
        var strength_1 : f32 = mix(0.31000000238418579f * strength_0, 0.88999998569488525f, _S39);
        var _S42 : vec3<f32> = mix(colour_1, tint_2, _S41);
        var _S43 : f32 = mix(size_1, 0.061999998986721039f * scale_0, _S39);
        if((i_1 > u32(14900)))
        {
            var _S44 : f32 = max(_S31 - 16.899999618530273f - 4.8000001907348633f * _S29.z, 0.0f);
            var _S45 : f32 = min(_S44, 2.4000000953674316f);
            var _S46 : vec3<f32> = moth_0(_S30, _S29, _S31 - _S45, &(tint_2), &(scale_0));
            var _S47 : vec3<f32> = vec3<f32>(0.63999998569488525f);
            var strength_2 : f32 = strength_1 * (1.0f - smoothstep(0.10000000149011612f, 2.4000000953674316f, _S44));
            p_3 = mix(p_4, _S46 + vec3<f32>(_S45) * (radial_0(_S34 + _S45) * _S47 - vec3<f32>(0.0f, 1.0f, 0.0f) * _S47), _S41);
            strength_0 = strength_2;
        }
        else
        {
            p_3 = p_4;
            strength_0 = strength_1;
        }
        size_2 = _S43;
        colour_2 = _S42;
    }
    else
    {
        size_2 = size_1;
        colour_2 = colour_1;
    }
    var _S48 : Transform_std140_0 = frame_0.camera_0;
    var _S49 : vec4<f32> = Transform_apply_0(&(_S48), vec4<f32>(p_3, 1.0f));
    var q_2 : vec4<f32> = _S49;
    var radius_0 : f32 = size_2 * sqrt(strength_0);
    var _S50 : f32 = _S49.w;
    var _S51 : f32 = 2.0f * _S50 * focusRadius_0(1.0f / max(_S50, 9.9999997473787516e-06f), _S31);
    var _S52 : f32 = radius_0 * radius_0;
    var _S53 : f32 = _S52 + 1.9500000476837158f * _S51 * _S51;
    var strength_3 : f32 = strength_0 * (_S52 / max(_S53, 9.999999960041972e-13f));
    var _S54 : vec2<f32> = _S49.xy + corners_0[v_0] * vec2<f32>(frame_0.motion_0.z / frame_0.motion_0.w, 1.0f) * vec2<f32>(sqrt(_S53));
    q_2.x = _S54.x;
    q_2.y = _S54.y;
    return Dust_x24init_0(q_2, corners_0[v_0], vec4<f32>(colour_2, strength_3));
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) uv_2 : vec2<f32>,
    @location(1) tint_3 : vec4<f32>,
};

@fragment
fn focusedGlow( _S55 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S56 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(vec2<i32>(clip_2.xy)), u32(0)));
    if(((clip_2.w) < ((textureLoad((axial_0), ((_S56)).xy, ((_S56)).z).xy).x)))
    {
        discard;
    }
    var _S57 : f32 = exp(-3.9000000953674316f * dot(_S55.uv_2, _S55.uv_2)) * _S55.tint_3.w;
    var _S58 : pixelOutput_0 = pixelOutput_0( vec4<f32>(_S55.tint_3.xyz * vec3<f32>(_S57), _S57) );
    return _S58;
}

struct Screen_0
{
    @builtin(position) clip_3 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn Screen_x24init_0( clip_4 : vec4<f32>,  ndc_1 : vec2<f32>) -> Screen_0
{
    var _S59 : Screen_0;
    _S59.clip_3 = clip_4;
    _S59.ndc_0 = ndc_1;
    return _S59;
}

@vertex
fn cover(@builtin(vertex_index) v_1 : u32) -> Screen_0
{
    var _S60 : vec2<f32> = vec2<f32>(f32((((v_1 << (u32(1)))) & (u32(2)))), f32((v_1 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Screen_x24init_0(vec4<f32>(_S60, 1.0f, 1.0f), _S60);
}

fn hash_0( p_5 : vec2<f32>) -> f32
{
    var q_3 : vec3<f32> = fract(p_5.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_4 : vec3<f32> = q_3 + vec3<f32>(dot(q_3, q_3.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_4.x + q_4.y) * q_4.z);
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
fn night( _S61 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_1
{
    var _S62 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S63 : vec4<f32> = Transform_apply_0(&(_S62), vec4<f32>(_S61.ndc_2, 0.5f, 1.0f));
    var _S64 : vec3<f32> = normalize(_S63.xyz / vec3<f32>(_S63.w) - frame_0.eye_0.xyz);
    var _S65 : f32 = _S64.y;
    var _S66 : vec2<f32> = _S64.xz / vec2<f32>((1.25f - _S65));
    var _S67 : vec3<f32> = vec3<f32>(0.0010000000474974513f, 0.004999999888241291f, 0.012000000104308128f) + vec3<f32>(0.008999999612569809f, 0.075999997556209564f, 0.098999999463558197f) * vec3<f32>(smoothstep(-1.0f, 0.44999998807907104f, _S65));
    var i_2 : i32 = i32(0);
    var c_0 : vec3<f32> = _S67;
    loop
    {
        if((i_2 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S68 : f32 = f32(i_2);
        var _S69 : vec2<f32> = _S66 * vec2<f32>((4.0f + _S68 * 5.0f)) + vec2<f32>((_S68 * 33.0f));
        var _S70 : vec2<f32> = floor(_S69);
        var c_1 : vec3<f32> = c_0 + vec3<f32>(0.012000000104308128f, 0.083999998867511749f, 0.082000002264976501f) * vec3<f32>(pow(hash_0(_S70 + vec2<f32>(73.0f)), 8.0f)) * vec3<f32>((1.0f - smoothstep(0.079999998211860657f, 0.33000001311302185f, length(fract(_S69) - vec2<f32>(0.20000000298023224f) - vec2<f32>(0.60000002384185791f) * vec2<f32>(hash_0(_S70), hash_0(_S70 + vec2<f32>(31.0f)))))));
        i_2 = i_2 + i32(1);
        c_0 = c_1;
    }
    var _S71 : pixelOutput_1 = pixelOutput_1( vec4<f32>(c_0 + vec3<f32>(0.004999999888241291f, 0.064999997615814209f, 0.093000002205371857f) * vec3<f32>(pow(saturate(dot(_S64, normalize(vec3<f32>(-1.0f, -0.63999998569488525f, 0.23000000417232513f)))), 8.0f)), 0.0f) );
    return _S71;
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
fn focus( _S72 : pixelInput_2, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_2
{
    var _S73 : vec2<i32> = vec2<i32>(clip_6.xy);
    var _S74 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S73), u32(0)));
    var _S75 : vec4<f32> = (textureLoad((source_0), ((_S74)).xy, ((_S74)).z));
    var _S76 : f32 = frame_0.motion_0.x;
    var _S77 : f32 = (textureLoad((axial_0), ((_S74)).xy, ((_S74)).z).xy).y;
    var _S78 : f32 = focusRadius_0(_S77, _S76) / frame_0.motion_0.w;
    if((_S76 >= 17.0f))
    {
        var _S79 : pixelOutput_2 = pixelOutput_2( vec4<f32>(_S75.xyz, 1.0f) );
        return _S79;
    }
    var _S80 : vec3<f32> = _S75.xyz;
    var width_0 : u32;
    var height_0 : u32;
    {var dim = textureDimensions((source_0));((width_0)) = dim.x;((height_0)) = dim.y;};
    var i_3 : i32 = i32(0);
    var sum_0 : vec3<f32> = _S80;
    var total_0 : f32 = 1.0f;
    loop
    {
        if((i_3 < i32(28)))
        {
        }
        else
        {
            break;
        }
        var _S81 : f32 = f32(i_3);
        var _S82 : f32 = _S81 * 2.3999600410461426f;
        var _S83 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(clamp(_S73 + vec2<i32>(round(vec2<f32>(cos(_S82), sin(_S82)) * vec2<f32>(_S78) * vec2<f32>(sqrt((_S81 + 0.5f) / 28.0f)))), vec2<i32>(i32(0)), vec2<i32>(i32(width_0), i32(height_0)) - vec2<i32>(i32(1)))), u32(0)));
        var _S84 : f32 = 1.0f - smoothstep(0.004999999888241291f, 0.035000000149011612f, abs((textureLoad((axial_0), ((_S83)).xy, ((_S83)).z).xy).y - _S77));
        var sum_1 : vec3<f32> = sum_0 + (textureLoad((source_0), ((_S83)).xy, ((_S83)).z)).xyz * vec3<f32>(_S84);
        var total_1 : f32 = total_0 + _S84;
        i_3 = i_3 + i32(1);
        sum_0 = sum_1;
        total_0 = total_1;
    }
    var _S85 : pixelOutput_2 = pixelOutput_2( vec4<f32>(sum_0 / vec3<f32>(total_0), 1.0f) );
    return _S85;
}
