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
@binding(6) @group(1) var small_0 : texture_2d_array<f32>;

@binding(7) @group(1) var repeat_0 : sampler;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

struct Lamp_std430_0
{
    @align(16) at_0 : vec3<f32>,
    @align(4) reach_0 : f32,
    @align(16) colour_0 : vec3<f32>,
    @align(4) spare_0 : f32,
};

@binding(2) @group(1) var<storage, read> lamps_0 : array<Lamp_std430_0>;

struct Placed_std430_0
{
    @align(16) at_1 : vec3<f32>,
    @align(4) yaw_0 : f32,
    @align(16) size_0 : f32,
    @align(4) stare_0 : u32,
    @align(8) called_0 : u32,
    @align(4) seed_0 : u32,
    @align(16) step_0 : vec2<f32>,
    @align(8) spare_1 : vec2<f32>,
};

@binding(0) @group(1) var<storage, read> crowd_0 : array<Placed_std430_0>;

struct Transform_std430_0
{
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
};

@binding(1) @group(1) var<storage, read> bones_0 : array<Transform_std430_0>;

@binding(5) @group(1) var large_0 : texture_2d_array<f32>;

struct Emitter_std430_0
{
    @align(16) at_2 : vec3<f32>,
    @align(4) born_0 : f32,
    @align(16) dir_0 : vec3<f32>,
    @align(4) kind_0 : u32,
    @align(16) colour_1 : vec3<f32>,
    @align(4) size_1 : f32,
    @align(16) spread_0 : f32,
    @align(4) speed_0 : f32,
    @align(8) life_0 : f32,
    @align(4) again_0 : f32,
};

@binding(4) @group(1) var<storage, read> emitters_0 : array<Emitter_std430_0>;

@binding(0) @group(2) var plate_0 : texture_2d<f32>;

@binding(3) @group(1) var<storage, read> holes_0 : array<vec4<f32>>;

@binding(2) @group(2) var smooth_0 : sampler;

@binding(1) @group(2) var halo_0 : texture_2d<f32>;

