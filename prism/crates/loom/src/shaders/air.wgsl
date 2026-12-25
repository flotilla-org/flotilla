@binding(1) @group(2) var depths_0 : texture_depth_multisampled_2d;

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
struct Loom_std140_0
{
    @align(16) pick_0 : f32,
    @align(4) phase_0 : f32,
    @align(8) shed_0 : f32,
    @align(4) woven_0 : f32,
    @align(16) reed_0 : f32,
    @align(4) shuttle_0 : f32,
    @align(8) heading_0 : f32,
    @align(4) seconds_0 : f32,
    @align(16) fine_0 : f32,
    @align(4) broad_0 : f32,
    @align(8) haze_0 : f32,
    @align(4) reserved_0 : f32,
};

@binding(0) @group(1) var<uniform> loom_0 : Loom_std140_0;
@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

@binding(0) @group(2) var source_0 : texture_2d<f32>;

@binding(2) @group(2) var hazy_0 : texture_2d<f32>;

struct Screen_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn Screen_x24init_0( clip_1 : vec4<f32>,  ndc_1 : vec2<f32>) -> Screen_0
{
    var _S1 : Screen_0;
    _S1.clip_0 = clip_1;
    _S1.ndc_0 = ndc_1;
    return _S1;
}

@vertex
fn cover(@builtin(vertex_index) v_0 : u32) -> Screen_0
{
    var _S2 : vec2<f32> = vec2<f32>(f32((((v_0 << (u32(1)))) & (u32(2)))), f32((v_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Screen_x24init_0(vec4<f32>(_S2, 0.5f, 1.0f), _S2);
}

fn extent_0( t_0 : texture_depth_multisampled_2d) -> vec2<i32>
{
    var w_1 : u32;
    var h_0 : u32;
    var n_0 : u32;
    {var dim = textureDimensions((t_0));((w_1)) = dim.x;((h_0)) = dim.y;((n_0)) = textureNumSamples((t_0));};
    return vec2<i32>(i32(w_1), i32(h_0));
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn distance_at_0( ndc_2 : vec2<f32>,  at_0 : vec2<i32>) -> f32
{
    var _S3 : f32 = (textureLoad((depths_0), (min(at_0, extent_0(depths_0) - vec2<i32>(i32(1)))), (i32(0))));
    var _S4 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S5 : vec4<f32> = Transform_apply_0(&(_S4), vec4<f32>(ndc_2, _S3, 1.0f));
    return min(distance(_S5.xyz / vec3<f32>(_S5.w), frame_0.eye_0.xyz), 400.0f);
}

fn hash2_0( p_1 : vec2<f32>) -> f32
{
    var q_0 : vec3<f32> = fract(p_1.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_1 : vec3<f32> = q_0 + vec3<f32>(dot(q_0, q_0.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_1.x + q_1.y) * q_1.z);
}

fn noise_0( p_2 : vec2<f32>) -> f32
{
    var _S6 : vec2<f32> = floor(p_2);
    var f_0 : vec2<f32> = fract(p_2);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S7 : f32 = f_1.x;
    return mix(mix(hash2_0(_S6), hash2_0(_S6 + vec2<f32>(1.0f, 0.0f)), _S7), mix(hash2_0(_S6 + vec2<f32>(0.0f, 1.0f)), hash2_0(_S6 + vec2<f32>(1.0f)), _S7), f_1.y);
}

struct SunPoint_0
{
     uv_0 : vec2<f32>,
     depth_0 : f32,
     edge_0 : f32,
};

fn sunPoint_0( p_3 : vec3<f32>) -> SunPoint_0
{
    var _S8 : Transform_std140_0 = frame_0.light_0;
    var _S9 : vec4<f32> = Transform_apply_0(&(_S8), vec4<f32>(p_3, 1.0f));
    var _S10 : vec3<f32> = _S9.xyz;
    var s_0 : SunPoint_0;
    s_0.uv_0 = _S10.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S11 : f32 = _S10.z;
    s_0.depth_0 = _S11;
    s_0.edge_0 = smoothstep(0.86000001430511475f, 0.98500001430511475f, max(abs(_S10.x), abs(_S10.y)));
    var _S12 : bool;
    if((_S11 <= 0.0f))
    {
        _S12 = true;
    }
    else
    {
        _S12 = (_S11 >= 1.0f);
    }
    if(_S12)
    {
        s_0.edge_0 = 1.0f;
    }
    return s_0;
}

fn figure_0( x_1 : f32,  v_1 : f32) -> f32
{
    var _S13 : f32 = abs(x_1);
    var _S14 : f32 = v_1 - 90.0f;
    var _S15 : vec2<f32> = vec2<f32>(_S13, _S14);
    if((_S13 > 74.0f))
    {
        return step(0.5f, fract((v_1 + 1.3999999761581421f * abs(_S13 - 77.0f)) / 6.0f));
    }
    if((_S13 > 72.5f))
    {
        return 1.0f;
    }
    if(((length(_S15 / vec2<f32>(3.5999999046325684f - 1.3999999761581421f * smoothstep(-6.0f, -26.0f, _S14), 25.0f) + vec2<f32>(0.0f, 0.15999999642372131f))) < 1.0f))
    {
        return step(0.34999999403953552f, fract(_S14 / 3.2000000476837158f));
    }
    var _S16 : f32 = _S14 - 18.0f;
    var _S17 : bool;
    if(((abs(_S13 - 2.0f - 0.020999999716877937f * _S16 * _S16)) < 0.89999997615814209f))
    {
        _S17 = (_S14 > 18.0f);
    }
    else
    {
        _S17 = false;
    }
    if(_S17)
    {
        _S17 = (_S14 < 44.0f);
    }
    else
    {
        _S17 = false;
    }
    if(_S17)
    {
        return 1.0f;
    }
    var _S18 : f32 = length(_S15);
    var _S19 : f32 = atan2(_S14, _S13);
    var _S20 : f32 = 68.0f * pow(max(cos((_S19 - 0.41999998688697815f) * 1.5499999523162842f), 0.0f), 0.41999998688697815f);
    var _S21 : f32 = 47.0f * pow(max(cos((_S19 + 0.77999997138977051f) * 1.4199999570846558f), 0.0f), 0.5f) * (1.0f + 0.05000000074505806f * sin(_S19 * 22.0f));
    var _S22 : bool = (_S18 < _S20);
    var _S23 : f32;
    if(_S22)
    {
        _S23 = _S20;
    }
    else
    {
        _S23 = _S21;
    }
    if((_S18 < _S23))
    {
        var _S24 : f32 = _S18 / _S23;
        var _S25 : vec2<f32>;
        if(_S22)
        {
            _S25 = vec2<f32>(37.0f, 17.0f);
        }
        else
        {
            _S25 = vec2<f32>(21.0f, -19.0f);
        }
        var _S26 : f32 = length(_S15 - _S25);
        if(_S22)
        {
            _S23 = 9.5f;
        }
        else
        {
            _S23 = 7.5f;
        }
        var _S27 : f32 = _S26 / _S23;
        if((_S27 < 1.0f))
        {
            return step(0.5f, fract(_S27 * 1.7000000476837158f + 0.34999999403953552f));
        }
        if((_S24 > 0.9100000262260437f))
        {
            return 1.0f;
        }
        if((_S24 > 0.85000002384185791f))
        {
            return 0.0f;
        }
        if((_S24 > 0.76999998092651367f))
        {
            return step(0.44999998807907104f, fract(_S19 * 13.0f));
        }
        if((_S24 > 0.72000002861022949f))
        {
            return 0.0f;
        }
        return step(0.17000000178813934f, abs(fract(_S19 * 5.1999998092651367f + 0.20000000298023224f) - 0.5f) * min(_S18 / 9.0f, 1.0f));
    }
    var _S28 : vec2<f32> = fract(vec2<f32>(x_1 / 14.0f + 0.5f * floor(v_1 / 12.0f), v_1 / 12.0f)) - vec2<f32>(0.5f);
    return step(abs(_S28.x) * 14.0f + abs(_S28.y) * 12.0f, 1.6000000238418579f);
}

fn open_light_0( p_4 : vec3<f32>) -> f32
{
    var _S29 : vec3<f32> = frame_0.sun_0.xyz;
    var _S30 : f32 = (0.44999998807907104f * p_4.z - p_4.y) / (_S29.y - 0.44999998807907104f * _S29.z);
    var _S31 : vec3<f32> = p_4 + _S29 * vec3<f32>(_S30);
    var _S32 : bool;
    if((_S30 < 0.15000000596046448f))
    {
        _S32 = true;
    }
    else
    {
        _S32 = ((_S31.z) < 0.0f);
    }
    if(_S32)
    {
        _S32 = true;
    }
    else
    {
        _S32 = ((_S31.z) > 20.0f);
    }
    if(_S32)
    {
        _S32 = true;
    }
    else
    {
        _S32 = ((abs(_S31.x)) > 80.0f);
    }
    if(_S32)
    {
        return 1.0f;
    }
    return mix(0.41999998688697815f, 0.9100000262260437f, mix(0.11999999731779099f, figure_0(_S31.x, loom_0.pick_0 * 0.10000000149011612f), loom_0.shed_0));
}

fn panes_0( p_5 : vec3<f32>) -> f32
{
    var _S33 : f32 = smoothstep(-20.0f, -40.0f, p_5.y);
    var _S34 : f32 = p_5.z;
    var _S35 : f32 = max(max(smoothstep(-3.0f, -16.0f, _S34), _S33), loom_0.broad_0);
    if((_S35 <= 0.0f))
    {
        return 1.0f;
    }
    var _S36 : vec3<f32> = frame_0.sun_0.xyz;
    var _S37 : vec3<f32> = p_5 + _S36 * vec3<f32>(((-300.0f - _S34) / _S36.z));
    return mix(1.0f, smoothstep(2.0f, 9.0f, abs(fract((_S37.x - 96.699996948242188f) / 150.0f) - 0.5f) * 150.0f) * smoothstep(2.5f, 11.0f, abs(fract((_S37.y - 118.5f) / 200.0f) - 0.5f) * 200.0f) * mix(1.0f, smoothstep(190.0f, 150.0f, abs(p_5.x)) * smoothstep(-200.0f, -160.0f, _S34) * smoothstep(150.0f, 110.0f, _S34), _S33), _S35);
}

fn map_light_0( p_6 : vec3<f32>,  wide_0 : bool) -> f32
{
    var _S38 : SunPoint_0 = sunPoint_0(p_6);
    var _S39 : f32 = panes_0(p_6);
    var _S40 : f32 = open_light_0(p_6) * _S39;
    var _S41 : f32 = max(loom_0.fine_0, loom_0.broad_0);
    var _S42 : bool;
    if(((_S38.edge_0) >= 1.0f))
    {
        _S42 = true;
    }
    else
    {
        _S42 = (_S41 <= 0.0f);
    }
    if(_S42)
    {
        return _S40;
    }
    var _S43 : f32 = frame_0.sun_0.w;
    var sum_0 : f32;
    if(wide_0)
    {
        var j_0 : i32 = i32(-1);
        sum_0 = 0.0f;
        loop
        {
            if((j_0 <= i32(1)))
            {
            }
            else
            {
                break;
            }
            var i_0 : i32 = i32(-1);
            loop
            {
                if((i_0 <= i32(1)))
                {
                }
                else
                {
                    break;
                }
                var sum_1 : f32 = sum_0 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S38.uv_0 + vec2<f32>(f32(i_0), f32(j_0)) * vec2<f32>(_S43) * vec2<f32>(1.25f)), (_S38.depth_0 - 0.00039999998989515007f)));
                i_0 = i_0 + i32(1);
                sum_0 = sum_1;
            }
            j_0 = j_0 + i32(1);
        }
        sum_0 = sum_0 / 9.0f;
    }
    else
    {
        sum_0 = (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S38.uv_0), (_S38.depth_0 - 0.00039999998989515007f)));
    }
    if(((loom_0.fine_0) > 0.0f))
    {
        sum_0 = sum_0 * _S39;
    }
    else
    {
        sum_0 = sum_0 * _S40;
    }
    return mix(sum_0, _S40, max(_S38.edge_0, 1.0f - _S41));
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn gather( _S44 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S45 : vec2<f32> = clip_2.xy;
    var _S46 : f32 = distance_at_0(_S44.ndc_3, vec2<i32>(_S45) * vec2<i32>(i32(2)));
    var _S47 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S48 : vec4<f32> = Transform_apply_0(&(_S47), vec4<f32>(_S44.ndc_3, 0.5f, 1.0f));
    var _S49 : vec3<f32> = normalize(_S48.xyz / vec3<f32>(_S48.w) - frame_0.eye_0.xyz);
    var _S50 : f32 = min(_S46, 95.0f);
    var _S51 : f32 = fract(52.982917785644531f * fract(dot(_S45, vec2<f32>(0.067110560834407806f, 0.0058371499180793762f))));
    var last_0 : f32 = 0.0f;
    var i_1 : f32 = 0.0f;
    var sum_2 : f32 = 0.0f;
    loop
    {
        if((i_1 < 56.0f))
        {
        }
        else
        {
            break;
        }
        var _S52 : f32 = (i_1 + _S51) / 56.0f;
        var _S53 : f32 = _S50 * _S52 * (0.34999999403953552f + 0.64999997615814209f * _S52);
        var _S54 : f32 = i_1 + 1.0f;
        var _S55 : f32 = _S50 * (_S54 / 56.0f) * (0.34999999403953552f + 0.64999997615814209f * _S54 / 56.0f);
        var _S56 : vec3<f32> = frame_0.eye_0.xyz + _S49 * vec3<f32>(_S53);
        var _S57 : f32 = _S56.z;
        var sum_3 : f32 = sum_2 + map_light_0(_S56, false) * mix(0.05000000074505806f + 0.5f * loom_0.broad_0, 1.3500000238418579f, smoothstep(-2.0f, 0.5f, 0.44999998807907104f * _S57 - abs(_S56.y)) * step(0.0f, _S57) * step(_S57, 24.0f)) * (loom_0.haze_0 * (0.55000001192092896f + 0.89999997615814209f * noise_0(_S56.xy * vec2<f32>(0.2199999988079071f) + vec2<f32>(_S57 * 0.17000000178813934f, loom_0.seconds_0 * 0.05000000074505806f)))) * (_S55 - last_0) * exp(- _S53 * loom_0.haze_0);
        last_0 = _S55;
        i_1 = _S54;
        sum_2 = sum_3;
    }
    var _S58 : pixelOutput_0 = pixelOutput_0( vec4<f32>(frame_0.directLight_0.xyz * vec3<f32>(1.0f, 0.92000001668930054f, 0.80000001192092896f) * vec3<f32>(sum_2) * vec3<f32>((0.61559998989105225f / pow(1.3844000101089478f - 1.2400000095367432f * dot(_S49, frame_0.sun_0.xyz), 1.5f) * 0.2199999988079071f + 0.10000000149011612f)), _S46) );
    return _S58;
}

fn extent_1( t_1 : texture_2d<f32>) -> vec2<i32>
{
    var w_2 : u32;
    var h_1 : u32;
    {var dim = textureDimensions((t_1));((w_2)) = dim.x;((h_1)) = dim.y;};
    return vec2<i32>(i32(w_2), i32(h_1));
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn mingle( _S59 : pixelInput_1, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_1
{
    var _S60 : vec2<f32> = clip_3.xy;
    var _S61 : vec2<i32> = vec2<i32>(_S60);
    var _S62 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S61), u32(0)));
    var _S63 : vec4<f32> = (textureLoad((source_0), ((_S62)).xy, ((_S62)).z));
    var _S64 : f32 = distance_at_0(_S59.ndc_4, _S61);
    var _S65 : vec2<i32> = extent_1(hazy_0);
    var _S66 : vec2<i32> = vec2<i32>(floor((_S60 - vec2<f32>(1.0f)) * vec2<f32>(0.5f)));
    var _S67 : vec4<f32> = vec4<f32>(0.0f);
    var j_1 : i32 = i32(-2);
    var sum_4 : vec4<f32> = _S67;
    loop
    {
        if((j_1 <= i32(3)))
        {
        }
        else
        {
            break;
        }
        var i_2 : i32 = i32(-2);
        loop
        {
            if((i_2 <= i32(3)))
            {
            }
            else
            {
                break;
            }
            var _S68 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(clamp(_S66 + vec2<i32>(i_2, j_1), vec2<i32>(i32(0)), _S65 - vec2<i32>(i32(1)))), u32(0)));
            var _S69 : vec4<f32> = (textureLoad((hazy_0), ((_S68)).xy, ((_S68)).z));
            var _S70 : f32 = min(_S64, 95.0f);
            var sum_5 : vec4<f32> = sum_4 + vec4<f32>(_S69.xyz, 1.0f) * vec4<f32>((1.0f / (0.019999999552965164f + abs(min(_S69.w, 95.0f) - _S70) / max(_S70, 1.0f))));
            i_2 = i_2 + i32(1);
            sum_4 = sum_5;
        }
        j_1 = j_1 + i32(1);
    }
    var _S71 : pixelOutput_1 = pixelOutput_1( vec4<f32>(_S63.xyz * vec3<f32>(exp(- min(_S64, 160.0f) * loom_0.haze_0)) + sum_4.xyz / vec3<f32>(sum_4.w), _S63.w) );
    return _S71;
}