const square_0 : array<vec2<f32>, i32(6)> = array<vec2<f32>, i32(6)>( vec2<f32>(-1.0f, -1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(1.0f, 1.0f) );
const shape_0 : array<vec2<f32>, i32(9)> = array<vec2<f32>, i32(9)>( vec2<f32>(-1.0f, 0.0f), vec2<f32>(1.0f, 0.0f), vec2<f32>(-0.69999998807907104f, 0.5f), vec2<f32>(-0.69999998807907104f, 0.5f), vec2<f32>(1.0f, 0.0f), vec2<f32>(0.69999998807907104f, 0.5f), vec2<f32>(-0.69999998807907104f, 0.5f), vec2<f32>(0.69999998807907104f, 0.5f), vec2<f32>(0.0f, 1.0f) );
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
    return Screen_x24init_0(vec4<f32>(_S2, 1.0f, 1.0f), _S2);
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std430_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn Transform_apply_1( this_1 : ptr<function, Transform_std140_0>,  p_1 : vec4<f32>) -> vec4<f32>
{
    return (*this_1).x_0 * vec4<f32>(p_1.x) + (*this_1).y_0 * vec4<f32>(p_1.y) + (*this_1).z_0 * vec4<f32>(p_1.z) + (*this_1).w_0 * vec4<f32>(p_1.w);
}

fn ray_0( ndc_2 : vec2<f32>) -> vec3<f32>
{
    var _S3 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S4 : vec4<f32> = Transform_apply_1(&(_S3), vec4<f32>(ndc_2, 1.0f, 1.0f));
    return normalize(_S4.xyz - frame_0.eye_0.xyz * vec3<f32>(_S4.w));
}

fn heaven_0( d_0 : vec3<f32>) -> vec3<f32>
{
    var _S5 : f32 = saturate(d_0.y);
    return mix(vec3<f32>(0.026000000536441803f, 0.05000000074505806f, 0.061999998986721039f), vec3<f32>(0.0035000001080334187f, 0.0070000002160668373f, 0.018999999389052391f), vec3<f32>(smoothstep(0.0f, 0.34000000357627869f, _S5))) + vec3<f32>(0.029999999329447746f, 0.0099999997764825821f, 0.0040000001899898052f) * vec3<f32>(exp(-11.0f * _S5));
}

fn mixed_0( n_0 : u32) -> u32
{
    var _S6 : u32 = ((n_0 ^ (((n_0 >> (u32(16))))))) * u32(73244475);
    var _S7 : u32 = ((_S6 ^ (((_S6 >> (u32(16))))))) * u32(73244475);
    return (_S7 ^ (((_S7 >> (u32(16))))));
}

fn unit_0( n_1 : ptr<function, u32>) -> f32
{
    var _S8 : u32 = mixed_0((*n_1) + u32(2654435769));
    (*n_1) = _S8;
    return f32((_S8 >> (u32(8)))) / 1.6777216e+07f;
}

fn grain_0( q_0 : vec3<f32>) -> f32
{
    var _S9 : vec3<i32> = vec3<i32>(floor(q_0));
    var f_0 : vec3<f32> = fract(q_0);
    var f_1 : vec3<f32> = f_0 * f_0 * (vec3<f32>(3.0f) - vec3<f32>(2.0f) * f_0);
    var r_0 : array<f32, i32(8)>;
    var _S10 : f32 = f32(((mixed_0(((((u32(_S9.x) * u32(73856093)) ^ ((u32(_S9.y) * u32(19349663))))) ^ ((u32(_S9.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(0)] = _S10;
    var _S11 : vec3<i32> = _S9 + vec3<i32>(i32(1), i32(0), i32(0));
    var _S12 : f32 = f32(((mixed_0(((((u32(_S11.x) * u32(73856093)) ^ ((u32(_S11.y) * u32(19349663))))) ^ ((u32(_S11.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(1)] = _S12;
    var _S13 : vec3<i32> = _S9 + vec3<i32>(i32(0), i32(1), i32(0));
    var _S14 : f32 = f32(((mixed_0(((((u32(_S13.x) * u32(73856093)) ^ ((u32(_S13.y) * u32(19349663))))) ^ ((u32(_S13.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(2)] = _S14;
    var _S15 : vec3<i32> = _S9 + vec3<i32>(i32(1), i32(1), i32(0));
    var _S16 : f32 = f32(((mixed_0(((((u32(_S15.x) * u32(73856093)) ^ ((u32(_S15.y) * u32(19349663))))) ^ ((u32(_S15.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(3)] = _S16;
    var _S17 : vec3<i32> = _S9 + vec3<i32>(i32(0), i32(0), i32(1));
    var _S18 : f32 = f32(((mixed_0(((((u32(_S17.x) * u32(73856093)) ^ ((u32(_S17.y) * u32(19349663))))) ^ ((u32(_S17.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(4)] = _S18;
    var _S19 : vec3<i32> = _S9 + vec3<i32>(i32(1), i32(0), i32(1));
    var _S20 : f32 = f32(((mixed_0(((((u32(_S19.x) * u32(73856093)) ^ ((u32(_S19.y) * u32(19349663))))) ^ ((u32(_S19.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(5)] = _S20;
    var _S21 : vec3<i32> = _S9 + vec3<i32>(i32(0), i32(1), i32(1));
    var _S22 : f32 = f32(((mixed_0(((((u32(_S21.x) * u32(73856093)) ^ ((u32(_S21.y) * u32(19349663))))) ^ ((u32(_S21.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(6)] = _S22;
    var _S23 : vec3<i32> = _S9 + vec3<i32>(i32(1), i32(1), i32(1));
    var _S24 : f32 = f32(((mixed_0(((((u32(_S23.x) * u32(73856093)) ^ ((u32(_S23.y) * u32(19349663))))) ^ ((u32(_S23.z) * u32(83492791)))))) >> (u32(8)))) / 1.6777216e+07f;
    r_0[i32(7)] = _S24;
    var _S25 : vec4<f32> = mix(vec4<f32>(_S10, _S14, _S18, _S22), vec4<f32>(_S12, _S16, _S20, _S24), vec4<f32>(f_1.x));
    var _S26 : vec2<f32> = mix(_S25.xz, _S25.yw, vec2<f32>(f_1.y));
    return mix(_S26.x, _S26.y, f_1.z);
}

fn cloud_0( q_1 : vec3<f32>) -> f32
{
    return 0.5f * grain_0(q_1) + 0.27000001072883606f * grain_0(q_1 * vec3<f32>(2.0999999046325684f) + vec3<f32>(7.0f)) + 0.15000000596046448f * grain_0(q_1 * vec3<f32>(4.3000001907348633f) + vec3<f32>(3.0f)) + 0.079999998211860657f * grain_0(q_1 * vec3<f32>(8.6999998092651367f));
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
fn sky( _S27 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S28 : vec3<f32> = ray_0(_S27.ndc_3);
    var c_0 : vec3<f32> = heaven_0(_S28);
    var _S29 : f32 = _S28.y;
    var c_1 : vec3<f32>;
    if((_S29 > -0.019999999552965164f))
    {
        var _S30 : vec3<f32> = _S28 * vec3<f32>(170.0f);
        var _S31 : vec3<f32> = floor(_S30);
        var n_2 : u32 = mixed_0(((((u32(i32(_S31.x)) * u32(73856093)) ^ ((u32(i32(_S31.y)) * u32(19349663))))) ^ ((u32(i32(_S31.z)) * u32(83492791)))));
        var _S32 : f32 = unit_0(&(n_2));
        var _S33 : f32 = step(0.98500001430511475f, _S32) * smoothstep(0.41999998688697815f, 0.05000000074505806f, length(fract(_S30) - vec3<f32>(0.5f)));
        var _S34 : f32 = unit_0(&(n_2));
        var _S35 : f32 = dot(_S28, normalize(vec3<f32>(-0.27000001072883606f, 0.10499999672174454f, 0.95999997854232788f)));
        var _S36 : f32 = smoothstep(0.99835002422332764f, 0.99849998950958252f, _S35);
        var _S37 : f32 = saturate(_S35);
        var c_2 : vec3<f32> = mix(mix(c_0 + vec3<f32>((_S33 * (0.11999999731779099f + 0.69999998807907104f * _S34) * (0.69999998807907104f + 0.30000001192092896f * sin(frame_0.motion_0.x * 3.0f + _S32 * 900.0f)))), vec3<f32>(1.0f, 0.93000000715255737f, 0.74000000953674316f) * vec3<f32>((0.44999998807907104f + 1.1000000238418579f * cloud_0(_S28 * vec3<f32>(38.0f)))), vec3<f32>(_S36)) + mix(vec3<f32>(0.5f, 0.6600000262260437f, 1.0f), vec3<f32>(1.0f, 0.85000002384185791f, 0.60000002384185791f), vec3<f32>(0.40000000596046448f)) * vec3<f32>((0.15999999642372131f * pow(_S37, 220.0f) + 0.045000001788139343f * pow(_S37, 14.0f))), vec3<f32>(0.016000000759959221f, 0.026000000536441803f, 0.041999999433755875f) * vec3<f32>((0.34999999403953552f + 1.6000000238418579f * pow(_S37, 6.0f))) + vec3<f32>(0.019999999552965164f, 0.0070000002160668373f, 0.0030000000260770321f) * vec3<f32>(exp(-5.0f * _S29)), vec3<f32>((smoothstep(0.43999999761581421f, 0.77999997138977051f, cloud_0(vec3<f32>(_S28.xz / vec2<f32>((_S29 + 0.15999999642372131f)) * vec2<f32>(1.1000000238418579f) + vec2<f32>((frame_0.motion_0.x * 0.012000000104308128f)), frame_0.motion_0.x * 0.0099999997764825821f))) * 0.87999999523162842f * (1.0f - 0.60000002384185791f * _S36))));
        var _S38 : f32 = atan2(_S28.x, _S28.z);
        var _S39 : f32 = 0.012000000104308128f + 0.054999999701976776f * cloud_0(vec3<f32>(_S38 * 2.5999999046325684f, 4.0f, 1.0f));
        var _S40 : f32 = 0.0040000001899898052f + 0.029999999329447746f * cloud_0(vec3<f32>(_S38 * 6.0f, 9.0f, 1.0f));
        c_1 = mix(mix(c_2, mix(vec3<f32>(0.010999999940395355f, 0.020999999716877937f, 0.032999999821186066f), c_2, vec3<f32>(0.34999999403953552f)), vec3<f32>(smoothstep(_S39 + 0.0017999999690800905f, _S39, _S29))), vec3<f32>(0.010999999940395355f, 0.020999999716877937f, 0.032999999821186066f) * vec3<f32>(0.55000001192092896f), vec3<f32>(smoothstep(_S40 + 0.0017999999690800905f, _S40, _S29)));
    }
    else
    {
        c_1 = c_0;
    }
    var _S41 : pixelOutput_0 = pixelOutput_0( vec4<f32>(c_1, 0.0f) );
    return _S41;
}

fn pigment_0( word_0 : u32) -> vec3<f32>
{
    var _S42 : vec3<f32> = vec3<f32>(f32((((word_0 >> (u32(16)))) & (u32(255)))), f32((((word_0 >> (u32(8)))) & (u32(255)))), f32((word_0 & (u32(255))))) / vec3<f32>(255.0f);
    return _S42 * _S42;
}

struct Surface_0
{
    @builtin(position) clip_3 : vec4<f32>,
    @location(0) p_2 : vec3<f32>,
    @interpolate(flat) @location(1) ink_0 : vec4<f32>,
};

fn Surface_x24init_0( clip_4 : vec4<f32>,  p_3 : vec3<f32>,  ink_1 : vec4<f32>) -> Surface_0
{
    var _S43 : Surface_0;
    _S43.clip_3 = clip_4;
    _S43.p_2 = p_3;
    _S43.ink_0 = ink_1;
    return _S43;
}

struct vertexInput_0
{
    @location(0) p_4 : vec3<f32>,
    @interpolate(flat) @location(1) colour_2 : u32,
};

@vertex
fn place( _S44 : vertexInput_0) -> Surface_0
{
    var _S45 : Transform_std140_0 = frame_0.camera_0;
    var _S46 : vec4<f32> = Transform_apply_1(&(_S45), vec4<f32>(_S44.p_4, 1.0f));
    return Surface_x24init_0(_S46, _S44.p_4, vec4<f32>(pigment_0(_S44.colour_2), f32(((_S44.colour_2) >> (u32(24))))));
}

struct vertexOutput_0
{
    @builtin(position) output_1 : vec4<f32>,
};

struct vertexInput_1
{
    @location(0) p_5 : vec3<f32>,
    @interpolate(flat) @location(1) colour_3 : u32,
};

@vertex
fn placeSun( _S47 : vertexInput_1) -> vertexOutput_0
{
    var _S48 : Transform_std140_0 = frame_0.light_0;
    var _S49 : vec4<f32> = Transform_apply_1(&(_S48), vec4<f32>(_S47.p_5, 1.0f));
    var _S50 : vertexOutput_0 = vertexOutput_0( _S49 );
    return _S50;
}

struct Skin_0
{
     p_6 : vec3<f32>,
     n_3 : vec3<f32>,
     colour_4 : vec3<f32>,
     metal_0 : f32,
     gloss_0 : f32,
     glow_0 : vec3<f32>,
};

fn Skin_x24init_0( p_7 : vec3<f32>,  n_4 : vec3<f32>,  colour_5 : vec3<f32>,  metal_1 : f32,  gloss_1 : f32,  glow_1 : vec3<f32>) -> Skin_0
{
    var _S51 : Skin_0;
    _S51.p_6 = p_7;
    _S51.n_3 = n_4;
    _S51.colour_4 = colour_5;
    _S51.metal_0 = metal_1;
    _S51.gloss_0 = gloss_1;
    _S51.glow_0 = glow_1;
    return _S51;
}

fn seen_0( p_8 : vec3<f32>,  c_3 : vec3<f32>) -> vec4<f32>
{
    return vec4<f32>(mix(c_3, vec3<f32>(0.010999999940395355f, 0.020999999716877937f, 0.032999999821186066f) + vec3<f32>(0.0099999997764825821f, 0.0060000000521540642f, 0.0040000001899898052f), vec3<f32>(saturate(smoothstep(12.0f, 34.0f, length(p_8.xz)) * 0.94999998807907104f))), 1.0f / max(length(frame_0.eye_0.xyz - p_8), 0.05000000074505806f));
}

fn luma_0( c_4 : vec3<f32>) -> f32
{
    return dot(c_4, vec3<f32>(0.30000001192092896f, 0.5899999737739563f, 0.10999999940395355f));
}

fn embers_0( q_2 : vec2<f32>,  t_0 : f32) -> vec3<f32>
{
    var _S52 : f32 = smoothstep(2.9000000953674316f, 0.30000001192092896f, frame_0.eye_0.y);
    return mix(vec3<f32>(1.0f, 0.20000000298023224f, 0.028000000864267349f) * vec3<f32>(mix(0.80000001192092896f, 0.44999998807907104f, _S52)), vec3<f32>(1.0f, 0.46000000834465027f, 0.11999999731779099f) * vec3<f32>(mix(1.2000000476837158f, 2.4000000953674316f, _S52)), vec3<f32>(smoothstep(0.40000000596046448f, 0.74000000953674316f, cloud_0(vec3<f32>(q_2 * vec2<f32>(1.6000000238418579f) + vec2<f32>((cloud_0(vec3<f32>(q_2 * vec2<f32>(0.55000001192092896f), t_0 * 0.34999999403953552f)) * 2.0f)), t_0 * 0.60000002384185791f + 9.0f)))));
}

fn visibility_0( p_9 : vec3<f32>,  n_5 : vec3<f32>) -> f32
{
    var _S53 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S54 : f32 = dot(n_5, frame_0.sun_0.xyz);
    var _S55 : bool;
    if(_S53)
    {
        _S55 = (_S54 < 0.0f);
    }
    else
    {
        _S55 = false;
    }
    var _S56 : vec3<f32>;
    if(_S55)
    {
        _S56 = - n_5;
    }
    else
    {
        _S56 = n_5;
    }
    var _S57 : Transform_std140_0 = frame_0.light_0;
    var _S58 : vec4<f32> = Transform_apply_1(&(_S57), vec4<f32>(p_9 + vec3<f32>(0.018999999389052391f) * _S56, 1.0f));
    var _S59 : vec2<f32> = _S58.xy;
    var _S60 : vec2<f32> = _S59 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S59)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S55 = true;
    }
    else
    {
        _S55 = ((_S58.z) <= 0.0f);
    }
    if(_S55)
    {
        _S55 = true;
    }
    else
    {
        _S55 = ((_S58.z) >= 1.0f);
    }
    if(_S55)
    {
        return 1.0f;
    }
    var _S61 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S53)
    {
        var _S62 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S63 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S56, _S62), - dot(_S56, _S63)) / vec2<f32>(dot(_S62, _S62), dot(_S63, _S63)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S54))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S61;
    }
    var _S64 : f32 = _S58.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S60), (_S64 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn below_0( y_1 : f32) -> f32
{
    return mix(0.34999999403953552f, 1.7000000476837158f, smoothstep(0.0f, -26.0f, y_1));
}

fn shine_0( s_0 : Skin_0) -> vec3<f32>
{
    var _S65 : vec3<f32> = normalize(frame_0.eye_0.xyz - s_0.p_6);
    var _S66 : f32 = dot(s_0.n_3, _S65);
    var n_6 : vec3<f32>;
    if((_S66 < 0.0f))
    {
        n_6 = normalize(s_0.n_3 - _S65 * vec3<f32>(_S66) * vec3<f32>(1.0199999809265137f));
    }
    else
    {
        n_6 = s_0.n_3;
    }
    var _S67 : f32 = s_0.p_6.y;
    var _S68 : f32 = saturate(- _S67 * 0.44999998807907104f);
    var _S69 : f32 = 1.0f - _S68;
    var _S70 : vec3<f32> = s_0.colour_4 * vec3<f32>((1.0f - 0.75f * s_0.metal_0));
    var _S71 : vec3<f32> = mix(vec3<f32>(0.035000000149011612f), s_0.colour_4, vec3<f32>(s_0.metal_0));
    var _S72 : f32 = n_6.y;
    var _S73 : f32 = 0.5f + 0.5f * _S72;
    var _S74 : vec3<f32> = vec3<f32>((saturate(dot(n_6, frame_0.sun_0.xyz)) * visibility_0(s_0.p_6, n_6) * _S69));
    var c_5 : vec3<f32> = _S70 * (_S74 * vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * vec3<f32>(0.62000000476837158f) + mix(vec3<f32>(0.017999999225139618f, 0.014999999664723873f, 0.02199999988079071f), vec3<f32>(0.034000001847743988f, 0.05000000074505806f, 0.085000000894069672f), vec3<f32>(_S73)) * vec3<f32>((1.0f - 0.60000002384185791f * _S68)));
    var _S75 : f32 = smoothstep(9.5f, 8.6000003814697266f, length(s_0.p_6.xz));
    var _S76 : f32;
    if((_S67 < -0.34999999403953552f))
    {
        _S76 = below_0(_S67);
    }
    else
    {
        _S76 = 0.34999999403953552f * smoothstep(2.5999999046325684f, -0.34999999403953552f, _S67);
    }
    var _S77 : vec3<f32> = vec3<f32>((_S75 * _S76));
    var _S78 : vec3<f32> = reflect(- _S65, n_6);
    var _S79 : f32 = mix(9.0f, 70.0f, s_0.gloss_0);
    var c_6 : vec3<f32> = c_5 + _S70 * vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S77 * vec3<f32>((0.2199999988079071f + 0.94999998807907104f * saturate(- _S72 * 0.85000002384185791f + 0.15000000596046448f))) + _S71 * (heaven_0(_S78) * vec3<f32>(2.2000000476837158f) + vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S77 * vec3<f32>(1.2999999523162842f) * vec3<f32>(saturate(- _S78.y))) + _S71 * vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * _S74 * vec3<f32>(pow(saturate(dot(_S78, frame_0.sun_0.xyz)), _S79)) * vec3<f32>((1.0f + _S79 * 0.10000000149011612f));
    var i_0 : i32 = i32(0);
    var c_7 : vec3<f32> = c_6;
    loop
    {
        if((i_0 < i32(14)))
        {
        }
        else
        {
            break;
        }
        var _S80 : Lamp_std430_0 = lamps_0[i_0];
        if(((_S80.reach_0) <= 0.0f))
        {
            break;
        }
        var _S81 : vec3<f32> = _S80.at_0 - s_0.p_6;
        var _S82 : f32 = length(_S81);
        var _S83 : f32 = saturate(1.0f - _S82 / (_S80.reach_0 * 2.2000000476837158f));
        if((_S83 <= 0.0f))
        {
            i_0 = i_0 + i32(1);
            continue;
        }
        var _S84 : vec3<f32> = _S81 / vec3<f32>(max(_S82, 0.05000000074505806f));
        c_7 = c_7 + _S80.colour_0 * vec3<f32>((_S83 * _S83 / (1.0f + _S82 * _S82 * 3.2000000476837158f / _S80.reach_0))) * (_S70 * vec3<f32>(saturate(dot(n_6, _S84) * 0.80000001192092896f + 0.20000000298023224f)) + _S71 * vec3<f32>(pow(saturate(dot(_S78, _S84)), _S79 * 0.60000002384185791f)) * vec3<f32>((1.0f + _S79 * 0.070000000298023224f)));
        i_0 = i_0 + i32(1);
    }
    return c_7 + vec3<f32>(pow(1.0f - saturate(dot(n_6, _S65)), 3.5f)) * vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * vec3<f32>((0.05000000074505806f + 0.10000000149011612f * _S73)) * vec3<f32>(_S69) * vec3<f32>((0.40000000596046448f + luma_0(s_0.colour_4))) + s_0.glow_0;
}

struct pixelOutput_1
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) p_10 : vec3<f32>,
    @interpolate(flat) @location(1) ink_2 : vec4<f32>,
};

@fragment
fn solid( _S85 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_1
{
    var _S86 : i32 = i32(_S85.ink_2.w + 0.5f);
    var n_7 : vec3<f32> = normalize(cross(dpdx(_S85.p_10), dpdy(_S85.p_10)) + vec3<f32>(9.99999993922529029e-09f, 0.0f, 0.0f));
    var _S87 : f32;
    if(((dot(n_7, normalize(frame_0.eye_0.xyz - _S85.p_10))) < 0.0f))
    {
        _S87 = -1.0f;
    }
    else
    {
        _S87 = 1.0f;
    }
    var n_8 : vec3<f32> = n_7 * vec3<f32>(_S87);
    var _S88 : f32 = _S85.p_10.x;
    var _S89 : f32 = _S85.p_10.z;
    var _S90 : f32 = atan2(_S88, _S89);
    var _S91 : vec2<f32> = _S85.p_10.xz;
    var _S92 : vec3<f32> = vec3<f32>(_S91 * vec2<f32>(0.18999999761581421f), 7.0f);
    var _S93 : vec2<f32> = dpdx(_S91);
    var _S94 : vec2<f32> = dpdy(_S91);
    var _S95 : f32 = max(dot(_S91, _S91), 0.0099999997764825821f);
    var _S96 : f32 = _S85.p_10.y;
    var _S97 : vec2<f32> = vec2<f32>(1.4323945045471191f * (_S89 * _S93.x - _S88 * _S93.y) / _S95, -0.1550000011920929f * dpdx(_S96));
    var _S98 : vec2<f32> = vec2<f32>(1.4323945045471191f * (_S89 * _S94.x - _S88 * _S94.y) / _S95, -0.1550000011920929f * dpdy(_S96));
    var _S99 : vec2<f32> = vec2<f32>(_S90 * 1.4323945045471191f, - _S96 * 0.1550000011920929f);
    var _S100 : vec3<f32> = vec3<f32>(_S99, 6.0f);
    var _S101 : vec4<f32> = (textureSampleGrad((small_0), (repeat_0), ((_S100)).xy, i32(((_S100)).z), (_S97), (_S98)));
    var _S102 : vec3<f32> = vec3<f32>(_S99 + vec2<f32>(0.0040000001899898052f, 0.0f), 6.0f);
    var _S103 : f32 = (textureSampleGrad((small_0), (repeat_0), ((_S102)).xy, i32(((_S102)).z), (_S97), (_S98))).w;
    var _S104 : vec3<f32> = vec3<f32>(_S99 + vec2<f32>(0.0f, 0.0040000001899898052f), 6.0f);
    var _S105 : f32 = (textureSampleGrad((small_0), (repeat_0), ((_S104)).xy, i32(((_S104)).z), (_S97), (_S98))).w;
    var _S106 : vec4<f32> = (textureSample((small_0), (repeat_0), ((_S92)).xy, i32(((_S92)).z)));
    var _S107 : vec3<f32> = vec3<f32>(_S92.yx * vec2<f32>(0.37000000476837158f) + vec2<f32>(0.30000001192092896f), 7.0f);
    var _S108 : vec4<f32> = (textureSample((small_0), (repeat_0), ((_S107)).xy, i32(((_S107)).z)));
    var _S109 : vec3<f32> = _S85.ink_2.xyz;
    var s_1 : Skin_0 = Skin_x24init_0(_S85.p_10, n_8, _S109, 0.0f, 0.20000000298023224f, vec3<f32>(0.0f));
    if(_S86 == i32(1))
    {
        var _S110 : pixelOutput_1 = pixelOutput_1( seen_0(_S85.p_10, _S109 * vec3<f32>(2.2000000476837158f)) );
        return _S110;
    }
    if(_S86 == i32(2))
    {
        var _S111 : vec3<f32> = - vec3<f32>(_S88, 0.0f, _S89) / vec3<f32>(max(length(_S91), 0.10000000149011612f));
        var _S112 : f32 = _S101.w;
        s_1.n_3 = normalize(_S111 + (vec3<f32>(- _S111.z, 0.0f, _S111.x) * vec3<f32>((_S103 - _S112)) + vec3<f32>(0.0f, -1.0f, 0.0f) * vec3<f32>((_S105 - _S112))) * vec3<f32>(2.4000000953674316f));
        s_1.colour_4 = _S101.xyz * vec3<f32>(1.5f) + vec3<f32>(0.0099999997764825821f);
        var _S113 : f32 = smoothstep(0.20000000298023224f, -27.0f, _S96 - min(frame_0.eye_0.y + 1.0f, 0.0f));
        var _S114 : f32 = smoothstep(2.9000000953674316f, 0.30000001192092896f, frame_0.eye_0.y);
        var _S115 : f32 = smoothstep(0.41999998688697815f, 0.05000000074505806f, _S112);
        var _S116 : vec3<f32> = vec3<f32>((0.72000002861022949f + 0.55000001192092896f * cloud_0(vec3<f32>(_S90 * 5.0f, _S96 * 0.34999999403953552f - frame_0.motion_0.x * 1.6000000238418579f, frame_0.motion_0.x * 0.30000001192092896f))));
        s_1.glow_0 = mix(vec3<f32>(1.0f, 0.20999999344348907f, 0.028000000864267349f) * vec3<f32>(0.94999998807907104f), vec3<f32>(1.0f, 0.30000001192092896f, 0.05000000074505806f) * vec3<f32>(1.0499999523162842f), vec3<f32>(_S113)) * vec3<f32>(mix(1.0f, mix(0.10000000149011612f, 1.1000000238418579f, _S113 * _S113), _S114)) * _S116 * vec3<f32>((0.15999999642372131f + _S112 * _S112 * 1.25f + _S115 * (0.34999999403953552f + 1.1000000238418579f * _S113))) * vec3<f32>(mix(1.0f, 0.62000000476837158f, _S114)) + vec3<f32>((_S114 * _S115)) * vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S116 * vec3<f32>((0.25f + 0.89999997615814209f * _S113)) + vec3<f32>(0.10000000149011612f, 1.0f, 0.30000001192092896f) * vec3<f32>(smoothstep(0.090000003576278687f, 0.0f, abs(fract(_S96 * 0.25f + 0.5f) - 0.5f) * 4.0f)) * vec3<f32>(step(0.34999999403953552f, fract(_S90 * 24.0f))) * vec3<f32>(0.89999997615814209f) * vec3<f32>(smoothstep(-1.5f, -3.0f, _S96));
    }
    else
    {
        if(_S86 == i32(3))
        {
            var _S117 : vec3<f32> = _S106.xyz;
            var _S118 : f32 = _S108.w;
            var _S119 : vec3<f32> = vec3<f32>((0.5f + _S118));
            var _S120 : vec3<f32> = vec3<f32>(0.80000001192092896f);
            s_1.colour_4 = mix(mix(vec3<f32>(luma_0(_S117)), _S117, vec3<f32>(0.37999999523162842f)) * vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.34000000357627869f) * _S119, vec3<f32>(0.10000000149011612f, 0.071999996900558472f, 0.052000001072883606f) * _S119, vec3<f32>((smoothstep(11.600000381469727f, 9.1999998092651367f, length(_S91)) * 0.80000001192092896f * smoothstep(0.25f, 0.69999998807907104f, _S118 + 0.20000000298023224f)))) * _S120;
            var _S121 : f32 = _S106.w;
            s_1.n_3 = normalize(n_8 + vec3<f32>(dpdx(_S121), 0.0f, dpdy(_S121)) * _S120);
        }
        else
        {
            if(_S86 == i32(4))
            {
                var _S122 : pixelOutput_1 = pixelOutput_1( seen_0(_S85.p_10, embers_0(_S91, frame_0.motion_0.x)) );
                return _S122;
            }
            else
            {
                if(_S86 == i32(5))
                {
                    s_1.metal_0 = 0.80000001192092896f;
                    s_1.gloss_0 = 0.40000000596046448f;
                    s_1.glow_0 = vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * vec3<f32>(saturate((_S96 - 1.0499999523162842f) * 4.0f)) * vec3<f32>(0.5f);
                }
            }
        }
    }
    var _S123 : pixelOutput_1 = pixelOutput_1( seen_0(_S85.p_10, shine_0(s_1)) );
    return _S123;
}

fn turned_0( p_11 : vec3<f32>,  yaw_1 : f32) -> vec3<f32>
{
    var _S124 : f32 = sin(yaw_1);
    var _S125 : f32 = cos(yaw_1);
    var _S126 : f32 = p_11.x;
    var _S127 : f32 = p_11.z;
    return vec3<f32>(_S126 * _S125 + _S127 * _S124, p_11.y, - _S126 * _S124 + _S127 * _S125);
}

struct Bent_0
{
     p_12 : vec3<f32>,
     n_9 : vec3<f32>,
};

fn walk_0( p_13 : vec3<f32>,  n_10 : vec3<f32>,  g_0 : ptr<function, Placed_std430_0>) -> Bent_0
{
    var _S128 : vec3<f32> = p_13;
    var _S129 : f32 = frame_0.motion_0.x;
    var _S130 : f32 = f32((((*g_0).seed_0) & (u32(255)))) / 127.5f - 1.0f;
    var _S131 : f32 = f32((((((*g_0).seed_0) >> (u32(16)))) & (u32(255)))) / 255.0f;
    var _S132 : f32 = f32((((*g_0).seed_0) >> (u32(24)))) / 256.0f;
    var _S133 : u32 = (*g_0).stare_0;
    var _S134 : bool;
    if(((*g_0).stare_0) == u32(1))
    {
        _S134 = true;
    }
    else
    {
        _S134 = _S133 == u32(2);
    }
    var _S135 : i32 = (i32(sign((_S128.x))));
    var _S136 : bool = ((_S128.z) > -0.10000000149011612f);
    var _S137 : f32 = 1.0f - smoothstep(0.035000000149011612f, 0.20499999821186066f, _S128.y);
    var _S138 : f32 = smoothstep(0.035000000149011612f, 0.125f, _S128.y) * (1.0f - smoothstep(0.125f, 0.20499999821186066f, _S128.y));
    var _S139 : f32 = smoothstep(0.56499999761581421f, 0.72500002384185791f, _S128.y) * smoothstep(0.054999999701976776f, 0.1550000011920929f, abs(_S128.x)) * smoothstep(0.059999998658895493f, 0.15999999642372131f, _S128.z);
    var _S140 : f32 = 1.0f - _S137;
    var _S141 : f32 = smoothstep(0.10000000149011612f, 0.30000001192092896f, _S128.z) * _S140;
    var _S142 : f32 = saturate((*g_0).step_0.y);
    var _S143 : f32 = _S129 * (2.2000000476837158f - 0.15999999642372131f * _S130) + _S132;
    var _S144 : f32;
    if(((_S128.x) > 0.0f) == _S136)
    {
        _S144 = 0.0f;
    }
    else
    {
        _S144 = 0.5f;
    }
    var _S145 : f32 = fract(_S143 + _S144);
    var _S146 : f32 = saturate((_S145 - 0.56000000238418579f) / 0.43999999761581421f);
    var _S147 : f32 = 4.0f * _S146 * (1.0f - _S146);
    var _S148 : f32 = 0.5f - saturate(_S145 / 0.56000000238418579f) + smoothstep(0.0f, 1.0f, _S146);
    var _S149 : f32 = sin(_S143 * 6.2831854820251465f);
    var _S150 : f32 = _S132 * 6.2831854820251465f;
    var _S151 : f32 = sin(_S129 * 2.5999999046325684f + _S150);
    var _S152 : vec3<f32> = vec3<f32>(1.0f + 0.12999999523162842f * _S130, 1.0f - 0.064999997615814209f * _S130, 1.0f - 0.059999998658895493f * _S130);
    var _S153 : f32 = smoothstep(0.36000001430511475f, 0.49000000953674316f, _S128.z);
    _S128[i32(0)] = _S128[i32(0)] * (1.0f + 0.23000000417232513f * _S153);
    _S128[i32(2)] = _S128[i32(2)] + 0.054000001400709152f * _S153;
    _S128 = _S128 * _S152;
    var _S154 : vec3<f32> = n_10 / _S152;
    var _S155 : f32 = _S137 * 0.30000001192092896f * _S148;
    if(_S136)
    {
        _S144 = 0.046000000089406967f;
    }
    else
    {
        _S144 = -0.043000001460313797f;
    }
    _S128[i32(2)] = _S128[i32(2)] + _S142 * (_S155 + _S138 * _S144 * _S147);
    var _S156 : f32 = _S128[i32(1)] + _S137 * 0.075000002980232239f * _S147 * _S142;
    _S128[i32(0)] = _S128[i32(0)] + _S140 * 0.014000000432133675f * _S149 * _S142;
    _S128[i32(1)] = _S156 + _S140 * (0.016000000759959221f * (_S149 * _S149 - 0.5f) * _S142 + 0.0070000002160668373f * _S151);
    var _S157 : f32 = f32(_S135);
    var _S158 : f32 = sin(_S129 * 5.0f + _S150 + _S157);
    if(_S134)
    {
        _S144 = 0.11999999731779099f;
    }
    else
    {
        _S144 = 0.85000002384185791f * _S131 + 0.15000000596046448f + 0.090000003576278687f * _S158;
    }
    var _S159 : f32 = _S139 * _S144;
    _S128[i32(0)] = _S128[i32(0)] + _S157 * (0.043999999761581421f * _S159 - 0.026000000536441803f * _S139);
    _S128[i32(1)] = _S128[i32(1)] + (0.02500000037252903f * _S139 - 0.086999997496604919f * _S159);
    _S128[i32(2)] = _S128[i32(2)] - 0.037999998778104782f * _S159;
    if(_S134)
    {
        _S144 = 0.41999998688697815f;
    }
    else
    {
        _S144 = 0.10000000149011612f * sin(_S129 * 0.69999998807907104f + _S150);
    }
    var _S160 : f32 = _S144 * _S141;
    var _S161 : vec3<f32> = vec3<f32>(0.0f, 0.43999999761581421f, 0.11999999731779099f) * _S152;
    var _S162 : vec3<f32> = _S128 - _S161;
    var _S163 : f32 = sin(_S160);
    var _S164 : f32 = cos(_S160);
    var _S165 : f32 = _S162.y;
    var _S166 : f32 = _S162.z;
    var _S167 : vec3<f32> = _S161 + vec3<f32>(_S162.x, _S165 * _S164 + _S166 * _S163, _S166 * _S164 - _S165 * _S163);
    _S128 = _S167;
    var _S168 : f32 = _S154.y;
    var _S169 : f32 = _S154.z;
    var _S170 : vec3<f32> = vec3<f32>(_S154.x, _S168 * _S164 + _S169 * _S163, _S169 * _S164 - _S168 * _S163);
    var b_0 : Bent_0;
    b_0.p_12 = (*g_0).at_1 + vec3<f32>((*g_0).size_0) * turned_0(_S167, (*g_0).yaw_0);
    b_0.n_9 = turned_0(_S170, (*g_0).yaw_0);
    return b_0;
}

struct Model_0
{
    @builtin(position) clip_6 : vec4<f32>,
    @location(0) p_14 : vec3<f32>,
    @location(1) n_11 : vec3<f32>,
    @location(2) uv_0 : vec2<f32>,
    @location(3) c_8 : vec3<f32>,
    @location(4) own_0 : vec3<f32>,
    @interpolate(flat) @location(5) who_0 : u32,
};

fn Model_x24init_0( clip_7 : vec4<f32>,  p_15 : vec3<f32>,  n_12 : vec3<f32>,  uv_1 : vec2<f32>,  c_9 : vec3<f32>,  own_1 : vec3<f32>,  who_1 : u32) -> Model_0
{
    var _S171 : Model_0;
    _S171.clip_6 = clip_7;
    _S171.p_14 = p_15;
    _S171.n_11 = n_12;
    _S171.uv_0 = uv_1;
    _S171.c_8 = c_9;
    _S171.own_0 = own_1;
    _S171.who_0 = who_1;
    return _S171;
}

struct vertexInput_2
{
    @location(0) p_16 : vec3<f32>,
    @location(1) n_13 : vec4<f32>,
    @location(2) uv_2 : vec2<f32>,
    @location(3) c_10 : vec4<f32>,
    @interpolate(flat) @location(4) j_0 : vec4<u32>,
    @location(5) w_1 : vec4<f32>,
};

@vertex
fn herd( _S172 : vertexInput_2, @builtin(instance_index) i_1 : u32) -> Model_0
{
    var _S173 : vec3<f32> = _S172.n_13.xyz;
    var _S174 : Placed_std430_0 = crowd_0[i_1];
    var _S175 : Bent_0 = walk_0(_S172.p_16, _S173, &(_S174));
    var _S176 : Transform_std140_0 = frame_0.camera_0;
    var _S177 : vec4<f32> = Transform_apply_1(&(_S176), vec4<f32>(_S175.p_12, 1.0f));
    return Model_x24init_0(_S177, _S175.p_12, _S175.n_9, _S172.uv_2, _S172.c_10.xyz, _S172.p_16, i_1);
}

struct vertexOutput_1
{
    @builtin(position) output_3 : vec4<f32>,
};

struct vertexInput_3
{
    @location(0) p_17 : vec3<f32>,
    @location(1) n_14 : vec4<f32>,
    @location(2) uv_3 : vec2<f32>,
    @location(3) c_11 : vec4<f32>,
    @interpolate(flat) @location(4) j_1 : vec4<u32>,
    @location(5) w_2 : vec4<f32>,
};

@vertex
fn herdSun( _S178 : vertexInput_3, @builtin(instance_index) i_2 : u32) -> vertexOutput_1
{
    var _S179 : Transform_std140_0 = frame_0.light_0;
    var _S180 : vec3<f32> = _S178.n_14.xyz;
    var _S181 : Placed_std430_0 = crowd_0[i_2];
    var _S182 : Bent_0 = walk_0(_S178.p_17, _S180, &(_S181));
    var _S183 : vec4<f32> = Transform_apply_1(&(_S179), vec4<f32>(_S182.p_12, 1.0f));
    var _S184 : vertexOutput_1 = vertexOutput_1( _S183 );
    return _S184;
}

struct pixelOutput_2
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) p_18 : vec3<f32>,
    @location(1) n_15 : vec3<f32>,
    @location(2) uv_4 : vec2<f32>,
    @location(3) c_12 : vec3<f32>,
    @location(4) own_2 : vec3<f32>,
    @interpolate(flat) @location(5) who_2 : u32,
};

@fragment
fn pigs( _S185 : pixelInput_2, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_2
{
    var _S186 : Placed_std430_0 = crowd_0[_S185.who_2];
    var _S187 : vec3<f32> = vec3<f32>(_S185.uv_4, 0.0f);
    var _S188 : vec3<f32> = vec3<f32>(_S185.uv_4, 1.0f);
    var _S189 : vec3<f32> = (textureSample((small_0), (repeat_0), ((_S188)).xy, i32(((_S188)).z))).xyz;
    var _S190 : vec3<f32> = vec3<f32>(2.0f);
    var _S191 : vec3<f32> = vec3<f32>(_S186.spare_1.x);
    var n_16 : vec3<f32> = normalize(mix(normalize(_S185.n_15), turned_0(normalize(select(vec3<f32>(1.0549999475479126f) * pow(max(_S189, vec3<f32>(9.9999997473787516e-06f)), vec3<f32>(0.4166666567325592f)) - vec3<f32>(0.054999999701976776f), _S189 * vec3<f32>(12.920000076293945f), (_S189 <= vec3<f32>(0.0031308000907301903f))) * _S190 - vec3<f32>(1.0f)), _S186.yaw_0), _S191));
    var _S192 : f32 = _S185.own_2.z;
    var _S193 : f32 = smoothstep(0.4050000011920929f, 0.48399999737739563f, _S192);
    var _S194 : f32 = _S185.own_2.x;
    var _S195 : f32 = abs(_S194);
    var _S196 : f32 = _S185.own_2.y;
    var _S197 : f32 = _S193 * smoothstep(0.020999999716877937f, 0.008999999612569809f, length(vec2<f32>(_S195 - 0.032999999821186066f, _S196 - 0.42599999904632568f) * vec2<f32>(1.0f, 0.75999999046325684f)));
    var _S198 : f32 = smoothstep(0.5690000057220459f, 0.70800000429153442f, _S196) * smoothstep(0.064999997615814209f, 0.14200000464916229f, _S195);
    var _S199 : vec3<f32> = vec3<f32>((0.60000002384185791f + 0.80000001192092896f * f32(((((_S186.seed_0) >> (u32(8)))) & (u32(255)))) / 255.0f));
    const _S200 : vec3<f32> = vec3<f32>(0.52999997138977051f, 0.15999999642372131f, 0.11800000071525574f);
    var s_2 : Skin_0 = Skin_x24init_0(_S185.p_18, n_16, mix(mix(_S185.c_12 * vec3<f32>(0.56000000238418579f, 0.51999998092651367f, 0.5f), (textureSample((small_0), (repeat_0), ((_S187)).xy, i32(((_S187)).z))).xyz, _S191) * vec3<f32>(0.15000000596046448f, 0.11100000143051147f, 0.093999996781349182f) * _S199 + vec3<f32>(0.089000001549720764f, 0.061000000685453415f, 0.034000001847743988f) * vec3<f32>((smoothstep(0.11500000208616257f, 0.045000001788139343f, abs(_S192 - 0.090000003576278687f + 0.18000000715255737f * _S194)) * f32((((_S186.seed_0) & (u32(7)))) == u32(1)))), _S200, vec3<f32>((_S193 + 0.47999998927116394f * _S198))) * vec3<f32>((1.0f - 0.95999997854232788f * _S197)), 0.0f, 0.15999999642372131f + 0.31999999284744263f * _S193, vec3<f32>(0.0f));
    var _S201 : bool = (_S186.stare_0) == u32(1);
    var _S202 : bool;
    if(_S201)
    {
        _S202 = true;
    }
    else
    {
        _S202 = (_S186.called_0) == u32(1);
    }
    var _S203 : vec3<f32>;
    if(_S202)
    {
        _S203 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
    }
    else
    {
        _S203 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
    }
    var _S204 : f32 = smoothstep(0.052000001072883606f, 0.029999999329447746f, length(vec3<f32>(_S195, _S185.own_2.yz) - vec3<f32>(0.11800000071525574f, 0.5350000262260437f, 0.26199999451637268f)));
    var _S205 : vec3<f32>;
    if((_S186.stare_0) == u32(0))
    {
        _S205 = vec3<f32>(0.05000000074505806f, 0.026000000536441803f, 0.012000000104308128f);
    }
    else
    {
        if((_S186.stare_0) == u32(3))
        {
            _S205 = vec3<f32>(1.0f, 0.40000000596046448f, 0.059999998658895493f) * _S190;
        }
        else
        {
            _S205 = _S203 * vec3<f32>(6.0f) + vec3<f32>(0.40000000596046448f);
        }
    }
    s_2.glow_0 = _S205 * vec3<f32>(_S204) + _S200 * vec3<f32>((_S198 * (0.048000000417232513f + 0.12999999523162842f * saturate(dot(- n_16, frame_0.sun_0.xyz))) + 0.11999999731779099f * _S193 * (1.0f - _S197)));
    var _S206 : f32 = pow(1.0f - saturate(dot(n_16, normalize(frame_0.eye_0.xyz - _S185.p_18))), 2.0f);
    var _S207 : f32 = _S186.spare_1.y;
    if((_S207 < 0.0f))
    {
        _S205 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
    }
    else
    {
        _S205 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
    }
    s_2.glow_0 = s_2.glow_0 + _S205 * vec3<f32>(abs(_S207)) * vec3<f32>(smoothstep(0.25f, 0.49000000953674316f, _S196)) * vec3<f32>((0.070000000298023224f + _S206 * 0.86000001430511475f)) * _S199;
    if((_S186.called_0) != u32(0))
    {
        s_2.glow_0 = s_2.glow_0 + mix(vec3<f32>(0.10000000149011612f, 1.0f, 0.30000001192092896f), _S203, vec3<f32>(0.55000001192092896f)) * vec3<f32>((_S206 * 0.75f + smoothstep(0.054999999701976776f, 0.0f, abs(grain_0(_S185.own_2 * vec3<f32>(9.0f, 8.0f, 7.0f) + vec3<f32>(f32(((_S186.seed_0) & (u32(31)))))) - 0.5f)) * 1.5f + 0.05000000074505806f));
    }
    else
    {
        if(_S201)
        {
            _S202 = true;
        }
        else
        {
            _S202 = (_S186.stare_0) == u32(2);
        }
        if(_S202)
        {
            s_2.glow_0 = s_2.glow_0 + _S203 * vec3<f32>(_S206) * vec3<f32>(0.44999998807907104f);
        }
    }
    var _S208 : pixelOutput_2 = pixelOutput_2( seen_0(_S185.p_18, shine_0(s_2)) );
    return _S208;
}

struct M_0
{
     p_19 : vec3<f32>,
     n_17 : vec4<f32>,
     uv_5 : vec2<f32>,
     c_13 : vec4<f32>,
     j_2 : vec4<u32>,
     w_3 : vec4<f32>,
};

fn posed_0( v_1 : M_0,  i_3 : u32) -> Bent_0
{
    var _S209 : u32 = i_3 * u32(16);
    var p_20 : vec3<f32>;
    var n_18 : vec3<f32>;
    if((i_3 < u32(2)))
    {
        var _S210 : Transform_std430_0 = bones_0[_S209 + v_1.j_2[i32(0)]];
        var _S211 : vec4<f32> = vec4<f32>(v_1.p_19, 1.0f);
        var _S212 : vec4<f32> = Transform_apply_0(&(_S210), _S211);
        var _S213 : vec3<f32> = vec3<f32>(v_1.w_3[i32(0)]);
        var _S214 : vec3<f32> = _S213 * _S212.xyz;
        var _S215 : vec4<f32> = vec4<f32>(v_1.n_17.xyz, 0.0f);
        var _S216 : vec4<f32> = Transform_apply_0(&(_S210), _S215);
        var _S217 : vec3<f32> = _S213 * _S216.xyz;
        var _S218 : Transform_std430_0 = bones_0[_S209 + v_1.j_2[i32(1)]];
        var _S219 : vec4<f32> = Transform_apply_0(&(_S218), _S211);
        var _S220 : vec3<f32> = vec3<f32>(v_1.w_3[i32(1)]);
        var p_21 : vec3<f32> = _S214 + _S220 * _S219.xyz;
        var _S221 : vec4<f32> = Transform_apply_0(&(_S218), _S215);
        var n_19 : vec3<f32> = _S217 + _S220 * _S221.xyz;
        var _S222 : Transform_std430_0 = bones_0[_S209 + v_1.j_2[i32(2)]];
        var _S223 : vec4<f32> = Transform_apply_0(&(_S222), _S211);
        var _S224 : vec3<f32> = vec3<f32>(v_1.w_3[i32(2)]);
        var p_22 : vec3<f32> = p_21 + _S224 * _S223.xyz;
        var _S225 : vec4<f32> = Transform_apply_0(&(_S222), _S215);
        var n_20 : vec3<f32> = n_19 + _S224 * _S225.xyz;
        var _S226 : Transform_std430_0 = bones_0[_S209 + v_1.j_2[i32(3)]];
        var _S227 : vec4<f32> = Transform_apply_0(&(_S226), _S211);
        var _S228 : vec3<f32> = vec3<f32>(v_1.w_3[i32(3)]);
        var p_23 : vec3<f32> = p_22 + _S228 * _S227.xyz;
        var _S229 : vec4<f32> = Transform_apply_0(&(_S226), _S215);
        var n_21 : vec3<f32> = n_20 + _S228 * _S229.xyz;
        p_20 = p_23;
        n_18 = n_21;
    }
    else
    {
        var _S230 : Transform_std430_0 = bones_0[u32(32) + i_3 - u32(2)];
        var _S231 : vec4<f32> = Transform_apply_0(&(_S230), vec4<f32>(v_1.p_19, 1.0f));
        var _S232 : vec3<f32> = _S231.xyz;
        var _S233 : vec4<f32> = Transform_apply_0(&(_S230), vec4<f32>(v_1.n_17.xyz, 0.0f));
        var _S234 : vec3<f32> = _S233.xyz;
        p_20 = _S232;
        n_18 = _S234;
    }
    var r_1 : Bent_0;
    r_1.p_12 = p_20;
    r_1.n_9 = normalize(n_18);
    return r_1;
}

struct vertexInput_4
{
    @location(0) p_24 : vec3<f32>,
    @location(1) n_22 : vec4<f32>,
    @location(2) uv_6 : vec2<f32>,
    @location(3) c_14 : vec4<f32>,
    @interpolate(flat) @location(4) j_3 : vec4<u32>,
    @location(5) w_4 : vec4<f32>,
};

@vertex
fn body( _S235 : vertexInput_4, @builtin(instance_index) i_4 : u32) -> Model_0
{
    var _S236 : M_0 = M_0( _S235.p_24, _S235.n_22, _S235.uv_6, _S235.c_14, _S235.j_3, _S235.w_4 );
    var _S237 : Bent_0 = posed_0(_S236, i_4);
    var _S238 : Transform_std140_0 = frame_0.camera_0;
    var _S239 : vec4<f32> = Transform_apply_1(&(_S238), vec4<f32>(_S237.p_12, 1.0f));
    return Model_x24init_0(_S239, _S237.p_12, _S237.n_9, _S235.uv_6, _S235.c_14.xyz, _S235.p_24, i_4);
}

struct vertexOutput_2
{
    @builtin(position) output_5 : vec4<f32>,
};

struct vertexInput_5
{
    @location(0) p_25 : vec3<f32>,
    @location(1) n_23 : vec4<f32>,
    @location(2) uv_7 : vec2<f32>,
    @location(3) c_15 : vec4<f32>,
    @interpolate(flat) @location(4) j_4 : vec4<u32>,
    @location(5) w_5 : vec4<f32>,
};

@vertex
fn bodySun( _S240 : vertexInput_5, @builtin(instance_index) i_5 : u32) -> vertexOutput_2
{
    var _S241 : M_0 = M_0( _S240.p_25, _S240.n_23, _S240.uv_7, _S240.c_15, _S240.j_4, _S240.w_5 );
    var _S242 : Transform_std140_0 = frame_0.light_0;
    var _S243 : vec4<f32> = Transform_apply_1(&(_S242), vec4<f32>(posed_0(_S241, i_5).p_12, 1.0f));
    var _S244 : vertexOutput_2 = vertexOutput_2( _S243 );
    return _S244;
}

struct pixelOutput_3
{
    @location(0) output_6 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) p_26 : vec3<f32>,
    @location(1) n_24 : vec3<f32>,
    @location(2) uv_8 : vec2<f32>,
    @location(3) c_16 : vec3<f32>,
    @location(4) own_3 : vec3<f32>,
    @interpolate(flat) @location(5) who_3 : u32,
};

@fragment
fn dressed( _S245 : pixelInput_3, @builtin(position) clip_9 : vec4<f32>) -> pixelOutput_3
{
    var _S246 : u32 = ((_S245.who_3) & (u32(1)));
    var _S247 : vec3<f32> = vec3<f32>(_S245.uv_8, f32(_S246));
    var _S248 : vec4<f32> = (textureSample((large_0), (repeat_0), ((_S247)).xy, i32(((_S247)).z)));
    var _S249 : vec3<f32> = vec3<f32>(_S245.uv_8, 5.0f);
    var _S250 : vec4<f32> = (textureSample((small_0), (repeat_0), ((_S249)).xy, i32(((_S249)).z)));
    var _S251 : bool = ((_S245.who_3) >= u32(2));
    var _S252 : vec4<f32>;
    if(_S251)
    {
        _S252 = _S250;
    }
    else
    {
        _S252 = _S248;
    }
    var _S253 : f32 = smoothstep(0.34999999403953552f, 0.75f, _S252.w);
    var _S254 : f32 = _S252.x;
    var _S255 : f32 = _S252.y;
    var _S256 : f32 = _S252.z;
    var _S257 : f32 = max(_S254, max(_S255, _S256));
    var _S258 : f32 = min(_S254, min(_S255, _S256));
    var _S259 : f32;
    if((_S245.who_3) == u32(0))
    {
        _S259 = 1.0f;
    }
    else
    {
        _S259 = 0.0f;
    }
    var _S260 : f32 = 1.0f - _S253;
    var _S261 : vec3<f32> = _S252.xyz;
    var _S262 : vec3<f32> = mix(_S261, vec3<f32>(luma_0(_S261)) * vec3<f32>(0.20999999344348907f, 0.05000000074505806f, 0.016000000759959221f), vec3<f32>((_S259 * _S260 * smoothstep(0.60000002384185791f, 0.6600000262260437f, _S245.own_3.y) * smoothstep(0.41999998688697815f, 0.2199999988079071f, (_S257 - _S258) / max(_S257, 0.0099999997764825821f)))));
    var _S263 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S245.p_26);
    var _S264 : vec3<f32> = normalize(_S245.n_24);
    var s_3 : Skin_0 = Skin_x24init_0(_S245.p_26, _S264, _S262 * vec3<f32>(mix(1.25f, 1.5f, _S253)), _S253, mix(0.15000000596046448f, 0.75f, _S253), vec3<f32>(0.0f));
    var _S265 : bool = _S246 == u32(0);
    var _S266 : vec3<f32>;
    if(_S265)
    {
        _S266 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
    }
    else
    {
        _S266 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
    }
    if(_S251)
    {
        if(_S265)
        {
            _S266 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
        }
        else
        {
            _S266 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
        }
    }
    var _S267 : vec3<f32> = _S266 * vec3<f32>(pow(1.0f - saturate(dot(_S264, _S263)), 2.5999999046325684f));
    if(_S251)
    {
        _S259 = 0.40000000596046448f;
    }
    else
    {
        _S259 = 0.10000000149011612f;
    }
    s_3.glow_0 = _S267 * vec3<f32>(_S259) + _S262 * vec3<f32>(_S260) * vec3<f32>(0.05000000074505806f);
    if(_S251)
    {
        s_3.glow_0 = s_3.glow_0 + _S266 * vec3<f32>(smoothstep(0.27000001072883606f, 0.41999998688697815f, _S245.own_3.z)) * vec3<f32>(1.1000000238418579f) * vec3<f32>((0.69999998807907104f + 0.30000001192092896f * sin(frame_0.motion_0.x * 9.0f)));
    }
    var _S268 : pixelOutput_3 = pixelOutput_3( seen_0(_S245.p_26, shine_0(s_3)) );
    return _S268;
}

fn stood_0( p_27 : vec3<f32>,  n_25 : vec3<f32>,  g_1 : ptr<function, Placed_std430_0>) -> Bent_0
{
    var _S269 : vec3<f32> = p_27;
    _S269[i32(0)] = _S269[i32(0)] + p_27.y * (*g_1).step_0.x;
    _S269[i32(2)] = _S269[i32(2)] + _S269.y * (*g_1).step_0.y;
    var b_1 : Bent_0;
    b_1.p_12 = (*g_1).at_1 + vec3<f32>((*g_1).size_0) * turned_0(_S269, (*g_1).yaw_0);
    b_1.n_9 = turned_0(n_25, (*g_1).yaw_0);
    return b_1;
}

struct vertexInput_6
{
    @location(0) p_28 : vec3<f32>,
    @location(1) n_26 : vec4<f32>,
    @location(2) uv_9 : vec2<f32>,
    @location(3) c_17 : vec4<f32>,
    @interpolate(flat) @location(4) j_5 : vec4<u32>,
    @location(5) w_6 : vec4<f32>,
};

@vertex
fn stand( _S270 : vertexInput_6, @builtin(instance_index) i_6 : u32) -> Model_0
{
    var _S271 : vec3<f32> = _S270.n_26.xyz;
    var _S272 : Placed_std430_0 = crowd_0[i_6];
    var _S273 : Bent_0 = stood_0(_S270.p_28, _S271, &(_S272));
    var _S274 : Transform_std140_0 = frame_0.camera_0;
    var _S275 : vec4<f32> = Transform_apply_1(&(_S274), vec4<f32>(_S273.p_12, 1.0f));
    return Model_x24init_0(_S275, _S273.p_12, _S273.n_9, _S270.uv_9, _S270.c_17.xyz, _S270.p_28, i_6);
}

struct vertexOutput_3
{
    @builtin(position) output_7 : vec4<f32>,
};

struct vertexInput_7
{
    @location(0) p_29 : vec3<f32>,
    @location(1) n_27 : vec4<f32>,
    @location(2) uv_10 : vec2<f32>,
    @location(3) c_18 : vec4<f32>,
    @interpolate(flat) @location(4) j_6 : vec4<u32>,
    @location(5) w_7 : vec4<f32>,
};

@vertex
fn standSun( _S276 : vertexInput_7, @builtin(instance_index) i_7 : u32) -> vertexOutput_3
{
    var _S277 : Transform_std140_0 = frame_0.light_0;
    var _S278 : vec3<f32> = _S276.n_27.xyz;
    var _S279 : Placed_std430_0 = crowd_0[i_7];
    var _S280 : Bent_0 = stood_0(_S276.p_29, _S278, &(_S279));
    var _S281 : vec4<f32> = Transform_apply_1(&(_S277), vec4<f32>(_S280.p_12, 1.0f));
    var _S282 : vertexOutput_3 = vertexOutput_3( _S281 );
    return _S282;
}

struct pixelOutput_4
{
    @location(0) output_8 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) p_30 : vec3<f32>,
    @location(1) n_28 : vec3<f32>,
    @location(2) uv_11 : vec2<f32>,
    @location(3) c_19 : vec3<f32>,
    @location(4) own_4 : vec3<f32>,
    @interpolate(flat) @location(5) who_4 : u32,
};

@fragment
fn stones( _S283 : pixelInput_4, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_4
{
    var _S284 : Placed_std430_0 = crowd_0[_S283.who_4];
    var _S285 : vec3<f32> = vec3<f32>(_S283.uv_11, f32(_S284.stare_0));
    var s_4 : Skin_0 = Skin_x24init_0(_S283.p_30, normalize(_S283.n_28), (textureSample((small_0), (repeat_0), ((_S285)).xy, i32(((_S285)).z))).xyz * vec3<f32>(0.62000000476837158f), 0.0f, 0.20000000298023224f, vec3<f32>(0.0f));
    var _S286 : f32 = smoothstep(0.2199999988079071f, 0.55000001192092896f, 1.0f - luma_0((textureSampleBias((small_0), (repeat_0), ((_S285)).xy, i32(((_S285)).z), (1.6000000238418579f))).xyz) / max(luma_0((textureSampleBias((small_0), (repeat_0), ((_S285)).xy, i32(((_S285)).z), (4.5999999046325684f))).xyz), 0.0040000001899898052f));
    var _S287 : f32 = 0.75f + 0.25f * sin(frame_0.motion_0.x * 2.4000000953674316f + _S283.own_4.y * 7.0f);
    if((_S284.called_0) == u32(1))
    {
        s_4.glow_0 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f) * vec3<f32>(_S286) * vec3<f32>(4.5f) * vec3<f32>(_S287);
    }
    else
    {
        if((_S284.called_0) == u32(2))
        {
            s_4.glow_0 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f) * vec3<f32>(_S286) * vec3<f32>(6.0f) * vec3<f32>(_S287);
        }
        else
        {
            s_4.glow_0 = vec3<f32>(0.10000000149011612f, 1.0f, 0.30000001192092896f) * vec3<f32>(_S286) * vec3<f32>(0.029999999329447746f) * vec3<f32>(_S287);
        }
    }
    var _S288 : pixelOutput_4 = pixelOutput_4( seen_0(_S283.p_30, shine_0(s_4)) );
    return _S288;
}

struct Blade_0
{
    @builtin(position) clip_11 : vec4<f32>,
    @location(0) p_31 : vec3<f32>,
    @location(1) n_29 : vec3<f32>,
    @location(2) high_0 : f32,
};

fn Blade_x24init_0( clip_12 : vec4<f32>,  p_32 : vec3<f32>,  n_30 : vec3<f32>,  high_1 : f32) -> Blade_0
{
    var _S289 : Blade_0;
    _S289.clip_11 = clip_12;
    _S289.p_31 = p_32;
    _S289.n_29 = n_30;
    _S289.high_0 = high_1;
    return _S289;
}

@vertex
fn grow(@builtin(vertex_index) v_2 : u32, @builtin(instance_index) i_8 : u32) -> Blade_0
{
    var r_2 : u32 = mixed_0(i_8 * u32(747796405) + u32(11));
    var _S290 : f32 = unit_0(&(r_2));
    var _S291 : f32 = _S290 * 6.2831854820251465f;
    var _S292 : f32 = unit_0(&(r_2));
    var _S293 : f32 = 10.050000190734863f + 8.5f * pow(_S292, 1.5f);
    var _S294 : f32 = sin(_S291);
    var _S295 : f32 = cos(_S291);
    var _S296 : vec3<f32> = vec3<f32>(_S294, 0.0f, _S295);
    var _S297 : f32 = grain_0(vec3<f32>(vec2<f32>(_S294, _S295) * vec2<f32>(_S293) * vec2<f32>(0.89999997615814209f), 2.0f));
    var _S298 : f32 = unit_0(&(r_2));
    var _S299 : f32 = (0.14000000059604645f + 0.41999998688697815f * _S298) * smoothstep(0.2199999988079071f, 0.62000000476837158f, _S297) * (0.55000001192092896f + 0.090000003576278687f * (_S293 - 9.0f));
    var _S300 : f32;
    if((_S293 < 13.0f))
    {
        _S300 = mix(0.44999998807907104f, 0.30000001192092896f, (_S293 - 9.6499996185302734f) / 3.3499999046325684f);
    }
    else
    {
        if((_S293 < 15.0f))
        {
            _S300 = mix(0.30000001192092896f, 1.5f, (_S293 - 13.0f) * 0.5f);
        }
        else
        {
            _S300 = mix(1.5f, 0.0f, (_S293 - 15.0f) * 0.5f);
        }
    }
    var _S301 : f32 = unit_0(&(r_2));
    var _S302 : f32 = _S301 * 6.2831854820251465f;
    var _S303 : vec3<f32> = vec3<f32>(cos(_S302), 0.0f, sin(_S302));
    var _S304 : f32 = unit_0(&(r_2));
    var _S305 : f32 = _S304 - 0.5f;
    var _S306 : f32 = unit_0(&(r_2));
    var _S307 : vec3<f32> = vec3<f32>(_S305, 0.0f, _S306 - 0.5f) * vec3<f32>(0.69999998807907104f);
    var _S308 : f32 = 0.15999999642372131f * sin(frame_0.motion_0.x * 1.7000000476837158f + _S294 * _S293 * 0.60000002384185791f) + 0.070000000298023224f * sin(frame_0.motion_0.x * 4.0999999046325684f + f32((i_8 & (u32(63)))));
    var _S309 : f32 = shape_0[v_2].y;
    var _S310 : vec3<f32> = vec3<f32>(_S309);
    var _S311 : vec3<f32> = _S296 * vec3<f32>(_S293) + vec3<f32>(0.0f, _S300 - 0.029999999329447746f, 0.0f) + _S303 * vec3<f32>(shape_0[v_2].x) * vec3<f32>(0.017999999225139618f) * vec3<f32>((1.0f + _S293 * 0.05000000074505806f)) + vec3<f32>(0.0f, _S309 * _S299, 0.0f) + (_S307 + vec3<f32>(_S308, 0.0f, _S308 * 0.60000002384185791f)) * _S310 * _S310 * vec3<f32>(_S299);
    var _S312 : Transform_std140_0 = frame_0.camera_0;
    var _S313 : vec4<f32> = Transform_apply_1(&(_S312), vec4<f32>(_S311, 1.0f));
    return Blade_x24init_0(_S313, _S311, normalize(vec3<f32>(- _S294 * 0.5f, 1.0f, - _S295 * 0.5f) + _S307), _S309);
}

struct pixelOutput_5
{
    @location(0) output_9 : vec4<f32>,
};

struct pixelInput_5
{
    @location(0) p_33 : vec3<f32>,
    @location(1) n_31 : vec3<f32>,
    @location(2) high_2 : f32,
};

@fragment
fn blades( _S314 : pixelInput_5, @builtin(position) clip_13 : vec4<f32>) -> pixelOutput_5
{
    var _S315 : pixelOutput_5 = pixelOutput_5( seen_0(_S314.p_33, shine_0(Skin_x24init_0(_S314.p_33, normalize(_S314.n_31), mix(vec3<f32>(0.0080000003799796104f, 0.010999999940395355f, 0.0080000003799796104f), vec3<f32>(0.075000002980232239f, 0.082000002264976501f, 0.048000000417232513f), vec3<f32>(_S314.high_2)), 0.0f, 0.30000001192092896f, vec3<f32>(0.0f)))) );
    return _S315;
}

fn dragged_0( v_3 : vec3<f32>,  t_1 : f32) -> vec3<f32>
{
    return v_3 * vec3<f32>((1.0f - exp(-1.5f * t_1))) / vec3<f32>(1.5f) - vec3<f32>(0.0f, 3.5999999046325684f * t_1 * t_1, 0.0f);
}

struct Spark_0
{
    @builtin(position) clip_14 : vec4<f32>,
    @location(0) st_0 : vec2<f32>,
    @location(1) p_34 : vec3<f32>,
    @interpolate(flat) @location(2) colour_6 : vec4<f32>,
    @interpolate(flat) @location(3) data_0 : vec4<f32>,
    @interpolate(flat) @location(4) more_0 : vec4<f32>,
};

struct vertexInput_8
{
    @interpolate(flat) @location(0) word_1 : u32,
};

@vertex
fn burn( _S316 : vertexInput_8, @builtin(vertex_index) corner_0 : u32) -> Spark_0
{
    var _S317 : Emitter_std430_0 = emitters_0[((_S316.word_1) >> (u32(12)))];
    var _S318 : f32 = frame_0.motion_0.x;
    var _S319 : u32 = (((_S316.word_1) & (u32(4095)))) * u32(2654435761);
    var _S320 : u32 = (bitcast<u32>((_S317.at_2.x))) * u32(31);
    var r_3 : u32 = mixed_0((((((_S319 ^ ((bitcast<u32>((_S317.born_0)))))) ^ (_S320))) ^ (((bitcast<u32>((_S317.at_2.z))) * u32(17)))));
    var age_0 : f32;
    var _S321 : bool;
    if(((_S317.again_0) > 0.0f))
    {
        if(((_S317.kind_0) >= u32(7)))
        {
            _S321 = true;
        }
        else
        {
            _S321 = (_S317.kind_0) == u32(5);
        }
        if(_S321)
        {
            var _S322 : f32 = _S318 / _S317.life_0;
            if((_S317.kind_0) == u32(5))
            {
                age_0 = _S317.spread_0 * 0.37000000476837158f;
            }
            else
            {
                var _S323 : f32 = unit_0(&(r_3));
                age_0 = _S323;
            }
            var _S324 : f32 = _S322 + age_0;
            r_3 = mixed_0((((_S319 ^ ((u32(i32(floor(_S324))) * u32(97))))) ^ (_S320)));
            age_0 = fract(_S324) * _S317.life_0;
        }
        else
        {
            age_0 = 0.0f;
        }
    }
    else
    {
        if((_S317.kind_0) == u32(3))
        {
            age_0 = 0.2199999988079071f;
        }
        else
        {
            if((_S317.kind_0) == u32(4))
            {
                age_0 = 0.10000000149011612f;
            }
            else
            {
                if(((_S317.kind_0) >= u32(7)))
                {
                    age_0 = 0.10000000149011612f;
                }
                else
                {
                    age_0 = 0.0f;
                }
            }
        }
        var _S325 : f32 = _S318 - _S317.born_0;
        var _S326 : f32 = unit_0(&(r_3));
        age_0 = _S325 - _S326 * age_0 * _S317.life_0;
    }
    var _S327 : f32 = age_0 / _S317.life_0;
    var o_0 : Spark_0;
    o_0.clip_14 = vec4<f32>(2.0f, 2.0f, 2.0f, 1.0f);
    o_0.st_0 = square_0[corner_0];
    var _S328 : vec3<f32> = vec3<f32>(0.0f);
    o_0.p_34 = _S328;
    o_0.colour_6 = vec4<f32>(0.0f);
    o_0.data_0 = vec4<f32>(f32(_S317.kind_0), _S327, 0.0f, 0.0f);
    o_0.more_0 = vec4<f32>(0.0f, 0.0f, 0.30000001192092896f, 1.0f);
    if((age_0 < 0.0f))
    {
        _S321 = true;
    }
    else
    {
        _S321 = (_S327 >= 1.0f);
    }
    if(_S321)
    {
        return o_0;
    }
    var _S329 : f32 = unit_0(&(r_3));
    var _S330 : f32 = _S329 * 6.2831854820251465f;
    var _S331 : vec3<f32> = vec3<f32>(cos(_S330), 0.0f, sin(_S330));
    var _S332 : f32 = unit_0(&(r_3));
    var _S333 : vec3<f32> = vec3<f32>(_S317.spread_0);
    var _S334 : vec3<f32> = _S331 * vec3<f32>(sqrt(_S332)) * _S333;
    var _S335 : f32 = unit_0(&(r_3));
    var _S336 : f32 = unit_0(&(r_3));
    var _S337 : vec3<f32> = frame_0.eye_0.xyz;
    if(((_S317.kind_0) <= u32(2)))
    {
        if((_S317.kind_0) == u32(0))
        {
            age_0 = _S317.size_1 * (1.0f - pow(1.0f - _S327, 3.0f));
        }
        else
        {
            age_0 = _S317.size_1 * 1.2999999523162842f;
        }
        var p_35 : vec3<f32> = _S317.at_2 + vec3<f32>(square_0[corner_0].x, 0.0f, square_0[corner_0].y) * vec3<f32>(age_0);
        o_0.data_0[i32(2)] = _S317.speed_0;
        o_0.data_0[i32(3)] = _S317.dir_0.y;
        o_0.more_0[i32(2)] = 0.34999999403953552f;
        o_0.p_34 = p_35;
        o_0.colour_6 = vec4<f32>(_S317.colour_1, 0.0f);
        var _S338 : Transform_std140_0 = frame_0.camera_0;
        var _S339 : vec4<f32> = Transform_apply_1(&(_S338), vec4<f32>(p_35, 1.0f));
        o_0.clip_14 = _S339;
        return o_0;
    }
    if((_S317.kind_0) == u32(6))
    {
        var _S340 : vec3<f32> = _S317.at_2 + _S317.dir_0 * vec3<f32>((square_0[corner_0].y * 0.5f + 0.5f));
        var p_36 : vec3<f32> = _S340 + normalize(cross(_S317.dir_0, _S337 - _S340) + vec3<f32>(9.9999997473787516e-06f, 0.0f, 0.0f)) * vec3<f32>(square_0[corner_0].x) * vec3<f32>(_S317.size_1) * vec3<f32>(3.0f);
        o_0.p_34 = p_36;
        o_0.colour_6 = vec4<f32>(_S317.colour_1 * vec3<f32>((1.0f - _S327)), 0.0f);
        o_0.data_0[i32(2)] = length(_S317.dir_0);
        o_0.more_0[i32(2)] = 0.11999999731779099f;
        var _S341 : Transform_std140_0 = frame_0.camera_0;
        var _S342 : vec4<f32> = Transform_apply_1(&(_S341), vec4<f32>(p_36, 1.0f));
        o_0.clip_14 = _S342;
        return o_0;
    }
    if((_S317.kind_0) == u32(7))
    {
        _S321 = true;
    }
    else
    {
        _S321 = (_S317.kind_0) == u32(10);
    }
    var tall_0 : f32;
    var wide_0 : f32;
    var v_4 : vec3<f32>;
    var p_37 : vec3<f32>;
    var colour_7 : vec3<f32>;
    if(_S321)
    {
        var _S343 : f32 = unit_0(&(r_3));
        var _S344 : f32 = unit_0(&(r_3));
        var _S345 : f32 = unit_0(&(r_3));
        var _S346 : bool = (_S317.kind_0) == u32(10);
        var _S347 : vec3<f32> = _S317.dir_0 + normalize(vec3<f32>(_S343, _S344, _S345) * vec3<f32>(2.0f) - vec3<f32>(1.0f) + vec3<f32>(9.9999997473787516e-05f)) * vec3<f32>(0.62000000476837158f);
        if(_S346)
        {
            v_4 = _S331 * vec3<f32>(0.92000001668930054f);
        }
        else
        {
            v_4 = _S334 * vec3<f32>(0.2199999988079071f);
        }
        var _S348 : vec3<f32> = normalize(_S347 + v_4) * vec3<f32>(_S317.speed_0) * vec3<f32>((0.25f + 0.94999998807907104f * _S335 * _S335));
        if(((length(_S317.dir_0)) > 1.1000000238418579f))
        {
            tall_0 = _S317.speed_0;
        }
        else
        {
            tall_0 = 0.0f;
        }
        var v_5 : vec3<f32> = _S348 + _S317.dir_0 * vec3<f32>(tall_0);
        if(_S346)
        {
            v_4 = _S331 * _S333 * vec3<f32>((0.72000002861022949f + 0.2800000011920929f * _S336));
        }
        else
        {
            v_4 = _S334;
        }
        var p_38 : vec3<f32> = _S317.at_2 + (v_4 + dragged_0(v_5, age_0));
        var v_6 : vec3<f32> = v_5 * vec3<f32>(exp(-1.5f * age_0)) - vec3<f32>(0.0f, 7.1999998092651367f * age_0, 0.0f);
        var _S349 : f32 = 0.60000002384185791f + 0.80000001192092896f * _S336;
        var colour_8 : vec3<f32> = _S317.colour_1 * vec3<f32>((mix(1.0f, 0.15000000596046448f, _S327) * (1.0f - _S327 * _S327) * _S349));
        var wide_1 : f32 = _S317.size_1 * (1.0f - 0.5f * _S327) * _S349;
        var _S350 : f32 = max(wide_1, length(v_6) * 0.017000000923871994f);
        v_4 = v_6;
        tall_0 = _S350;
        p_37 = p_38;
        wide_0 = wide_1;
        colour_7 = colour_8;
    }
    else
    {
        if((_S317.kind_0) == u32(8))
        {
            var _S351 : f32 = _S317.speed_0 * (0.44999998807907104f + 0.89999997615814209f * _S335);
            var _S352 : vec3<f32> = vec3<f32>(sin(age_0 * 2.2999999523162842f + _S330 * 3.0f), 0.0f, cos(age_0 * 1.8999999761581421f + _S336 * 9.0f)) * vec3<f32>(0.2199999988079071f) * vec3<f32>(age_0);
            var p_39 : vec3<f32> = _S317.at_2 + (_S334 + vec3<f32>(0.0f, _S351 * age_0, 0.0f) + _S352);
            var v_7 : vec3<f32> = vec3<f32>(_S352.x * 0.80000001192092896f, _S351, _S352.z * 0.80000001192092896f);
            var colour_9 : vec3<f32> = _S317.colour_1 * vec3<f32>((smoothstep(0.0f, 0.079999998211860657f, _S327) * (1.0f - _S327) * (0.44999998807907104f + 0.55000001192092896f * sin(age_0 * 17.0f * (0.5f + _S336) + _S336 * 40.0f) * 0.80000001192092896f + 0.30000001192092896f) * (0.40000000596046448f + 1.2000000476837158f * _S336)));
            var wide_2 : f32 = _S317.size_1 * (0.5f + 0.80000001192092896f * _S336);
            var _S353 : f32 = max(wide_2, length(v_7) * 0.012000000104308128f);
            v_4 = v_7;
            tall_0 = _S353;
            p_37 = p_39;
            wide_0 = wide_2;
            colour_7 = colour_9;
        }
        else
        {
            if((_S317.kind_0) == u32(9))
            {
                var _S354 : f32 = 4.1999998092651367f * _S317.speed_0 * age_0;
                if((_S335 > 0.5f))
                {
                    tall_0 = 1.0f;
                }
                else
                {
                    tall_0 = -1.0f;
                }
                var _S355 : f32 = _S330 + _S354 * tall_0;
                var _S356 : f32 = _S317.spread_0 * (0.34999999403953552f + 0.75f * _S336) * (1.0f - 0.62000000476837158f * _S327);
                var _S357 : f32 = _S317.dir_0.y;
                var _S358 : f32 = cos(_S355);
                var _S359 : f32 = sin(_S355);
                var p_40 : vec3<f32> = _S317.at_2 + vec3<f32>(_S358 * _S356, _S357 * (_S327 * 0.75f + 0.25f * _S327 * _S327) * (0.40000000596046448f + 0.75f * _S335) + 0.10000000149011612f, _S359 * _S356);
                var colour_10 : vec3<f32> = _S317.colour_1 * vec3<f32>((smoothstep(0.0f, 0.10000000149011612f, _S327) * smoothstep(1.0f, 0.44999998807907104f, _S327) * (0.40000000596046448f + _S336)));
                var wide_3 : f32 = _S317.size_1 * (0.34999999403953552f + 0.60000002384185791f * _S336) * (1.0f - 0.5f * _S327);
                var _S360 : f32 = wide_3 * 6.5f;
                v_4 = vec3<f32>(- _S359, _S357 / _S317.life_0 * 0.34999999403953552f, _S358);
                tall_0 = _S360;
                p_37 = p_40;
                wide_0 = wide_3;
                colour_7 = colour_10;
            }
            else
            {
                v_4 = _S328;
                tall_0 = _S317.size_1;
                p_37 = _S317.at_2;
                wide_0 = _S317.size_1;
                colour_7 = _S317.colour_1;
            }
        }
    }
    var opacity_0 : f32;
    if(((_S317.kind_0) >= u32(7)))
    {
        var _S361 : vec3<f32> = _S337 - p_37;
        var _S362 : vec3<f32> = normalize(_S361);
        var _S363 : vec3<f32> = normalize(v_4 - _S362 * vec3<f32>(dot(v_4, _S362)) + vec3<f32>(0.0f, 9.9999997473787516e-05f, 0.0f));
        var _S364 : f32 = max(1.0f, length(_S361) * frame_0.motion_0.w * 0.85000002384185791f / max(wide_0, 9.9999997473787516e-05f));
        var colour_11 : vec3<f32> = colour_7 / vec3<f32>(_S364);
        var wide_4 : f32 = wide_0 * _S364;
        var p_41 : vec3<f32> = p_37 + (normalize(cross(_S363, _S362)) * vec3<f32>(square_0[corner_0].x) * vec3<f32>(wide_4) + _S363 * vec3<f32>(square_0[corner_0].y) * vec3<f32>(max(tall_0, wide_4)));
        o_0.more_0[i32(2)] = 0.079999998211860657f;
        p_37 = p_41;
        colour_7 = colour_11;
        opacity_0 = 0.0f;
    }
    else
    {
        var _S365 : vec3<f32> = normalize(_S337 - p_37);
        var _S366 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S365));
        var _S367 : vec3<f32> = normalize(cross(_S365, _S366));
        var size_2 : f32;
        if((_S317.kind_0) == u32(3))
        {
            var size_3 : f32 = _S317.size_1 * ((0.75f + 0.60000002384185791f * _S335) * (0.64999997615814209f + 0.89999997615814209f * _S327));
            var p_42 : vec3<f32> = p_37 + (_S334 + vec3<f32>(0.0f, _S317.speed_0 * age_0 * (0.5f + 0.69999998807907104f * _S336) + size_3 * 0.18000000715255737f, 0.0f));
            o_0.data_0[i32(2)] = mix(22.0f, 50.0f, _S327);
            o_0.data_0[i32(3)] = o_0.data_0.z;
            var _S368 : f32 = 0.62000000476837158f * smoothstep(0.0f, 0.18000000715255737f, _S327) * (1.0f - _S327);
            var _S369 : vec3<f32> = vec3<f32>(0.10000000149011612f);
            var _S370 : vec3<f32> = vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * _S369 + vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S369;
            var i_9 : i32 = i32(0);
            var lit_0 : vec3<f32> = _S370;
            loop
            {
                if((i_9 < i32(14)))
                {
                }
                else
                {
                    break;
                }
                var _S371 : Lamp_std430_0 = lamps_0[i_9];
                if(((_S371.reach_0) <= 0.0f))
                {
                    break;
                }
                var _S372 : f32 = length(_S371.at_0 - p_42);
                var _S373 : vec3<f32> = vec3<f32>(saturate(1.0f - _S372 / (_S371.reach_0 * 2.2000000476837158f)));
                var lit_1 : vec3<f32> = lit_0 + _S371.colour_0 * _S373 * _S373 / vec3<f32>((1.0f + _S372 * _S372 * 2.0f / _S371.reach_0)) * vec3<f32>(0.34999999403953552f);
                i_9 = i_9 + i32(1);
                lit_0 = lit_1;
            }
            var colour_12 : vec3<f32> = colour_7 * (lit_0 * vec3<f32>(3.0f));
            p_37 = p_42;
            colour_7 = colour_12;
            opacity_0 = _S368;
            size_2 = size_3;
        }
        else
        {
            if((_S317.kind_0) == u32(4))
            {
                var size_4 : f32 = _S317.size_1 * (1.5f + 0.89999997615814209f * _S335);
                var p_43 : vec3<f32> = p_37 + (_S334 + vec3<f32>(0.0f, _S317.speed_0 * age_0 * 0.5f + size_4 * 0.36000001430511475f, 0.0f));
                o_0.data_0[i32(2)] = 1.0f + _S327 * 36.0f;
                o_0.data_0[i32(3)] = min(o_0.data_0.z + 1.0f, 63.0f);
                o_0.more_0[i32(0)] = fract(o_0.data_0.z);
                var _S374 : f32 = 0.92000001668930054f * (1.0f - _S327);
                var colour_13 : vec3<f32> = colour_7 * vec3<f32>((1.0f - 0.40000000596046448f * _S327));
                p_37 = p_43;
                colour_7 = colour_13;
                opacity_0 = _S374;
                size_2 = size_4;
            }
            else
            {
                var p_44 : vec3<f32> = p_37 + vec3<f32>(0.0f, _S317.size_1 * 0.41999998688697815f, 0.0f);
                o_0.data_0[i32(2)] = 24.0f + _S327 * 39.0f;
                o_0.data_0[i32(3)] = o_0.data_0.z - 39.0f;
                o_0.more_0[i32(0)] = smoothstep(0.72000002861022949f, 1.0f, _S327);
                p_37 = p_44;
                opacity_0 = 0.34999999403953552f;
                size_2 = _S317.size_1;
            }
        }
        if((_S317.kind_0) == u32(4))
        {
            var _S375 : f32 = mix(0.11999999731779099f, 1.0f, smoothstep(4.5f, 10.5f, length(_S337 - p_37)));
            var opacity_1 : f32 = opacity_0 * _S375;
            colour_7 = colour_7 * vec3<f32>(_S375);
            opacity_0 = opacity_1;
        }
        if((_S336 > 0.5f))
        {
            age_0 = 1.0f;
        }
        else
        {
            age_0 = -1.0f;
        }
        o_0.more_0[i32(3)] = age_0;
        o_0.more_0[i32(1)] = clamp(log2(256.0f * length(_S337 - p_37) * frame_0.motion_0.w / max(size_2, 0.0099999997764825821f) * 1.2000000476837158f), 0.0f, 3.0f);
        o_0.st_0 = o_0.st_0 * vec2<f32>(0.75999999046325684f);
        var p_45 : vec3<f32> = p_37 + (_S366 * vec3<f32>(square_0[corner_0].x) + _S367 * vec3<f32>(square_0[corner_0].y)) * vec3<f32>(size_2) * vec3<f32>(0.5f) * vec3<f32>(0.75999999046325684f);
        o_0.more_0[i32(2)] = 0.5f;
        p_37 = p_45;
    }
    o_0.p_34 = p_37;
    o_0.colour_6 = vec4<f32>(colour_7, opacity_0);
    var _S376 : Transform_std140_0 = frame_0.camera_0;
    var _S377 : vec4<f32> = Transform_apply_1(&(_S376), vec4<f32>(p_37, 1.0f));
    o_0.clip_14 = _S377;
    return o_0;
}

fn cell_0( st_1 : vec2<f32>,  at_3 : f32,  mirror_0 : f32) -> vec2<f32>
{
    var _S378 : f32 = floor(clamp(at_3, 0.0f, 63.0f));
    var _S379 : vec2<f32> = vec2<f32>(0.5f);
    return (vec2<f32>(((((_S378)) % ((8.0f)))), floor(_S378 / 8.0f)) + clamp(vec2<f32>(st_1.x * mirror_0, - st_1.y) * _S379 + _S379, vec2<f32>(0.019999999552965164f), vec2<f32>(0.98000001907348633f))) / vec2<f32>(8.0f);
}

struct pixelOutput_6
{
    @location(0) output_10 : vec4<f32>,
};

struct pixelInput_6
{
    @location(0) st_2 : vec2<f32>,
    @location(1) p_46 : vec3<f32>,
    @interpolate(flat) @location(2) colour_14 : vec4<f32>,
    @interpolate(flat) @location(3) data_1 : vec4<f32>,
    @interpolate(flat) @location(4) more_1 : vec4<f32>,
};

@fragment
fn glow( _S380 : pixelInput_6, @builtin(position) clip_15 : vec4<f32>) -> pixelOutput_6
{
    var _S381 : i32 = i32(_S380.data_1.x + 0.5f);
    var _S382 : f32 = length(_S380.p_46 - frame_0.eye_0.xyz);
    var _S383 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(vec2<i32>(clip_15.xy)), u32(0)));
    var _S384 : f32 = (textureLoad((plate_0), ((_S383)).xy, ((_S383)).z)).w;
    var _S385 : f32;
    if((_S384 > 0.0f))
    {
        _S385 = 1.0f / _S384;
    }
    else
    {
        _S385 = 10000.0f;
    }
    var _S386 : f32 = saturate((_S385 - _S382) / _S380.more_1.z) * saturate((_S382 - 1.6000000238418579f) * 0.60000002384185791f);
    if((_S386 <= 0.0f))
    {
        discard;
    }
    var _S387 : f32 = _S380.data_1.y;
    var _S388 : f32 = length(_S380.st_2);
    if((_S381 >= i32(7)))
    {
        var _S389 : vec3<f32> = vec3<f32>(saturate(1.0f - _S388));
        var _S390 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S380.colour_14.xyz * _S389 * _S389 * vec3<f32>(_S386) * vec3<f32>(1.6000000238418579f), 0.0f) );
        return _S390;
    }
    if(_S381 == i32(0))
    {
        var _S391 : vec3<f32> = vec3<f32>((smoothstep(1.0f, 0.95999997854232788f, _S388) * smoothstep(0.75999999046325684f, 0.97000002861022949f, _S388)));
        var _S392 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S380.colour_14.xyz * _S391 * _S391 * vec3<f32>((0.55000001192092896f + 0.89999997615814209f * grain_0(vec3<f32>(_S380.st_2 * vec2<f32>(7.0f), _S387 * 5.0f)))) * vec3<f32>(pow(1.0f - _S387, 1.6000000238418579f)) * vec3<f32>(_S386), 0.0f) );
        return _S392;
    }
    if(_S381 == i32(1))
    {
        var _S393 : f32 = _S380.data_1.w;
        var _S394 : f32 = _S388 * 1.2999999523162842f;
        var _S395 : f32 = atan2(_S380.st_2.y, _S380.st_2.x) / 6.2831854820251465f + _S393 * 0.045000001788139343f;
        var _S396 : f32 = fract(_S395 + 1.0f) * 13.0f;
        var _S397 : f32 = (fract(_S396) - 0.5f) * _S394 * 0.4830000102519989f;
        if(((floor(_S396)) < (_S380.data_1.z)))
        {
            _S385 = 1.0f;
        }
        else
        {
            _S385 = 0.11999999731779099f;
        }
        var _S398 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S380.colour_14.xyz * vec3<f32>(((smoothstep(0.039999999105930328f, 0.016000000759959221f, abs(_S397 + (_S394 - 1.0f) * 0.2199999988079071f)) * smoothstep(0.17000000178813934f, 0.12999999523162842f, abs(_S394 - 0.98000001907348633f)) * _S385 * 2.0f + (smoothstep(0.029999999329447746f, 0.0099999997764825821f, abs(_S394 - 1.190000057220459f)) + 0.60000002384185791f * smoothstep(0.019999999552965164f, 0.0060000000521540642f, abs(_S394 - 0.77999997138977051f))) * (0.55000001192092896f + 1.6000000238418579f * pow(fract(_S395 - _S393 * 0.89999997615814209f), 5.0f))) * (0.69999998807907104f + 0.60000002384185791f * grain_0(vec3<f32>(_S380.st_2 * vec2<f32>(14.0f), _S393 * 6.0f))) + 0.045000001788139343f * smoothstep(1.2000000476837158f, 0.30000001192092896f, _S394) * grain_0(vec3<f32>(_S380.st_2 * vec2<f32>(5.0f), _S393 * 2.0f)))) * vec3<f32>(_S386), 0.0f) );
        return _S398;
    }
    if(_S381 == i32(2))
    {
        var _S399 : f32 = abs(_S388 * 1.2999999523162842f - 1.0f);
        var _S400 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S380.colour_14.xyz * vec3<f32>((smoothstep(0.054999999701976776f, 0.017999999225139618f, _S399) + 0.25f * smoothstep(0.25f, 0.0f, _S399))) * vec3<f32>((0.75f + 0.40000000596046448f * grain_0(vec3<f32>(_S380.st_2 * vec2<f32>(9.0f), frame_0.motion_0.x * 5.0f)))) * vec3<f32>(_S386), 0.0f) );
        return _S400;
    }
    if(_S381 == i32(6))
    {
        var _S401 : f32 = (_S380.st_2.y * 0.5f + 0.5f) * _S380.data_1.z;
        var _S402 : f32 = 0.31999999284744263f * sin(_S401 * 7.0f - frame_0.motion_0.x * 24.0f) * sin(_S401 * 2.2999999523162842f + frame_0.motion_0.x * 9.0f);
        var _S403 : f32 = _S380.st_2.x;
        var _S404 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S380.colour_14.xyz * vec3<f32>((smoothstep(0.15999999642372131f, 0.019999999552965164f, abs(_S403 - _S402)) + 0.5f * smoothstep(0.12999999523162842f, 0.019999999552965164f, abs(_S403 + _S402)) + 0.15999999642372131f * smoothstep(1.0f, 0.0f, abs(_S403)))) * vec3<f32>(_S386), 0.0f) );
        return _S404;
    }
    var _S405 : bool = _S381 == i32(5);
    if(_S405)
    {
        _S385 = 3.0f;
    }
    else
    {
        _S385 = 2.0f;
    }
    var _S406 : f32 = _S380.more_1.w;
    var _S407 : vec3<f32> = vec3<f32>(cell_0(_S380.st_2, _S380.data_1.z, _S406), _S385);
    var _S408 : f32 = _S380.more_1.y;
    var _S409 : vec3<f32> = vec3<f32>(cell_0(_S380.st_2, _S380.data_1.w, _S406), _S385);
    var _S410 : vec4<f32> = mix((textureSampleLevel((large_0), (repeat_0), ((_S407)).xy, i32(((_S407)).z), (_S408))), (textureSampleLevel((large_0), (repeat_0), ((_S409)).xy, i32(((_S409)).z), (_S408))), vec4<f32>(_S380.more_1.x)) * vec4<f32>(smoothstep(0.75999999046325684f, 0.60799998044967651f, max(abs(_S380.st_2.x), abs(_S380.st_2.y))));
    if(_S381 == i32(3))
    {
        var _S411 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S380.colour_14.xyz, 1.0f) * vec4<f32>(saturate(_S410.w * 1.7000000476837158f)) * vec4<f32>(_S380.colour_14.w) * vec4<f32>(_S386) );
        return _S411;
    }
    var _S412 : f32 = _S380.colour_14.x;
    var _S413 : f32 = cloud_0(vec3<f32>(_S380.st_2 * vec2<f32>(3.2000000476837158f) + vec2<f32>((_S406 * 7.0f)), _S387 * 4.0f + _S412));
    var _S414 : f32 = _S410.x;
    var _S415 : f32 = saturate(_S414 * 1.0499999523162842f);
    if(_S405)
    {
        _S385 = 0.44999998807907104f + 0.55000001192092896f * _S413;
    }
    else
    {
        _S385 = smoothstep(0.34000000357627869f, 1.1200000047683716f, _S414 * 0.34999999403953552f + _S413);
    }
    var _S416 : f32 = _S415 * _S385;
    var _S417 : vec3<f32> = vec3<f32>(max(_S412, max(_S380.colour_14.y, _S380.colour_14.z)));
    var _S418 : pixelOutput_6 = pixelOutput_6( vec4<f32>(pow(_S380.colour_14.xyz / _S417, vec3<f32>((1.6000000238418579f - 0.89999997615814209f * _S416 * _S416))) * _S417 * vec3<f32>(_S416) * vec3<f32>((0.10000000149011612f + 1.1000000238418579f * _S416 * _S416)) * vec3<f32>(_S386), saturate(_S410.w * 1.7000000476837158f) * _S380.colour_14.w * _S386) );
    return _S418;
}

struct pixelOutput_7
{
    @location(0) output_11 : vec4<f32>,
};

struct pixelInput_7
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn air( _S419 : pixelInput_7, @builtin(position) clip_16 : vec4<f32>) -> pixelOutput_7
{
    var _S420 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(vec2<i32>(clip_16.xy)), u32(0)));
    var _S421 : vec4<f32> = (textureLoad((plate_0), ((_S420)).xy, ((_S420)).z));
    var _S422 : vec3<f32> = ray_0(_S419.ndc_4);
    var _S423 : vec3<f32> = frame_0.eye_0.xyz;
    var _S424 : f32 = _S421.w;
    var _S425 : f32;
    if((_S424 > 0.0f))
    {
        _S425 = 1.0f / _S424;
    }
    else
    {
        _S425 = 60.0f;
    }
    var _S426 : vec3<f32> = vec3<f32>(0.0f);
    var _S427 : vec2<f32> = _S422.xz;
    var _S428 : f32 = max(length(_S427), 0.019999999552965164f);
    var i_10 : i32 = i32(0);
    var add_0 : vec3<f32> = _S426;
    loop
    {
        if((i_10 < i32(16)))
        {
        }
        else
        {
            break;
        }
        var _S429 : vec4<f32> = holes_0[i_10];
        var _S430 : f32 = _S429.w;
        if((_S430 <= 0.0f))
        {
            break;
        }
        var _S431 : vec3<f32> = _S429.xyz;
        var _S432 : vec3<f32> = _S423 + _S422 * vec3<f32>(clamp(dot((_S431 - _S423).xz, _S427) / (_S428 * _S428), 0.0f, _S425)) - _S431;
        var _S433 : f32 = _S432.y;
        var _S434 : f32 = max(_S433, 0.0f);
        var _S435 : f32 = _S430 * (0.85000002384185791f + 0.10000000149011612f * _S434);
        var _S436 : vec2<f32> = _S432.xz;
        var _S437 : f32 = length(_S436);
        var _S438 : f32 = _S437 / _S435;
        var _S439 : vec2<f32> = _S436 / vec2<f32>(max(_S437, 0.05000000074505806f)) * vec2<f32>(1.7999999523162842f);
        var add_1 : vec3<f32> = add_0 + mix(vec3<f32>(1.0f, 0.69999998807907104f, 0.31999999284744263f), vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f), vec3<f32>(saturate(_S434 * 0.5f))) * vec3<f32>(exp(- _S438 * _S438 * 2.2000000476837158f)) * vec3<f32>(exp(- _S434 * 0.75f)) * vec3<f32>((0.44999998807907104f + 1.1000000238418579f * grain_0(vec3<f32>(_S439.x + _S429.x, _S434 * 0.34999999403953552f - frame_0.motion_0.x * 1.2999999523162842f, _S439.y + _S429.z)))) * vec3<f32>(min(2.0f * _S435 / _S428, 2.5f * _S435 + 2.0f)) * vec3<f32>(smoothstep(-1.5f, 0.0f, _S433 + 1.0f)) * vec3<f32>(0.085000000894069672f) * vec3<f32>(min(_S430, 1.6000000238418579f));
        i_10 = i_10 + i32(1);
        add_0 = add_1;
    }
    var _S440 : vec3<f32> = _S423 + _S422 * vec3<f32>(min(_S425 * 0.5f, 14.0f));
    var _S441 : f32 = _S440.y;
    var _S442 : vec2<f32> = _S440.xz;
    var _S443 : f32 = smoothstep(9.5f, 17.0f, length((_S423 + _S422 * vec3<f32>(min(_S425, 40.0f))).xz)) * (1.0f - smoothstep(0.0f, 0.14000000059604645f, _S422.y)) * (1.0f - exp(- min(_S425, 60.0f) * 0.017999999225139618f)) * (0.5f + 0.80000001192092896f * cloud_0(vec3<f32>((_S423 + _S422 * vec3<f32>(min(_S425, 30.0f))).xz * vec2<f32>(0.12999999523162842f) + vec2<f32>((frame_0.motion_0.x * 0.05000000074505806f)), 1.0f)));
    var _S444 : pixelOutput_7 = pixelOutput_7( vec4<f32>(_S421.xyz * vec3<f32>((1.0f - 0.5f * _S443)) + vec3<f32>(0.016000000759959221f, 0.026000000536441803f, 0.037000000476837158f) * vec3<f32>(_S443) + (add_0 + vec3<f32>((smoothstep(-0.40000000596046448f, -3.0f, min(_S423.y, _S441 + 1.0f)) * smoothstep(9.5f, 8.0f, length(_S442)))) * vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * vec3<f32>(0.010999999940395355f) * vec3<f32>(min(_S425, 26.0f)) * vec3<f32>(smoothstep(2.0f, -24.0f, _S441)) * vec3<f32>((0.60000002384185791f + 0.80000001192092896f * cloud_0(vec3<f32>(_S442 * vec2<f32>(0.40000000596046448f), _S441 * 0.30000001192092896f - frame_0.motion_0.x * 0.89999997615814209f))))), _S424) );
    return _S444;
}

struct pixelOutput_8
{
    @location(0) output_12 : vec4<f32>,
};

struct pixelInput_8
{
    @location(0) ndc_5 : vec2<f32>,
};

@fragment
fn shrink( _S445 : pixelInput_8, @builtin(position) clip_17 : vec4<f32>) -> pixelOutput_8
{
    var w_8 : u32;
    var h_0 : u32;
    {var dim = textureDimensions((plate_0));((w_8)) = dim.x;((h_0)) = dim.y;};
    var _S446 : vec2<f32> = vec2<f32>(1.0f) / vec2<f32>(f32(w_8), f32(h_0));
    var _S447 : vec2<f32> = _S445.ndc_5 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S448 : vec2<f32> = vec2<f32>(1.5f);
    var _S449 : vec3<f32> = vec3<f32>(60.0f);
    var _S450 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(-1.0f, -1.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S451 : f32 = 1.0f / (1.0f + luma_0(_S450) * 0.34999999403953552f);
    var _S452 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(0.0f, -1.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S453 : f32 = 2.0f / (1.0f + luma_0(_S452) * 0.34999999403953552f);
    var _S454 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(1.0f, -1.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S455 : f32 = 1.0f / (1.0f + luma_0(_S454) * 0.34999999403953552f);
    var _S456 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(-1.0f, 0.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S457 : f32 = 2.0f / (1.0f + luma_0(_S456) * 0.34999999403953552f);
    var _S458 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(0.0f, 0.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S459 : f32 = 4.0f / (1.0f + luma_0(_S458) * 0.34999999403953552f);
    var _S460 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(1.0f, 0.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S461 : f32 = 2.0f / (1.0f + luma_0(_S460) * 0.34999999403953552f);
    var _S462 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(-1.0f, 1.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S463 : f32 = 1.0f / (1.0f + luma_0(_S462) * 0.34999999403953552f);
    var _S464 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + vec2<f32>(0.0f, 1.0f) * _S446 * _S448), (0.0f))).xyz, _S449);
    var _S465 : f32 = 2.0f / (1.0f + luma_0(_S464) * 0.34999999403953552f);
    var _S466 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S447 + _S446 * _S448), (0.0f))).xyz, _S449);
    var _S467 : f32 = 1.0f / (1.0f + luma_0(_S466) * 0.34999999403953552f);
    var _S468 : pixelOutput_8 = pixelOutput_8( vec4<f32>((_S450 * vec3<f32>(_S451) + _S452 * vec3<f32>(_S453) + _S454 * vec3<f32>(_S455) + _S456 * vec3<f32>(_S457) + _S458 * vec3<f32>(_S459) + _S460 * vec3<f32>(_S461) + _S462 * vec3<f32>(_S463) + _S464 * vec3<f32>(_S465) + _S466 * vec3<f32>(_S467)) / vec3<f32>((_S451 + _S453 + _S455 + _S457 + _S459 + _S461 + _S463 + _S465 + _S467)), 1.0f) );
    return _S468;
}

struct pixelOutput_9
{
    @location(0) output_13 : vec4<f32>,
};

struct pixelInput_9
{
    @location(0) ndc_6 : vec2<f32>,
};

@fragment
fn spread( _S469 : pixelInput_9, @builtin(position) clip_18 : vec4<f32>) -> pixelOutput_9
{
    var w_9 : u32;
    var h_1 : u32;
    {var dim = textureDimensions((plate_0));((w_9)) = dim.x;((h_1)) = dim.y;};
    var _S470 : vec2<f32> = vec2<f32>(1.0f) / vec2<f32>(f32(w_9), f32(h_1));
    var _S471 : vec2<f32> = _S469.ndc_6 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S472 : vec3<f32> = vec3<f32>(2.0f);
    var _S473 : pixelOutput_9 = pixelOutput_9( vec4<f32>(((textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(-1.0f, -1.0f) * _S470), (0.0f))).xyz + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(0.0f, -1.0f) * _S470), (0.0f))).xyz * _S472 + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(1.0f, -1.0f) * _S470), (0.0f))).xyz + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(-1.0f, 0.0f) * _S470), (0.0f))).xyz * _S472 + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(0.0f, 0.0f) * _S470), (0.0f))).xyz * _S472 * _S472 + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(1.0f, 0.0f) * _S470), (0.0f))).xyz * _S472 + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(-1.0f, 1.0f) * _S470), (0.0f))).xyz + (textureSampleLevel((plate_0), (smooth_0), (_S471 + vec2<f32>(0.0f, 1.0f) * _S470), (0.0f))).xyz * _S472 + (textureSampleLevel((plate_0), (smooth_0), (_S471 + _S470), (0.0f))).xyz) / vec3<f32>(16.0f) * vec3<f32>(0.86000001430511475f), 0.0f) );
    return _S473;
}

struct pixelOutput_10
{
    @location(0) output_14 : vec4<f32>,
};

struct pixelInput_10
{
    @location(0) ndc_7 : vec2<f32>,
};

@fragment
fn finish( _S474 : pixelInput_10, @builtin(position) clip_19 : vec4<f32>) -> pixelOutput_10
{
    var uv_12 : vec2<f32> = _S474.ndc_7 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S475 : vec3<f32> = (textureSampleLevel((halo_0), (smooth_0), (uv_12), (0.0f))).xyz;
    var _S476 : vec3<f32> = vec3<f32>(_S474.ndc_7 * vec2<f32>(frame_0.motion_0.w / frame_0.motion_0.z, 1.0f) * vec2<f32>(9.0f) - vec2<f32>(0.0f, frame_0.motion_0.x * 3.0f), frame_0.motion_0.x * 1.3999999761581421f);
    var c_20 : vec3<f32> = ((textureSampleLevel((plate_0), (smooth_0), (uv_12 + vec2<f32>(grain_0(_S476) - 0.5f, grain_0(_S476 + vec3<f32>(31.0f)) - 0.5f) * vec2<f32>(smoothstep(0.5f, 3.0f, _S475.x)) * vec2<f32>(0.0044999998062849045f)), (0.0f))).xyz + _S475 * vec3<f32>(0.085000000894069672f)) * vec3<f32>((1.1499999761581421f * (1.0f - 0.20000000298023224f * dot(_S474.ndc_7, _S474.ndc_7))));
    var _S477 : f32 = max(c_20.x, max(c_20.y, c_20.z));
    var c_21 : vec3<f32> = mix(c_20, vec3<f32>(_S477), vec3<f32>(saturate((_S477 - 3.0f) * 0.035000000149011612f)));
    var c_22 : vec3<f32> = saturate(c_21 * (vec3<f32>(2.5099999904632568f) * c_21 + vec3<f32>(0.029999999329447746f)) / (c_21 * (vec3<f32>(2.4300000667572021f) * c_21 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
    var n_32 : u32 = mixed_0(u32(clip_19.x) + u32(clip_19.y) * u32(4099));
    var _S478 : f32 = unit_0(&(n_32));
    var _S479 : pixelOutput_10 = pixelOutput_10( vec4<f32>(c_22 + vec3<f32>(((_S478 - 0.5f) / 255.0f)), 1.0f) );
    return _S479;
}

struct Pen_0
{
    @builtin(position) clip_20 : vec4<f32>,
    @location(0) point_0 : vec2<f32>,
    @interpolate(flat) @location(1) size_5 : vec2<f32>,
    @interpolate(flat) @location(2) colour_15 : vec3<f32>,
};

fn Pen_x24init_0( clip_21 : vec4<f32>,  point_1 : vec2<f32>,  size_6 : vec2<f32>,  colour_16 : vec3<f32>) -> Pen_0
{
    var _S480 : Pen_0;
    _S480.clip_20 = clip_21;
    _S480.point_0 = point_1;
    _S480.size_5 = size_6;
    _S480.colour_15 = colour_16;
    return _S480;
}

struct vertexInput_9
{
    @location(0) ends_0 : vec4<f32>,
    @location(1) radius_0 : f32,
    @interpolate(flat) @location(2) colour_17 : u32,
};

@vertex
fn rule( _S481 : vertexInput_9, @builtin(vertex_index) id_0 : u32) -> Pen_0
{
    var _S482 : vec2<f32> = _S481.ends_0.xy;
    var _S483 : vec2<f32> = _S481.ends_0.zw - _S482;
    var _S484 : f32 = length(_S483);
    var _S485 : vec2<f32>;
    if((_S484 > 9.9999997473787516e-05f))
    {
        _S485 = _S483 / vec2<f32>(max(_S484, 9.9999997473787516e-06f));
    }
    else
    {
        _S485 = vec2<f32>(1.0f, 0.0f);
    }
    var _S486 : vec2<f32> = vec2<f32>(- _S485.y, _S485.x);
    var _S487 : f32 = 1.0f / (720.0f * frame_0.motion_0.w);
    var _S488 : bool;
    if(id_0 == u32(1))
    {
        _S488 = true;
    }
    else
    {
        _S488 = id_0 == u32(2);
    }
    if(_S488)
    {
        _S488 = true;
    }
    else
    {
        _S488 = id_0 == u32(4);
    }
    var _S489 : f32;
    if(_S488)
    {
        _S489 = 1.0f;
    }
    else
    {
        _S489 = 0.0f;
    }
    if(id_0 == u32(2))
    {
        _S488 = true;
    }
    else
    {
        _S488 = id_0 == u32(4);
    }
    if(_S488)
    {
        _S488 = true;
    }
    else
    {
        _S488 = id_0 == u32(5);
    }
    var _S490 : f32;
    if(_S488)
    {
        _S490 = 1.0f;
    }
    else
    {
        _S490 = -1.0f;
    }
    var _S491 : f32 = _S481.radius_0 + 1.0f / _S487;
    var _S492 : f32 = mix(- _S491, _S484 + _S491, _S489);
    var _S493 : f32 = _S491 * _S490;
    var _S494 : vec2<f32> = vec2<f32>(_S487);
    return Pen_x24init_0(vec4<f32>((_S482 + _S485 * vec2<f32>(_S492) + _S486 * vec2<f32>(_S493)) * _S494 * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f), 0.0f, 1.0f), vec2<f32>(_S492, _S493) * _S494, vec2<f32>(_S484, _S481.radius_0) * _S494, pigment_0(_S481.colour_17));
}

struct pixelOutput_11
{
    @location(0) output_15 : vec4<f32>,
};

struct pixelInput_11
{
    @location(0) point_2 : vec2<f32>,
    @interpolate(flat) @location(1) size_7 : vec2<f32>,
    @interpolate(flat) @location(2) colour_18 : vec3<f32>,
};

@fragment
fn letter( _S495 : pixelInput_11, @builtin(position) clip_22 : vec4<f32>) -> pixelOutput_11
{
    var _S496 : f32 = saturate(0.5f + _S495.size_7.y - length(_S495.point_2 - vec2<f32>(clamp(_S495.point_2.x, 0.0f, _S495.size_7.x), 0.0f)));
    var _S497 : pixelOutput_11 = pixelOutput_11( vec4<f32>(_S495.colour_18 * vec3<f32>(_S496), _S496) );
    return _S497;
}
