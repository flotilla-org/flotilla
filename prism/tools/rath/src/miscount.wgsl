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
    var _S53 : Transform_std140_0 = frame_0.light_0;
    var _S54 : vec4<f32> = Transform_apply_1(&(_S53), vec4<f32>(p_9 + vec3<f32>(0.018999999389052391f) * n_5, 1.0f));
    var _S55 : vec2<f32> = _S54.xy;
    var _S56 : vec2<f32> = _S55 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S57 : bool;
    if((any((((abs(_S55)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S57 = true;
    }
    else
    {
        _S57 = ((_S54.z) <= 0.0f);
    }
    if(_S57)
    {
        _S57 = true;
    }
    else
    {
        _S57 = ((_S54.z) >= 1.0f);
    }
    if(_S57)
    {
        return 1.0f;
    }
    var _S58 : f32 = _S54.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S56), (_S58), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn below_0( y_1 : f32) -> f32
{
    return mix(0.34999999403953552f, 1.7000000476837158f, smoothstep(0.0f, -26.0f, y_1));
}

fn shine_0( s_0 : Skin_0) -> vec3<f32>
{
    var _S59 : vec3<f32> = normalize(frame_0.eye_0.xyz - s_0.p_6);
    var _S60 : f32 = dot(s_0.n_3, _S59);
    var n_6 : vec3<f32>;
    if((_S60 < 0.0f))
    {
        n_6 = normalize(s_0.n_3 - _S59 * vec3<f32>(_S60) * vec3<f32>(1.0199999809265137f));
    }
    else
    {
        n_6 = s_0.n_3;
    }
    var _S61 : f32 = s_0.p_6.y;
    var _S62 : f32 = saturate(- _S61 * 0.44999998807907104f);
    var _S63 : f32 = 1.0f - _S62;
    var _S64 : vec3<f32> = s_0.colour_4 * vec3<f32>((1.0f - 0.75f * s_0.metal_0));
    var _S65 : vec3<f32> = mix(vec3<f32>(0.035000000149011612f), s_0.colour_4, vec3<f32>(s_0.metal_0));
    var _S66 : f32 = n_6.y;
    var _S67 : f32 = 0.5f + 0.5f * _S66;
    var _S68 : vec3<f32> = vec3<f32>((saturate(dot(n_6, frame_0.sun_0.xyz)) * visibility_0(s_0.p_6, n_6) * _S63));
    var c_5 : vec3<f32> = _S64 * (_S68 * vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * vec3<f32>(0.62000000476837158f) + mix(vec3<f32>(0.017999999225139618f, 0.014999999664723873f, 0.02199999988079071f), vec3<f32>(0.034000001847743988f, 0.05000000074505806f, 0.085000000894069672f), vec3<f32>(_S67)) * vec3<f32>((1.0f - 0.60000002384185791f * _S62)));
    var _S69 : f32 = smoothstep(9.5f, 8.6000003814697266f, length(s_0.p_6.xz));
    var _S70 : f32;
    if((_S61 < -0.34999999403953552f))
    {
        _S70 = below_0(_S61);
    }
    else
    {
        _S70 = 0.34999999403953552f * smoothstep(2.5999999046325684f, -0.34999999403953552f, _S61);
    }
    var _S71 : vec3<f32> = vec3<f32>((_S69 * _S70));
    var _S72 : vec3<f32> = reflect(- _S59, n_6);
    var _S73 : f32 = mix(9.0f, 70.0f, s_0.gloss_0);
    var c_6 : vec3<f32> = c_5 + _S64 * vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S71 * vec3<f32>((0.2199999988079071f + 0.94999998807907104f * saturate(- _S66 * 0.85000002384185791f + 0.15000000596046448f))) + _S65 * (heaven_0(_S72) * vec3<f32>(2.2000000476837158f) + vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S71 * vec3<f32>(1.2999999523162842f) * vec3<f32>(saturate(- _S72.y))) + _S65 * vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * _S68 * vec3<f32>(pow(saturate(dot(_S72, frame_0.sun_0.xyz)), _S73)) * vec3<f32>((1.0f + _S73 * 0.10000000149011612f));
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
        var _S74 : Lamp_std430_0 = lamps_0[i_0];
        if(((_S74.reach_0) <= 0.0f))
        {
            break;
        }
        var _S75 : vec3<f32> = _S74.at_0 - s_0.p_6;
        var _S76 : f32 = length(_S75);
        var _S77 : f32 = saturate(1.0f - _S76 / (_S74.reach_0 * 2.2000000476837158f));
        if((_S77 <= 0.0f))
        {
            i_0 = i_0 + i32(1);
            continue;
        }
        var _S78 : vec3<f32> = _S75 / vec3<f32>(max(_S76, 0.05000000074505806f));
        c_7 = c_7 + _S74.colour_0 * vec3<f32>((_S77 * _S77 / (1.0f + _S76 * _S76 * 3.2000000476837158f / _S74.reach_0))) * (_S64 * vec3<f32>(saturate(dot(n_6, _S78) * 0.80000001192092896f + 0.20000000298023224f)) + _S65 * vec3<f32>(pow(saturate(dot(_S72, _S78)), _S73 * 0.60000002384185791f)) * vec3<f32>((1.0f + _S73 * 0.070000000298023224f)));
        i_0 = i_0 + i32(1);
    }
    return c_7 + vec3<f32>(pow(1.0f - saturate(dot(n_6, _S59)), 3.5f)) * vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * vec3<f32>((0.05000000074505806f + 0.10000000149011612f * _S67)) * vec3<f32>(_S63) * vec3<f32>((0.40000000596046448f + luma_0(s_0.colour_4))) + s_0.glow_0;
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
fn solid( _S79 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_1
{
    var _S80 : i32 = i32(_S79.ink_2.w + 0.5f);
    var n_7 : vec3<f32> = normalize(cross(dpdx(_S79.p_10), dpdy(_S79.p_10)) + vec3<f32>(9.99999993922529029e-09f, 0.0f, 0.0f));
    var _S81 : f32;
    if(((dot(n_7, normalize(frame_0.eye_0.xyz - _S79.p_10))) < 0.0f))
    {
        _S81 = -1.0f;
    }
    else
    {
        _S81 = 1.0f;
    }
    var n_8 : vec3<f32> = n_7 * vec3<f32>(_S81);
    var _S82 : f32 = _S79.p_10.x;
    var _S83 : f32 = _S79.p_10.z;
    var _S84 : f32 = atan2(_S82, _S83);
    var _S85 : vec2<f32> = _S79.p_10.xz;
    var _S86 : vec3<f32> = vec3<f32>(_S85 * vec2<f32>(0.18999999761581421f), 7.0f);
    var _S87 : vec2<f32> = dpdx(_S85);
    var _S88 : vec2<f32> = dpdy(_S85);
    var _S89 : f32 = max(dot(_S85, _S85), 0.0099999997764825821f);
    var _S90 : f32 = _S79.p_10.y;
    var _S91 : vec2<f32> = vec2<f32>(1.4323945045471191f * (_S83 * _S87.x - _S82 * _S87.y) / _S89, -0.1550000011920929f * dpdx(_S90));
    var _S92 : vec2<f32> = vec2<f32>(1.4323945045471191f * (_S83 * _S88.x - _S82 * _S88.y) / _S89, -0.1550000011920929f * dpdy(_S90));
    var _S93 : vec2<f32> = vec2<f32>(_S84 * 1.4323945045471191f, - _S90 * 0.1550000011920929f);
    var _S94 : vec3<f32> = vec3<f32>(_S93, 6.0f);
    var _S95 : vec4<f32> = (textureSampleGrad((small_0), (repeat_0), ((_S94)).xy, i32(((_S94)).z), (_S91), (_S92)));
    var _S96 : vec3<f32> = vec3<f32>(_S93 + vec2<f32>(0.0040000001899898052f, 0.0f), 6.0f);
    var _S97 : f32 = (textureSampleGrad((small_0), (repeat_0), ((_S96)).xy, i32(((_S96)).z), (_S91), (_S92))).w;
    var _S98 : vec3<f32> = vec3<f32>(_S93 + vec2<f32>(0.0f, 0.0040000001899898052f), 6.0f);
    var _S99 : f32 = (textureSampleGrad((small_0), (repeat_0), ((_S98)).xy, i32(((_S98)).z), (_S91), (_S92))).w;
    var _S100 : vec4<f32> = (textureSample((small_0), (repeat_0), ((_S86)).xy, i32(((_S86)).z)));
    var _S101 : vec3<f32> = vec3<f32>(_S86.yx * vec2<f32>(0.37000000476837158f) + vec2<f32>(0.30000001192092896f), 7.0f);
    var _S102 : vec4<f32> = (textureSample((small_0), (repeat_0), ((_S101)).xy, i32(((_S101)).z)));
    var _S103 : vec3<f32> = _S79.ink_2.xyz;
    var s_1 : Skin_0 = Skin_x24init_0(_S79.p_10, n_8, _S103, 0.0f, 0.20000000298023224f, vec3<f32>(0.0f));
    if(_S80 == i32(1))
    {
        var _S104 : pixelOutput_1 = pixelOutput_1( seen_0(_S79.p_10, _S103 * vec3<f32>(2.2000000476837158f)) );
        return _S104;
    }
    if(_S80 == i32(2))
    {
        var _S105 : vec3<f32> = - vec3<f32>(_S82, 0.0f, _S83) / vec3<f32>(max(length(_S85), 0.10000000149011612f));
        var _S106 : f32 = _S95.w;
        s_1.n_3 = normalize(_S105 + (vec3<f32>(- _S105.z, 0.0f, _S105.x) * vec3<f32>((_S97 - _S106)) + vec3<f32>(0.0f, -1.0f, 0.0f) * vec3<f32>((_S99 - _S106))) * vec3<f32>(2.4000000953674316f));
        s_1.colour_4 = _S95.xyz * vec3<f32>(1.5f) + vec3<f32>(0.0099999997764825821f);
        var _S107 : f32 = smoothstep(0.20000000298023224f, -27.0f, _S90 - min(frame_0.eye_0.y + 1.0f, 0.0f));
        var _S108 : f32 = smoothstep(2.9000000953674316f, 0.30000001192092896f, frame_0.eye_0.y);
        var _S109 : f32 = smoothstep(0.41999998688697815f, 0.05000000074505806f, _S106);
        var _S110 : vec3<f32> = vec3<f32>((0.72000002861022949f + 0.55000001192092896f * cloud_0(vec3<f32>(_S84 * 5.0f, _S90 * 0.34999999403953552f - frame_0.motion_0.x * 1.6000000238418579f, frame_0.motion_0.x * 0.30000001192092896f))));
        s_1.glow_0 = mix(vec3<f32>(1.0f, 0.20999999344348907f, 0.028000000864267349f) * vec3<f32>(0.94999998807907104f), vec3<f32>(1.0f, 0.30000001192092896f, 0.05000000074505806f) * vec3<f32>(1.0499999523162842f), vec3<f32>(_S107)) * vec3<f32>(mix(1.0f, mix(0.10000000149011612f, 1.1000000238418579f, _S107 * _S107), _S108)) * _S110 * vec3<f32>((0.15999999642372131f + _S106 * _S106 * 1.25f + _S109 * (0.34999999403953552f + 1.1000000238418579f * _S107))) * vec3<f32>(mix(1.0f, 0.62000000476837158f, _S108)) + vec3<f32>((_S108 * _S109)) * vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S110 * vec3<f32>((0.25f + 0.89999997615814209f * _S107)) + vec3<f32>(0.10000000149011612f, 1.0f, 0.30000001192092896f) * vec3<f32>(smoothstep(0.090000003576278687f, 0.0f, abs(fract(_S90 * 0.25f + 0.5f) - 0.5f) * 4.0f)) * vec3<f32>(step(0.34999999403953552f, fract(_S84 * 24.0f))) * vec3<f32>(0.89999997615814209f) * vec3<f32>(smoothstep(-1.5f, -3.0f, _S90));
    }
    else
    {
        if(_S80 == i32(3))
        {
            var _S111 : vec3<f32> = _S100.xyz;
            var _S112 : f32 = _S102.w;
            var _S113 : vec3<f32> = vec3<f32>((0.5f + _S112));
            var _S114 : vec3<f32> = vec3<f32>(0.80000001192092896f);
            s_1.colour_4 = mix(mix(vec3<f32>(luma_0(_S111)), _S111, vec3<f32>(0.37999999523162842f)) * vec3<f32>(0.36000001430511475f, 0.40000000596046448f, 0.34000000357627869f) * _S113, vec3<f32>(0.10000000149011612f, 0.071999996900558472f, 0.052000001072883606f) * _S113, vec3<f32>((smoothstep(11.600000381469727f, 9.1999998092651367f, length(_S85)) * 0.80000001192092896f * smoothstep(0.25f, 0.69999998807907104f, _S112 + 0.20000000298023224f)))) * _S114;
            var _S115 : f32 = _S100.w;
            s_1.n_3 = normalize(n_8 + vec3<f32>(dpdx(_S115), 0.0f, dpdy(_S115)) * _S114);
        }
        else
        {
            if(_S80 == i32(4))
            {
                var _S116 : pixelOutput_1 = pixelOutput_1( seen_0(_S79.p_10, embers_0(_S85, frame_0.motion_0.x)) );
                return _S116;
            }
            else
            {
                if(_S80 == i32(5))
                {
                    s_1.metal_0 = 0.80000001192092896f;
                    s_1.gloss_0 = 0.40000000596046448f;
                    s_1.glow_0 = vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * vec3<f32>(saturate((_S90 - 1.0499999523162842f) * 4.0f)) * vec3<f32>(0.5f);
                }
            }
        }
    }
    var _S117 : pixelOutput_1 = pixelOutput_1( seen_0(_S79.p_10, shine_0(s_1)) );
    return _S117;
}

fn turned_0( p_11 : vec3<f32>,  yaw_1 : f32) -> vec3<f32>
{
    var _S118 : f32 = sin(yaw_1);
    var _S119 : f32 = cos(yaw_1);
    var _S120 : f32 = p_11.x;
    var _S121 : f32 = p_11.z;
    return vec3<f32>(_S120 * _S119 + _S121 * _S118, p_11.y, - _S120 * _S118 + _S121 * _S119);
}

struct Bent_0
{
     p_12 : vec3<f32>,
     n_9 : vec3<f32>,
};

fn walk_0( p_13 : vec3<f32>,  n_10 : vec3<f32>,  g_0 : ptr<function, Placed_std430_0>) -> Bent_0
{
    var _S122 : vec3<f32> = p_13;
    var _S123 : f32 = frame_0.motion_0.x;
    var _S124 : f32 = f32((((*g_0).seed_0) & (u32(255)))) / 127.5f - 1.0f;
    var _S125 : f32 = f32((((((*g_0).seed_0) >> (u32(16)))) & (u32(255)))) / 255.0f;
    var _S126 : f32 = f32((((*g_0).seed_0) >> (u32(24)))) / 256.0f;
    var _S127 : u32 = (*g_0).stare_0;
    var _S128 : bool;
    if(((*g_0).stare_0) == u32(1))
    {
        _S128 = true;
    }
    else
    {
        _S128 = _S127 == u32(2);
    }
    var _S129 : i32 = (i32(sign((_S122.x))));
    var _S130 : bool = ((_S122.z) > -0.10000000149011612f);
    var _S131 : f32 = 1.0f - smoothstep(0.035000000149011612f, 0.20499999821186066f, _S122.y);
    var _S132 : f32 = smoothstep(0.035000000149011612f, 0.125f, _S122.y) * (1.0f - smoothstep(0.125f, 0.20499999821186066f, _S122.y));
    var _S133 : f32 = smoothstep(0.56499999761581421f, 0.72500002384185791f, _S122.y) * smoothstep(0.054999999701976776f, 0.1550000011920929f, abs(_S122.x)) * smoothstep(0.059999998658895493f, 0.15999999642372131f, _S122.z);
    var _S134 : f32 = 1.0f - _S131;
    var _S135 : f32 = smoothstep(0.10000000149011612f, 0.30000001192092896f, _S122.z) * _S134;
    var _S136 : f32 = saturate((*g_0).step_0.y);
    var _S137 : f32 = _S123 * (2.2000000476837158f - 0.15999999642372131f * _S124) + _S126;
    var _S138 : f32;
    if(((_S122.x) > 0.0f) == _S130)
    {
        _S138 = 0.0f;
    }
    else
    {
        _S138 = 0.5f;
    }
    var _S139 : f32 = fract(_S137 + _S138);
    var _S140 : f32 = saturate((_S139 - 0.56000000238418579f) / 0.43999999761581421f);
    var _S141 : f32 = 4.0f * _S140 * (1.0f - _S140);
    var _S142 : f32 = 0.5f - saturate(_S139 / 0.56000000238418579f) + smoothstep(0.0f, 1.0f, _S140);
    var _S143 : f32 = sin(_S137 * 6.2831854820251465f);
    var _S144 : f32 = _S126 * 6.2831854820251465f;
    var _S145 : f32 = sin(_S123 * 2.5999999046325684f + _S144);
    var _S146 : vec3<f32> = vec3<f32>(1.0f + 0.12999999523162842f * _S124, 1.0f - 0.064999997615814209f * _S124, 1.0f - 0.059999998658895493f * _S124);
    var _S147 : f32 = smoothstep(0.36000001430511475f, 0.49000000953674316f, _S122.z);
    _S122[i32(0)] = _S122[i32(0)] * (1.0f + 0.23000000417232513f * _S147);
    _S122[i32(2)] = _S122[i32(2)] + 0.054000001400709152f * _S147;
    _S122 = _S122 * _S146;
    var _S148 : vec3<f32> = n_10 / _S146;
    var _S149 : f32 = _S131 * 0.30000001192092896f * _S142;
    if(_S130)
    {
        _S138 = 0.046000000089406967f;
    }
    else
    {
        _S138 = -0.043000001460313797f;
    }
    _S122[i32(2)] = _S122[i32(2)] + _S136 * (_S149 + _S132 * _S138 * _S141);
    var _S150 : f32 = _S122[i32(1)] + _S131 * 0.075000002980232239f * _S141 * _S136;
    _S122[i32(0)] = _S122[i32(0)] + _S134 * 0.014000000432133675f * _S143 * _S136;
    _S122[i32(1)] = _S150 + _S134 * (0.016000000759959221f * (_S143 * _S143 - 0.5f) * _S136 + 0.0070000002160668373f * _S145);
    var _S151 : f32 = f32(_S129);
    var _S152 : f32 = sin(_S123 * 5.0f + _S144 + _S151);
    if(_S128)
    {
        _S138 = 0.11999999731779099f;
    }
    else
    {
        _S138 = 0.85000002384185791f * _S125 + 0.15000000596046448f + 0.090000003576278687f * _S152;
    }
    var _S153 : f32 = _S133 * _S138;
    _S122[i32(0)] = _S122[i32(0)] + _S151 * (0.043999999761581421f * _S153 - 0.026000000536441803f * _S133);
    _S122[i32(1)] = _S122[i32(1)] + (0.02500000037252903f * _S133 - 0.086999997496604919f * _S153);
    _S122[i32(2)] = _S122[i32(2)] - 0.037999998778104782f * _S153;
    if(_S128)
    {
        _S138 = 0.41999998688697815f;
    }
    else
    {
        _S138 = 0.10000000149011612f * sin(_S123 * 0.69999998807907104f + _S144);
    }
    var _S154 : f32 = _S138 * _S135;
    var _S155 : vec3<f32> = vec3<f32>(0.0f, 0.43999999761581421f, 0.11999999731779099f) * _S146;
    var _S156 : vec3<f32> = _S122 - _S155;
    var _S157 : f32 = sin(_S154);
    var _S158 : f32 = cos(_S154);
    var _S159 : f32 = _S156.y;
    var _S160 : f32 = _S156.z;
    var _S161 : vec3<f32> = _S155 + vec3<f32>(_S156.x, _S159 * _S158 + _S160 * _S157, _S160 * _S158 - _S159 * _S157);
    _S122 = _S161;
    var _S162 : f32 = _S148.y;
    var _S163 : f32 = _S148.z;
    var _S164 : vec3<f32> = vec3<f32>(_S148.x, _S162 * _S158 + _S163 * _S157, _S163 * _S158 - _S162 * _S157);
    var b_0 : Bent_0;
    b_0.p_12 = (*g_0).at_1 + vec3<f32>((*g_0).size_0) * turned_0(_S161, (*g_0).yaw_0);
    b_0.n_9 = turned_0(_S164, (*g_0).yaw_0);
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
    var _S165 : Model_0;
    _S165.clip_6 = clip_7;
    _S165.p_14 = p_15;
    _S165.n_11 = n_12;
    _S165.uv_0 = uv_1;
    _S165.c_8 = c_9;
    _S165.own_0 = own_1;
    _S165.who_0 = who_1;
    return _S165;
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
fn herd( _S166 : vertexInput_2, @builtin(instance_index) i_1 : u32) -> Model_0
{
    var _S167 : vec3<f32> = _S166.n_13.xyz;
    var _S168 : Placed_std430_0 = crowd_0[i_1];
    var _S169 : Bent_0 = walk_0(_S166.p_16, _S167, &(_S168));
    var _S170 : Transform_std140_0 = frame_0.camera_0;
    var _S171 : vec4<f32> = Transform_apply_1(&(_S170), vec4<f32>(_S169.p_12, 1.0f));
    return Model_x24init_0(_S171, _S169.p_12, _S169.n_9, _S166.uv_2, _S166.c_10.xyz, _S166.p_16, i_1);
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
fn herdSun( _S172 : vertexInput_3, @builtin(instance_index) i_2 : u32) -> vertexOutput_1
{
    var _S173 : Transform_std140_0 = frame_0.light_0;
    var _S174 : vec3<f32> = _S172.n_14.xyz;
    var _S175 : Placed_std430_0 = crowd_0[i_2];
    var _S176 : Bent_0 = walk_0(_S172.p_17, _S174, &(_S175));
    var _S177 : vec4<f32> = Transform_apply_1(&(_S173), vec4<f32>(_S176.p_12, 1.0f));
    var _S178 : vertexOutput_1 = vertexOutput_1( _S177 );
    return _S178;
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
fn pigs( _S179 : pixelInput_2, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_2
{
    var _S180 : Placed_std430_0 = crowd_0[_S179.who_2];
    var _S181 : vec3<f32> = vec3<f32>(_S179.uv_4, 0.0f);
    var _S182 : vec3<f32> = vec3<f32>(_S179.uv_4, 1.0f);
    var _S183 : vec3<f32> = (textureSample((small_0), (repeat_0), ((_S182)).xy, i32(((_S182)).z))).xyz;
    var _S184 : vec3<f32> = vec3<f32>(2.0f);
    var _S185 : vec3<f32> = vec3<f32>(_S180.spare_1.x);
    var n_16 : vec3<f32> = normalize(mix(normalize(_S179.n_15), turned_0(normalize(select(vec3<f32>(1.0549999475479126f) * pow(max(_S183, vec3<f32>(9.9999997473787516e-06f)), vec3<f32>(0.4166666567325592f)) - vec3<f32>(0.054999999701976776f), _S183 * vec3<f32>(12.920000076293945f), (_S183 <= vec3<f32>(0.0031308000907301903f))) * _S184 - vec3<f32>(1.0f)), _S180.yaw_0), _S185));
    var _S186 : f32 = _S179.own_2.z;
    var _S187 : f32 = smoothstep(0.4050000011920929f, 0.48399999737739563f, _S186);
    var _S188 : f32 = _S179.own_2.x;
    var _S189 : f32 = abs(_S188);
    var _S190 : f32 = _S179.own_2.y;
    var _S191 : f32 = _S187 * smoothstep(0.020999999716877937f, 0.008999999612569809f, length(vec2<f32>(_S189 - 0.032999999821186066f, _S190 - 0.42599999904632568f) * vec2<f32>(1.0f, 0.75999999046325684f)));
    var _S192 : f32 = smoothstep(0.5690000057220459f, 0.70800000429153442f, _S190) * smoothstep(0.064999997615814209f, 0.14200000464916229f, _S189);
    var _S193 : vec3<f32> = vec3<f32>((0.60000002384185791f + 0.80000001192092896f * f32(((((_S180.seed_0) >> (u32(8)))) & (u32(255)))) / 255.0f));
    const _S194 : vec3<f32> = vec3<f32>(0.52999997138977051f, 0.15999999642372131f, 0.11800000071525574f);
    var s_2 : Skin_0 = Skin_x24init_0(_S179.p_18, n_16, mix(mix(_S179.c_12 * vec3<f32>(0.56000000238418579f, 0.51999998092651367f, 0.5f), (textureSample((small_0), (repeat_0), ((_S181)).xy, i32(((_S181)).z))).xyz, _S185) * vec3<f32>(0.15000000596046448f, 0.11100000143051147f, 0.093999996781349182f) * _S193 + vec3<f32>(0.089000001549720764f, 0.061000000685453415f, 0.034000001847743988f) * vec3<f32>((smoothstep(0.11500000208616257f, 0.045000001788139343f, abs(_S186 - 0.090000003576278687f + 0.18000000715255737f * _S188)) * f32((((_S180.seed_0) & (u32(7)))) == u32(1)))), _S194, vec3<f32>((_S187 + 0.47999998927116394f * _S192))) * vec3<f32>((1.0f - 0.95999997854232788f * _S191)), 0.0f, 0.15999999642372131f + 0.31999999284744263f * _S187, vec3<f32>(0.0f));
    var _S195 : bool = (_S180.stare_0) == u32(1);
    var _S196 : bool;
    if(_S195)
    {
        _S196 = true;
    }
    else
    {
        _S196 = (_S180.called_0) == u32(1);
    }
    var _S197 : vec3<f32>;
    if(_S196)
    {
        _S197 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
    }
    else
    {
        _S197 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
    }
    var _S198 : f32 = smoothstep(0.052000001072883606f, 0.029999999329447746f, length(vec3<f32>(_S189, _S179.own_2.yz) - vec3<f32>(0.11800000071525574f, 0.5350000262260437f, 0.26199999451637268f)));
    var _S199 : vec3<f32>;
    if((_S180.stare_0) == u32(0))
    {
        _S199 = vec3<f32>(0.05000000074505806f, 0.026000000536441803f, 0.012000000104308128f);
    }
    else
    {
        if((_S180.stare_0) == u32(3))
        {
            _S199 = vec3<f32>(1.0f, 0.40000000596046448f, 0.059999998658895493f) * _S184;
        }
        else
        {
            _S199 = _S197 * vec3<f32>(6.0f) + vec3<f32>(0.40000000596046448f);
        }
    }
    s_2.glow_0 = _S199 * vec3<f32>(_S198) + _S194 * vec3<f32>((_S192 * (0.048000000417232513f + 0.12999999523162842f * saturate(dot(- n_16, frame_0.sun_0.xyz))) + 0.11999999731779099f * _S187 * (1.0f - _S191)));
    var _S200 : f32 = pow(1.0f - saturate(dot(n_16, normalize(frame_0.eye_0.xyz - _S179.p_18))), 2.0f);
    var _S201 : f32 = _S180.spare_1.y;
    if((_S201 < 0.0f))
    {
        _S199 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
    }
    else
    {
        _S199 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
    }
    s_2.glow_0 = s_2.glow_0 + _S199 * vec3<f32>(abs(_S201)) * vec3<f32>(smoothstep(0.25f, 0.49000000953674316f, _S190)) * vec3<f32>((0.070000000298023224f + _S200 * 0.86000001430511475f)) * _S193;
    if((_S180.called_0) != u32(0))
    {
        s_2.glow_0 = s_2.glow_0 + mix(vec3<f32>(0.10000000149011612f, 1.0f, 0.30000001192092896f), _S197, vec3<f32>(0.55000001192092896f)) * vec3<f32>((_S200 * 0.75f + smoothstep(0.054999999701976776f, 0.0f, abs(grain_0(_S179.own_2 * vec3<f32>(9.0f, 8.0f, 7.0f) + vec3<f32>(f32(((_S180.seed_0) & (u32(31)))))) - 0.5f)) * 1.5f + 0.05000000074505806f));
    }
    else
    {
        if(_S195)
        {
            _S196 = true;
        }
        else
        {
            _S196 = (_S180.stare_0) == u32(2);
        }
        if(_S196)
        {
            s_2.glow_0 = s_2.glow_0 + _S197 * vec3<f32>(_S200) * vec3<f32>(0.44999998807907104f);
        }
    }
    var _S202 : pixelOutput_2 = pixelOutput_2( seen_0(_S179.p_18, shine_0(s_2)) );
    return _S202;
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
    var _S203 : u32 = i_3 * u32(16);
    var p_20 : vec3<f32>;
    var n_18 : vec3<f32>;
    if((i_3 < u32(2)))
    {
        var _S204 : Transform_std430_0 = bones_0[_S203 + v_1.j_2[i32(0)]];
        var _S205 : vec4<f32> = vec4<f32>(v_1.p_19, 1.0f);
        var _S206 : vec4<f32> = Transform_apply_0(&(_S204), _S205);
        var _S207 : vec3<f32> = vec3<f32>(v_1.w_3[i32(0)]);
        var _S208 : vec3<f32> = _S207 * _S206.xyz;
        var _S209 : vec4<f32> = vec4<f32>(v_1.n_17.xyz, 0.0f);
        var _S210 : vec4<f32> = Transform_apply_0(&(_S204), _S209);
        var _S211 : vec3<f32> = _S207 * _S210.xyz;
        var _S212 : Transform_std430_0 = bones_0[_S203 + v_1.j_2[i32(1)]];
        var _S213 : vec4<f32> = Transform_apply_0(&(_S212), _S205);
        var _S214 : vec3<f32> = vec3<f32>(v_1.w_3[i32(1)]);
        var p_21 : vec3<f32> = _S208 + _S214 * _S213.xyz;
        var _S215 : vec4<f32> = Transform_apply_0(&(_S212), _S209);
        var n_19 : vec3<f32> = _S211 + _S214 * _S215.xyz;
        var _S216 : Transform_std430_0 = bones_0[_S203 + v_1.j_2[i32(2)]];
        var _S217 : vec4<f32> = Transform_apply_0(&(_S216), _S205);
        var _S218 : vec3<f32> = vec3<f32>(v_1.w_3[i32(2)]);
        var p_22 : vec3<f32> = p_21 + _S218 * _S217.xyz;
        var _S219 : vec4<f32> = Transform_apply_0(&(_S216), _S209);
        var n_20 : vec3<f32> = n_19 + _S218 * _S219.xyz;
        var _S220 : Transform_std430_0 = bones_0[_S203 + v_1.j_2[i32(3)]];
        var _S221 : vec4<f32> = Transform_apply_0(&(_S220), _S205);
        var _S222 : vec3<f32> = vec3<f32>(v_1.w_3[i32(3)]);
        var p_23 : vec3<f32> = p_22 + _S222 * _S221.xyz;
        var _S223 : vec4<f32> = Transform_apply_0(&(_S220), _S209);
        var n_21 : vec3<f32> = n_20 + _S222 * _S223.xyz;
        p_20 = p_23;
        n_18 = n_21;
    }
    else
    {
        var _S224 : Transform_std430_0 = bones_0[u32(32) + i_3 - u32(2)];
        var _S225 : vec4<f32> = Transform_apply_0(&(_S224), vec4<f32>(v_1.p_19, 1.0f));
        var _S226 : vec3<f32> = _S225.xyz;
        var _S227 : vec4<f32> = Transform_apply_0(&(_S224), vec4<f32>(v_1.n_17.xyz, 0.0f));
        var _S228 : vec3<f32> = _S227.xyz;
        p_20 = _S226;
        n_18 = _S228;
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
fn body( _S229 : vertexInput_4, @builtin(instance_index) i_4 : u32) -> Model_0
{
    var _S230 : M_0 = M_0( _S229.p_24, _S229.n_22, _S229.uv_6, _S229.c_14, _S229.j_3, _S229.w_4 );
    var _S231 : Bent_0 = posed_0(_S230, i_4);
    var _S232 : Transform_std140_0 = frame_0.camera_0;
    var _S233 : vec4<f32> = Transform_apply_1(&(_S232), vec4<f32>(_S231.p_12, 1.0f));
    return Model_x24init_0(_S233, _S231.p_12, _S231.n_9, _S229.uv_6, _S229.c_14.xyz, _S229.p_24, i_4);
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
fn bodySun( _S234 : vertexInput_5, @builtin(instance_index) i_5 : u32) -> vertexOutput_2
{
    var _S235 : M_0 = M_0( _S234.p_25, _S234.n_23, _S234.uv_7, _S234.c_15, _S234.j_4, _S234.w_5 );
    var _S236 : Transform_std140_0 = frame_0.light_0;
    var _S237 : vec4<f32> = Transform_apply_1(&(_S236), vec4<f32>(posed_0(_S235, i_5).p_12, 1.0f));
    var _S238 : vertexOutput_2 = vertexOutput_2( _S237 );
    return _S238;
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
fn dressed( _S239 : pixelInput_3, @builtin(position) clip_9 : vec4<f32>) -> pixelOutput_3
{
    var _S240 : u32 = ((_S239.who_3) & (u32(1)));
    var _S241 : vec3<f32> = vec3<f32>(_S239.uv_8, f32(_S240));
    var _S242 : vec4<f32> = (textureSample((large_0), (repeat_0), ((_S241)).xy, i32(((_S241)).z)));
    var _S243 : vec3<f32> = vec3<f32>(_S239.uv_8, 5.0f);
    var _S244 : vec4<f32> = (textureSample((small_0), (repeat_0), ((_S243)).xy, i32(((_S243)).z)));
    var _S245 : bool = ((_S239.who_3) >= u32(2));
    var _S246 : vec4<f32>;
    if(_S245)
    {
        _S246 = _S244;
    }
    else
    {
        _S246 = _S242;
    }
    var _S247 : f32 = smoothstep(0.34999999403953552f, 0.75f, _S246.w);
    var _S248 : f32 = _S246.x;
    var _S249 : f32 = _S246.y;
    var _S250 : f32 = _S246.z;
    var _S251 : f32 = max(_S248, max(_S249, _S250));
    var _S252 : f32 = min(_S248, min(_S249, _S250));
    var _S253 : f32;
    if((_S239.who_3) == u32(0))
    {
        _S253 = 1.0f;
    }
    else
    {
        _S253 = 0.0f;
    }
    var _S254 : f32 = 1.0f - _S247;
    var _S255 : vec3<f32> = _S246.xyz;
    var _S256 : vec3<f32> = mix(_S255, vec3<f32>(luma_0(_S255)) * vec3<f32>(0.20999999344348907f, 0.05000000074505806f, 0.016000000759959221f), vec3<f32>((_S253 * _S254 * smoothstep(0.60000002384185791f, 0.6600000262260437f, _S239.own_3.y) * smoothstep(0.41999998688697815f, 0.2199999988079071f, (_S251 - _S252) / max(_S251, 0.0099999997764825821f)))));
    var _S257 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S239.p_26);
    var _S258 : vec3<f32> = normalize(_S239.n_24);
    var s_3 : Skin_0 = Skin_x24init_0(_S239.p_26, _S258, _S256 * vec3<f32>(mix(1.25f, 1.5f, _S247)), _S247, mix(0.15000000596046448f, 0.75f, _S247), vec3<f32>(0.0f));
    var _S259 : bool = _S240 == u32(0);
    var _S260 : vec3<f32>;
    if(_S259)
    {
        _S260 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
    }
    else
    {
        _S260 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
    }
    if(_S245)
    {
        if(_S259)
        {
            _S260 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f);
        }
        else
        {
            _S260 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f);
        }
    }
    var _S261 : vec3<f32> = _S260 * vec3<f32>(pow(1.0f - saturate(dot(_S258, _S257)), 2.5999999046325684f));
    if(_S245)
    {
        _S253 = 0.40000000596046448f;
    }
    else
    {
        _S253 = 0.10000000149011612f;
    }
    s_3.glow_0 = _S261 * vec3<f32>(_S253) + _S256 * vec3<f32>(_S254) * vec3<f32>(0.05000000074505806f);
    if(_S245)
    {
        s_3.glow_0 = s_3.glow_0 + _S260 * vec3<f32>(smoothstep(0.27000001072883606f, 0.41999998688697815f, _S239.own_3.z)) * vec3<f32>(1.1000000238418579f) * vec3<f32>((0.69999998807907104f + 0.30000001192092896f * sin(frame_0.motion_0.x * 9.0f)));
    }
    var _S262 : pixelOutput_3 = pixelOutput_3( seen_0(_S239.p_26, shine_0(s_3)) );
    return _S262;
}

fn stood_0( p_27 : vec3<f32>,  n_25 : vec3<f32>,  g_1 : ptr<function, Placed_std430_0>) -> Bent_0
{
    var _S263 : vec3<f32> = p_27;
    _S263[i32(0)] = _S263[i32(0)] + p_27.y * (*g_1).step_0.x;
    _S263[i32(2)] = _S263[i32(2)] + _S263.y * (*g_1).step_0.y;
    var b_1 : Bent_0;
    b_1.p_12 = (*g_1).at_1 + vec3<f32>((*g_1).size_0) * turned_0(_S263, (*g_1).yaw_0);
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
fn stand( _S264 : vertexInput_6, @builtin(instance_index) i_6 : u32) -> Model_0
{
    var _S265 : vec3<f32> = _S264.n_26.xyz;
    var _S266 : Placed_std430_0 = crowd_0[i_6];
    var _S267 : Bent_0 = stood_0(_S264.p_28, _S265, &(_S266));
    var _S268 : Transform_std140_0 = frame_0.camera_0;
    var _S269 : vec4<f32> = Transform_apply_1(&(_S268), vec4<f32>(_S267.p_12, 1.0f));
    return Model_x24init_0(_S269, _S267.p_12, _S267.n_9, _S264.uv_9, _S264.c_17.xyz, _S264.p_28, i_6);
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
fn standSun( _S270 : vertexInput_7, @builtin(instance_index) i_7 : u32) -> vertexOutput_3
{
    var _S271 : Transform_std140_0 = frame_0.light_0;
    var _S272 : vec3<f32> = _S270.n_27.xyz;
    var _S273 : Placed_std430_0 = crowd_0[i_7];
    var _S274 : Bent_0 = stood_0(_S270.p_29, _S272, &(_S273));
    var _S275 : vec4<f32> = Transform_apply_1(&(_S271), vec4<f32>(_S274.p_12, 1.0f));
    var _S276 : vertexOutput_3 = vertexOutput_3( _S275 );
    return _S276;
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
fn stones( _S277 : pixelInput_4, @builtin(position) clip_10 : vec4<f32>) -> pixelOutput_4
{
    var _S278 : Placed_std430_0 = crowd_0[_S277.who_4];
    var _S279 : vec3<f32> = vec3<f32>(_S277.uv_11, f32(_S278.stare_0));
    var s_4 : Skin_0 = Skin_x24init_0(_S277.p_30, normalize(_S277.n_28), (textureSample((small_0), (repeat_0), ((_S279)).xy, i32(((_S279)).z))).xyz * vec3<f32>(0.62000000476837158f), 0.0f, 0.20000000298023224f, vec3<f32>(0.0f));
    var _S280 : f32 = smoothstep(0.2199999988079071f, 0.55000001192092896f, 1.0f - luma_0((textureSampleBias((small_0), (repeat_0), ((_S279)).xy, i32(((_S279)).z), (1.6000000238418579f))).xyz) / max(luma_0((textureSampleBias((small_0), (repeat_0), ((_S279)).xy, i32(((_S279)).z), (4.5999999046325684f))).xyz), 0.0040000001899898052f));
    var _S281 : f32 = 0.75f + 0.25f * sin(frame_0.motion_0.x * 2.4000000953674316f + _S277.own_4.y * 7.0f);
    if((_S278.called_0) == u32(1))
    {
        s_4.glow_0 = vec3<f32>(0.92000001668930054f, 0.40999999642372131f, 0.019999999552965164f) * vec3<f32>(_S280) * vec3<f32>(4.5f) * vec3<f32>(_S281);
    }
    else
    {
        if((_S278.called_0) == u32(2))
        {
            s_4.glow_0 = vec3<f32>(0.070000000298023224f, 0.31999999284744263f, 0.80000001192092896f) * vec3<f32>(_S280) * vec3<f32>(6.0f) * vec3<f32>(_S281);
        }
        else
        {
            s_4.glow_0 = vec3<f32>(0.10000000149011612f, 1.0f, 0.30000001192092896f) * vec3<f32>(_S280) * vec3<f32>(0.029999999329447746f) * vec3<f32>(_S281);
        }
    }
    var _S282 : pixelOutput_4 = pixelOutput_4( seen_0(_S277.p_30, shine_0(s_4)) );
    return _S282;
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
    var _S283 : Blade_0;
    _S283.clip_11 = clip_12;
    _S283.p_31 = p_32;
    _S283.n_29 = n_30;
    _S283.high_0 = high_1;
    return _S283;
}

@vertex
fn grow(@builtin(vertex_index) v_2 : u32, @builtin(instance_index) i_8 : u32) -> Blade_0
{
    var r_2 : u32 = mixed_0(i_8 * u32(747796405) + u32(11));
    var _S284 : f32 = unit_0(&(r_2));
    var _S285 : f32 = _S284 * 6.2831854820251465f;
    var _S286 : f32 = unit_0(&(r_2));
    var _S287 : f32 = 10.050000190734863f + 8.5f * pow(_S286, 1.5f);
    var _S288 : f32 = sin(_S285);
    var _S289 : f32 = cos(_S285);
    var _S290 : vec3<f32> = vec3<f32>(_S288, 0.0f, _S289);
    var _S291 : f32 = grain_0(vec3<f32>(vec2<f32>(_S288, _S289) * vec2<f32>(_S287) * vec2<f32>(0.89999997615814209f), 2.0f));
    var _S292 : f32 = unit_0(&(r_2));
    var _S293 : f32 = (0.14000000059604645f + 0.41999998688697815f * _S292) * smoothstep(0.2199999988079071f, 0.62000000476837158f, _S291) * (0.55000001192092896f + 0.090000003576278687f * (_S287 - 9.0f));
    var _S294 : f32;
    if((_S287 < 13.0f))
    {
        _S294 = mix(0.44999998807907104f, 0.30000001192092896f, (_S287 - 9.6499996185302734f) / 3.3499999046325684f);
    }
    else
    {
        if((_S287 < 15.0f))
        {
            _S294 = mix(0.30000001192092896f, 1.5f, (_S287 - 13.0f) * 0.5f);
        }
        else
        {
            _S294 = mix(1.5f, 0.0f, (_S287 - 15.0f) * 0.5f);
        }
    }
    var _S295 : f32 = unit_0(&(r_2));
    var _S296 : f32 = _S295 * 6.2831854820251465f;
    var _S297 : vec3<f32> = vec3<f32>(cos(_S296), 0.0f, sin(_S296));
    var _S298 : f32 = unit_0(&(r_2));
    var _S299 : f32 = _S298 - 0.5f;
    var _S300 : f32 = unit_0(&(r_2));
    var _S301 : vec3<f32> = vec3<f32>(_S299, 0.0f, _S300 - 0.5f) * vec3<f32>(0.69999998807907104f);
    var _S302 : f32 = 0.15999999642372131f * sin(frame_0.motion_0.x * 1.7000000476837158f + _S288 * _S287 * 0.60000002384185791f) + 0.070000000298023224f * sin(frame_0.motion_0.x * 4.0999999046325684f + f32((i_8 & (u32(63)))));
    var _S303 : f32 = shape_0[v_2].y;
    var _S304 : vec3<f32> = vec3<f32>(_S303);
    var _S305 : vec3<f32> = _S290 * vec3<f32>(_S287) + vec3<f32>(0.0f, _S294 - 0.029999999329447746f, 0.0f) + _S297 * vec3<f32>(shape_0[v_2].x) * vec3<f32>(0.017999999225139618f) * vec3<f32>((1.0f + _S287 * 0.05000000074505806f)) + vec3<f32>(0.0f, _S303 * _S293, 0.0f) + (_S301 + vec3<f32>(_S302, 0.0f, _S302 * 0.60000002384185791f)) * _S304 * _S304 * vec3<f32>(_S293);
    var _S306 : Transform_std140_0 = frame_0.camera_0;
    var _S307 : vec4<f32> = Transform_apply_1(&(_S306), vec4<f32>(_S305, 1.0f));
    return Blade_x24init_0(_S307, _S305, normalize(vec3<f32>(- _S288 * 0.5f, 1.0f, - _S289 * 0.5f) + _S301), _S303);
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
fn blades( _S308 : pixelInput_5, @builtin(position) clip_13 : vec4<f32>) -> pixelOutput_5
{
    var _S309 : pixelOutput_5 = pixelOutput_5( seen_0(_S308.p_33, shine_0(Skin_x24init_0(_S308.p_33, normalize(_S308.n_31), mix(vec3<f32>(0.0080000003799796104f, 0.010999999940395355f, 0.0080000003799796104f), vec3<f32>(0.075000002980232239f, 0.082000002264976501f, 0.048000000417232513f), vec3<f32>(_S308.high_2)), 0.0f, 0.30000001192092896f, vec3<f32>(0.0f)))) );
    return _S309;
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
fn burn( _S310 : vertexInput_8, @builtin(vertex_index) corner_0 : u32) -> Spark_0
{
    var _S311 : Emitter_std430_0 = emitters_0[((_S310.word_1) >> (u32(12)))];
    var _S312 : f32 = frame_0.motion_0.x;
    var _S313 : u32 = (((_S310.word_1) & (u32(4095)))) * u32(2654435761);
    var _S314 : u32 = (bitcast<u32>((_S311.at_2.x))) * u32(31);
    var r_3 : u32 = mixed_0((((((_S313 ^ ((bitcast<u32>((_S311.born_0)))))) ^ (_S314))) ^ (((bitcast<u32>((_S311.at_2.z))) * u32(17)))));
    var age_0 : f32;
    var _S315 : bool;
    if(((_S311.again_0) > 0.0f))
    {
        if(((_S311.kind_0) >= u32(7)))
        {
            _S315 = true;
        }
        else
        {
            _S315 = (_S311.kind_0) == u32(5);
        }
        if(_S315)
        {
            var _S316 : f32 = _S312 / _S311.life_0;
            if((_S311.kind_0) == u32(5))
            {
                age_0 = _S311.spread_0 * 0.37000000476837158f;
            }
            else
            {
                var _S317 : f32 = unit_0(&(r_3));
                age_0 = _S317;
            }
            var _S318 : f32 = _S316 + age_0;
            r_3 = mixed_0((((_S313 ^ ((u32(i32(floor(_S318))) * u32(97))))) ^ (_S314)));
            age_0 = fract(_S318) * _S311.life_0;
        }
        else
        {
            age_0 = 0.0f;
        }
    }
    else
    {
        if((_S311.kind_0) == u32(3))
        {
            age_0 = 0.2199999988079071f;
        }
        else
        {
            if((_S311.kind_0) == u32(4))
            {
                age_0 = 0.10000000149011612f;
            }
            else
            {
                if(((_S311.kind_0) >= u32(7)))
                {
                    age_0 = 0.10000000149011612f;
                }
                else
                {
                    age_0 = 0.0f;
                }
            }
        }
        var _S319 : f32 = _S312 - _S311.born_0;
        var _S320 : f32 = unit_0(&(r_3));
        age_0 = _S319 - _S320 * age_0 * _S311.life_0;
    }
    var _S321 : f32 = age_0 / _S311.life_0;
    var o_0 : Spark_0;
    o_0.clip_14 = vec4<f32>(2.0f, 2.0f, 2.0f, 1.0f);
    o_0.st_0 = square_0[corner_0];
    var _S322 : vec3<f32> = vec3<f32>(0.0f);
    o_0.p_34 = _S322;
    o_0.colour_6 = vec4<f32>(0.0f);
    o_0.data_0 = vec4<f32>(f32(_S311.kind_0), _S321, 0.0f, 0.0f);
    o_0.more_0 = vec4<f32>(0.0f, 0.0f, 0.30000001192092896f, 1.0f);
    if((age_0 < 0.0f))
    {
        _S315 = true;
    }
    else
    {
        _S315 = (_S321 >= 1.0f);
    }
    if(_S315)
    {
        return o_0;
    }
    var _S323 : f32 = unit_0(&(r_3));
    var _S324 : f32 = _S323 * 6.2831854820251465f;
    var _S325 : vec3<f32> = vec3<f32>(cos(_S324), 0.0f, sin(_S324));
    var _S326 : f32 = unit_0(&(r_3));
    var _S327 : vec3<f32> = vec3<f32>(_S311.spread_0);
    var _S328 : vec3<f32> = _S325 * vec3<f32>(sqrt(_S326)) * _S327;
    var _S329 : f32 = unit_0(&(r_3));
    var _S330 : f32 = unit_0(&(r_3));
    var _S331 : vec3<f32> = frame_0.eye_0.xyz;
    if(((_S311.kind_0) <= u32(2)))
    {
        if((_S311.kind_0) == u32(0))
        {
            age_0 = _S311.size_1 * (1.0f - pow(1.0f - _S321, 3.0f));
        }
        else
        {
            age_0 = _S311.size_1 * 1.2999999523162842f;
        }
        var p_35 : vec3<f32> = _S311.at_2 + vec3<f32>(square_0[corner_0].x, 0.0f, square_0[corner_0].y) * vec3<f32>(age_0);
        o_0.data_0[i32(2)] = _S311.speed_0;
        o_0.data_0[i32(3)] = _S311.dir_0.y;
        o_0.more_0[i32(2)] = 0.34999999403953552f;
        o_0.p_34 = p_35;
        o_0.colour_6 = vec4<f32>(_S311.colour_1, 0.0f);
        var _S332 : Transform_std140_0 = frame_0.camera_0;
        var _S333 : vec4<f32> = Transform_apply_1(&(_S332), vec4<f32>(p_35, 1.0f));
        o_0.clip_14 = _S333;
        return o_0;
    }
    if((_S311.kind_0) == u32(6))
    {
        var _S334 : vec3<f32> = _S311.at_2 + _S311.dir_0 * vec3<f32>((square_0[corner_0].y * 0.5f + 0.5f));
        var p_36 : vec3<f32> = _S334 + normalize(cross(_S311.dir_0, _S331 - _S334) + vec3<f32>(9.9999997473787516e-06f, 0.0f, 0.0f)) * vec3<f32>(square_0[corner_0].x) * vec3<f32>(_S311.size_1) * vec3<f32>(3.0f);
        o_0.p_34 = p_36;
        o_0.colour_6 = vec4<f32>(_S311.colour_1 * vec3<f32>((1.0f - _S321)), 0.0f);
        o_0.data_0[i32(2)] = length(_S311.dir_0);
        o_0.more_0[i32(2)] = 0.11999999731779099f;
        var _S335 : Transform_std140_0 = frame_0.camera_0;
        var _S336 : vec4<f32> = Transform_apply_1(&(_S335), vec4<f32>(p_36, 1.0f));
        o_0.clip_14 = _S336;
        return o_0;
    }
    if((_S311.kind_0) == u32(7))
    {
        _S315 = true;
    }
    else
    {
        _S315 = (_S311.kind_0) == u32(10);
    }
    var tall_0 : f32;
    var wide_0 : f32;
    var v_4 : vec3<f32>;
    var p_37 : vec3<f32>;
    var colour_7 : vec3<f32>;
    if(_S315)
    {
        var _S337 : f32 = unit_0(&(r_3));
        var _S338 : f32 = unit_0(&(r_3));
        var _S339 : f32 = unit_0(&(r_3));
        var _S340 : bool = (_S311.kind_0) == u32(10);
        var _S341 : vec3<f32> = _S311.dir_0 + normalize(vec3<f32>(_S337, _S338, _S339) * vec3<f32>(2.0f) - vec3<f32>(1.0f) + vec3<f32>(9.9999997473787516e-05f)) * vec3<f32>(0.62000000476837158f);
        if(_S340)
        {
            v_4 = _S325 * vec3<f32>(0.92000001668930054f);
        }
        else
        {
            v_4 = _S328 * vec3<f32>(0.2199999988079071f);
        }
        var _S342 : vec3<f32> = normalize(_S341 + v_4) * vec3<f32>(_S311.speed_0) * vec3<f32>((0.25f + 0.94999998807907104f * _S329 * _S329));
        if(((length(_S311.dir_0)) > 1.1000000238418579f))
        {
            tall_0 = _S311.speed_0;
        }
        else
        {
            tall_0 = 0.0f;
        }
        var v_5 : vec3<f32> = _S342 + _S311.dir_0 * vec3<f32>(tall_0);
        if(_S340)
        {
            v_4 = _S325 * _S327 * vec3<f32>((0.72000002861022949f + 0.2800000011920929f * _S330));
        }
        else
        {
            v_4 = _S328;
        }
        var p_38 : vec3<f32> = _S311.at_2 + (v_4 + dragged_0(v_5, age_0));
        var v_6 : vec3<f32> = v_5 * vec3<f32>(exp(-1.5f * age_0)) - vec3<f32>(0.0f, 7.1999998092651367f * age_0, 0.0f);
        var _S343 : f32 = 0.60000002384185791f + 0.80000001192092896f * _S330;
        var colour_8 : vec3<f32> = _S311.colour_1 * vec3<f32>((mix(1.0f, 0.15000000596046448f, _S321) * (1.0f - _S321 * _S321) * _S343));
        var wide_1 : f32 = _S311.size_1 * (1.0f - 0.5f * _S321) * _S343;
        var _S344 : f32 = max(wide_1, length(v_6) * 0.017000000923871994f);
        v_4 = v_6;
        tall_0 = _S344;
        p_37 = p_38;
        wide_0 = wide_1;
        colour_7 = colour_8;
    }
    else
    {
        if((_S311.kind_0) == u32(8))
        {
            var _S345 : f32 = _S311.speed_0 * (0.44999998807907104f + 0.89999997615814209f * _S329);
            var _S346 : vec3<f32> = vec3<f32>(sin(age_0 * 2.2999999523162842f + _S324 * 3.0f), 0.0f, cos(age_0 * 1.8999999761581421f + _S330 * 9.0f)) * vec3<f32>(0.2199999988079071f) * vec3<f32>(age_0);
            var p_39 : vec3<f32> = _S311.at_2 + (_S328 + vec3<f32>(0.0f, _S345 * age_0, 0.0f) + _S346);
            var v_7 : vec3<f32> = vec3<f32>(_S346.x * 0.80000001192092896f, _S345, _S346.z * 0.80000001192092896f);
            var colour_9 : vec3<f32> = _S311.colour_1 * vec3<f32>((smoothstep(0.0f, 0.079999998211860657f, _S321) * (1.0f - _S321) * (0.44999998807907104f + 0.55000001192092896f * sin(age_0 * 17.0f * (0.5f + _S330) + _S330 * 40.0f) * 0.80000001192092896f + 0.30000001192092896f) * (0.40000000596046448f + 1.2000000476837158f * _S330)));
            var wide_2 : f32 = _S311.size_1 * (0.5f + 0.80000001192092896f * _S330);
            var _S347 : f32 = max(wide_2, length(v_7) * 0.012000000104308128f);
            v_4 = v_7;
            tall_0 = _S347;
            p_37 = p_39;
            wide_0 = wide_2;
            colour_7 = colour_9;
        }
        else
        {
            if((_S311.kind_0) == u32(9))
            {
                var _S348 : f32 = 4.1999998092651367f * _S311.speed_0 * age_0;
                if((_S329 > 0.5f))
                {
                    tall_0 = 1.0f;
                }
                else
                {
                    tall_0 = -1.0f;
                }
                var _S349 : f32 = _S324 + _S348 * tall_0;
                var _S350 : f32 = _S311.spread_0 * (0.34999999403953552f + 0.75f * _S330) * (1.0f - 0.62000000476837158f * _S321);
                var _S351 : f32 = _S311.dir_0.y;
                var _S352 : f32 = cos(_S349);
                var _S353 : f32 = sin(_S349);
                var p_40 : vec3<f32> = _S311.at_2 + vec3<f32>(_S352 * _S350, _S351 * (_S321 * 0.75f + 0.25f * _S321 * _S321) * (0.40000000596046448f + 0.75f * _S329) + 0.10000000149011612f, _S353 * _S350);
                var colour_10 : vec3<f32> = _S311.colour_1 * vec3<f32>((smoothstep(0.0f, 0.10000000149011612f, _S321) * smoothstep(1.0f, 0.44999998807907104f, _S321) * (0.40000000596046448f + _S330)));
                var wide_3 : f32 = _S311.size_1 * (0.34999999403953552f + 0.60000002384185791f * _S330) * (1.0f - 0.5f * _S321);
                var _S354 : f32 = wide_3 * 6.5f;
                v_4 = vec3<f32>(- _S353, _S351 / _S311.life_0 * 0.34999999403953552f, _S352);
                tall_0 = _S354;
                p_37 = p_40;
                wide_0 = wide_3;
                colour_7 = colour_10;
            }
            else
            {
                v_4 = _S322;
                tall_0 = _S311.size_1;
                p_37 = _S311.at_2;
                wide_0 = _S311.size_1;
                colour_7 = _S311.colour_1;
            }
        }
    }
    var opacity_0 : f32;
    if(((_S311.kind_0) >= u32(7)))
    {
        var _S355 : vec3<f32> = _S331 - p_37;
        var _S356 : vec3<f32> = normalize(_S355);
        var _S357 : vec3<f32> = normalize(v_4 - _S356 * vec3<f32>(dot(v_4, _S356)) + vec3<f32>(0.0f, 9.9999997473787516e-05f, 0.0f));
        var _S358 : f32 = max(1.0f, length(_S355) * frame_0.motion_0.w * 0.85000002384185791f / max(wide_0, 9.9999997473787516e-05f));
        var colour_11 : vec3<f32> = colour_7 / vec3<f32>(_S358);
        var wide_4 : f32 = wide_0 * _S358;
        var p_41 : vec3<f32> = p_37 + (normalize(cross(_S357, _S356)) * vec3<f32>(square_0[corner_0].x) * vec3<f32>(wide_4) + _S357 * vec3<f32>(square_0[corner_0].y) * vec3<f32>(max(tall_0, wide_4)));
        o_0.more_0[i32(2)] = 0.079999998211860657f;
        p_37 = p_41;
        colour_7 = colour_11;
        opacity_0 = 0.0f;
    }
    else
    {
        var _S359 : vec3<f32> = normalize(_S331 - p_37);
        var _S360 : vec3<f32> = normalize(cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S359));
        var _S361 : vec3<f32> = normalize(cross(_S359, _S360));
        var size_2 : f32;
        if((_S311.kind_0) == u32(3))
        {
            var size_3 : f32 = _S311.size_1 * ((0.75f + 0.60000002384185791f * _S329) * (0.64999997615814209f + 0.89999997615814209f * _S321));
            var p_42 : vec3<f32> = p_37 + (_S328 + vec3<f32>(0.0f, _S311.speed_0 * age_0 * (0.5f + 0.69999998807907104f * _S330) + size_3 * 0.18000000715255737f, 0.0f));
            o_0.data_0[i32(2)] = mix(22.0f, 50.0f, _S321);
            o_0.data_0[i32(3)] = o_0.data_0.z;
            var _S362 : f32 = 0.62000000476837158f * smoothstep(0.0f, 0.18000000715255737f, _S321) * (1.0f - _S321);
            var _S363 : vec3<f32> = vec3<f32>(0.10000000149011612f);
            var _S364 : vec3<f32> = vec3<f32>(0.5f, 0.6600000262260437f, 1.0f) * _S363 + vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * _S363;
            var i_9 : i32 = i32(0);
            var lit_0 : vec3<f32> = _S364;
            loop
            {
                if((i_9 < i32(14)))
                {
                }
                else
                {
                    break;
                }
                var _S365 : Lamp_std430_0 = lamps_0[i_9];
                if(((_S365.reach_0) <= 0.0f))
                {
                    break;
                }
                var _S366 : f32 = length(_S365.at_0 - p_42);
                var _S367 : vec3<f32> = vec3<f32>(saturate(1.0f - _S366 / (_S365.reach_0 * 2.2000000476837158f)));
                var lit_1 : vec3<f32> = lit_0 + _S365.colour_0 * _S367 * _S367 / vec3<f32>((1.0f + _S366 * _S366 * 2.0f / _S365.reach_0)) * vec3<f32>(0.34999999403953552f);
                i_9 = i_9 + i32(1);
                lit_0 = lit_1;
            }
            var colour_12 : vec3<f32> = colour_7 * (lit_0 * vec3<f32>(3.0f));
            p_37 = p_42;
            colour_7 = colour_12;
            opacity_0 = _S362;
            size_2 = size_3;
        }
        else
        {
            if((_S311.kind_0) == u32(4))
            {
                var size_4 : f32 = _S311.size_1 * (1.5f + 0.89999997615814209f * _S329);
                var p_43 : vec3<f32> = p_37 + (_S328 + vec3<f32>(0.0f, _S311.speed_0 * age_0 * 0.5f + size_4 * 0.36000001430511475f, 0.0f));
                o_0.data_0[i32(2)] = 1.0f + _S321 * 36.0f;
                o_0.data_0[i32(3)] = min(o_0.data_0.z + 1.0f, 63.0f);
                o_0.more_0[i32(0)] = fract(o_0.data_0.z);
                var _S368 : f32 = 0.92000001668930054f * (1.0f - _S321);
                var colour_13 : vec3<f32> = colour_7 * vec3<f32>((1.0f - 0.40000000596046448f * _S321));
                p_37 = p_43;
                colour_7 = colour_13;
                opacity_0 = _S368;
                size_2 = size_4;
            }
            else
            {
                var p_44 : vec3<f32> = p_37 + vec3<f32>(0.0f, _S311.size_1 * 0.41999998688697815f, 0.0f);
                o_0.data_0[i32(2)] = 24.0f + _S321 * 39.0f;
                o_0.data_0[i32(3)] = o_0.data_0.z - 39.0f;
                o_0.more_0[i32(0)] = smoothstep(0.72000002861022949f, 1.0f, _S321);
                p_37 = p_44;
                opacity_0 = 0.34999999403953552f;
                size_2 = _S311.size_1;
            }
        }
        if((_S311.kind_0) == u32(4))
        {
            var _S369 : f32 = mix(0.11999999731779099f, 1.0f, smoothstep(4.5f, 10.5f, length(_S331 - p_37)));
            var opacity_1 : f32 = opacity_0 * _S369;
            colour_7 = colour_7 * vec3<f32>(_S369);
            opacity_0 = opacity_1;
        }
        if((_S330 > 0.5f))
        {
            age_0 = 1.0f;
        }
        else
        {
            age_0 = -1.0f;
        }
        o_0.more_0[i32(3)] = age_0;
        o_0.more_0[i32(1)] = clamp(log2(256.0f * length(_S331 - p_37) * frame_0.motion_0.w / max(size_2, 0.0099999997764825821f) * 1.2000000476837158f), 0.0f, 3.0f);
        o_0.st_0 = o_0.st_0 * vec2<f32>(0.75999999046325684f);
        var p_45 : vec3<f32> = p_37 + (_S360 * vec3<f32>(square_0[corner_0].x) + _S361 * vec3<f32>(square_0[corner_0].y)) * vec3<f32>(size_2) * vec3<f32>(0.5f) * vec3<f32>(0.75999999046325684f);
        o_0.more_0[i32(2)] = 0.5f;
        p_37 = p_45;
    }
    o_0.p_34 = p_37;
    o_0.colour_6 = vec4<f32>(colour_7, opacity_0);
    var _S370 : Transform_std140_0 = frame_0.camera_0;
    var _S371 : vec4<f32> = Transform_apply_1(&(_S370), vec4<f32>(p_37, 1.0f));
    o_0.clip_14 = _S371;
    return o_0;
}

fn cell_0( st_1 : vec2<f32>,  at_3 : f32,  mirror_0 : f32) -> vec2<f32>
{
    var _S372 : f32 = floor(clamp(at_3, 0.0f, 63.0f));
    var _S373 : vec2<f32> = vec2<f32>(0.5f);
    return (vec2<f32>(((((_S372)) % ((8.0f)))), floor(_S372 / 8.0f)) + clamp(vec2<f32>(st_1.x * mirror_0, - st_1.y) * _S373 + _S373, vec2<f32>(0.019999999552965164f), vec2<f32>(0.98000001907348633f))) / vec2<f32>(8.0f);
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
fn glow( _S374 : pixelInput_6, @builtin(position) clip_15 : vec4<f32>) -> pixelOutput_6
{
    var _S375 : i32 = i32(_S374.data_1.x + 0.5f);
    var _S376 : f32 = length(_S374.p_46 - frame_0.eye_0.xyz);
    var _S377 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(vec2<i32>(clip_15.xy)), u32(0)));
    var _S378 : f32 = (textureLoad((plate_0), ((_S377)).xy, ((_S377)).z)).w;
    var _S379 : f32;
    if((_S378 > 0.0f))
    {
        _S379 = 1.0f / _S378;
    }
    else
    {
        _S379 = 10000.0f;
    }
    var _S380 : f32 = saturate((_S379 - _S376) / _S374.more_1.z) * saturate((_S376 - 1.6000000238418579f) * 0.60000002384185791f);
    if((_S380 <= 0.0f))
    {
        discard;
    }
    var _S381 : f32 = _S374.data_1.y;
    var _S382 : f32 = length(_S374.st_2);
    if((_S375 >= i32(7)))
    {
        var _S383 : vec3<f32> = vec3<f32>(saturate(1.0f - _S382));
        var _S384 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S374.colour_14.xyz * _S383 * _S383 * vec3<f32>(_S380) * vec3<f32>(1.6000000238418579f), 0.0f) );
        return _S384;
    }
    if(_S375 == i32(0))
    {
        var _S385 : vec3<f32> = vec3<f32>((smoothstep(1.0f, 0.95999997854232788f, _S382) * smoothstep(0.75999999046325684f, 0.97000002861022949f, _S382)));
        var _S386 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S374.colour_14.xyz * _S385 * _S385 * vec3<f32>((0.55000001192092896f + 0.89999997615814209f * grain_0(vec3<f32>(_S374.st_2 * vec2<f32>(7.0f), _S381 * 5.0f)))) * vec3<f32>(pow(1.0f - _S381, 1.6000000238418579f)) * vec3<f32>(_S380), 0.0f) );
        return _S386;
    }
    if(_S375 == i32(1))
    {
        var _S387 : f32 = _S374.data_1.w;
        var _S388 : f32 = _S382 * 1.2999999523162842f;
        var _S389 : f32 = atan2(_S374.st_2.y, _S374.st_2.x) / 6.2831854820251465f + _S387 * 0.045000001788139343f;
        var _S390 : f32 = fract(_S389 + 1.0f) * 13.0f;
        var _S391 : f32 = (fract(_S390) - 0.5f) * _S388 * 0.4830000102519989f;
        if(((floor(_S390)) < (_S374.data_1.z)))
        {
            _S379 = 1.0f;
        }
        else
        {
            _S379 = 0.11999999731779099f;
        }
        var _S392 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S374.colour_14.xyz * vec3<f32>(((smoothstep(0.039999999105930328f, 0.016000000759959221f, abs(_S391 + (_S388 - 1.0f) * 0.2199999988079071f)) * smoothstep(0.17000000178813934f, 0.12999999523162842f, abs(_S388 - 0.98000001907348633f)) * _S379 * 2.0f + (smoothstep(0.029999999329447746f, 0.0099999997764825821f, abs(_S388 - 1.190000057220459f)) + 0.60000002384185791f * smoothstep(0.019999999552965164f, 0.0060000000521540642f, abs(_S388 - 0.77999997138977051f))) * (0.55000001192092896f + 1.6000000238418579f * pow(fract(_S389 - _S387 * 0.89999997615814209f), 5.0f))) * (0.69999998807907104f + 0.60000002384185791f * grain_0(vec3<f32>(_S374.st_2 * vec2<f32>(14.0f), _S387 * 6.0f))) + 0.045000001788139343f * smoothstep(1.2000000476837158f, 0.30000001192092896f, _S388) * grain_0(vec3<f32>(_S374.st_2 * vec2<f32>(5.0f), _S387 * 2.0f)))) * vec3<f32>(_S380), 0.0f) );
        return _S392;
    }
    if(_S375 == i32(2))
    {
        var _S393 : f32 = abs(_S382 * 1.2999999523162842f - 1.0f);
        var _S394 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S374.colour_14.xyz * vec3<f32>((smoothstep(0.054999999701976776f, 0.017999999225139618f, _S393) + 0.25f * smoothstep(0.25f, 0.0f, _S393))) * vec3<f32>((0.75f + 0.40000000596046448f * grain_0(vec3<f32>(_S374.st_2 * vec2<f32>(9.0f), frame_0.motion_0.x * 5.0f)))) * vec3<f32>(_S380), 0.0f) );
        return _S394;
    }
    if(_S375 == i32(6))
    {
        var _S395 : f32 = (_S374.st_2.y * 0.5f + 0.5f) * _S374.data_1.z;
        var _S396 : f32 = 0.31999999284744263f * sin(_S395 * 7.0f - frame_0.motion_0.x * 24.0f) * sin(_S395 * 2.2999999523162842f + frame_0.motion_0.x * 9.0f);
        var _S397 : f32 = _S374.st_2.x;
        var _S398 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S374.colour_14.xyz * vec3<f32>((smoothstep(0.15999999642372131f, 0.019999999552965164f, abs(_S397 - _S396)) + 0.5f * smoothstep(0.12999999523162842f, 0.019999999552965164f, abs(_S397 + _S396)) + 0.15999999642372131f * smoothstep(1.0f, 0.0f, abs(_S397)))) * vec3<f32>(_S380), 0.0f) );
        return _S398;
    }
    var _S399 : bool = _S375 == i32(5);
    if(_S399)
    {
        _S379 = 3.0f;
    }
    else
    {
        _S379 = 2.0f;
    }
    var _S400 : f32 = _S374.more_1.w;
    var _S401 : vec3<f32> = vec3<f32>(cell_0(_S374.st_2, _S374.data_1.z, _S400), _S379);
    var _S402 : f32 = _S374.more_1.y;
    var _S403 : vec3<f32> = vec3<f32>(cell_0(_S374.st_2, _S374.data_1.w, _S400), _S379);
    var _S404 : vec4<f32> = mix((textureSampleLevel((large_0), (repeat_0), ((_S401)).xy, i32(((_S401)).z), (_S402))), (textureSampleLevel((large_0), (repeat_0), ((_S403)).xy, i32(((_S403)).z), (_S402))), vec4<f32>(_S374.more_1.x)) * vec4<f32>(smoothstep(0.75999999046325684f, 0.60799998044967651f, max(abs(_S374.st_2.x), abs(_S374.st_2.y))));
    if(_S375 == i32(3))
    {
        var _S405 : pixelOutput_6 = pixelOutput_6( vec4<f32>(_S374.colour_14.xyz, 1.0f) * vec4<f32>(saturate(_S404.w * 1.7000000476837158f)) * vec4<f32>(_S374.colour_14.w) * vec4<f32>(_S380) );
        return _S405;
    }
    var _S406 : f32 = _S374.colour_14.x;
    var _S407 : f32 = cloud_0(vec3<f32>(_S374.st_2 * vec2<f32>(3.2000000476837158f) + vec2<f32>((_S400 * 7.0f)), _S381 * 4.0f + _S406));
    var _S408 : f32 = _S404.x;
    var _S409 : f32 = saturate(_S408 * 1.0499999523162842f);
    if(_S399)
    {
        _S379 = 0.44999998807907104f + 0.55000001192092896f * _S407;
    }
    else
    {
        _S379 = smoothstep(0.34000000357627869f, 1.1200000047683716f, _S408 * 0.34999999403953552f + _S407);
    }
    var _S410 : f32 = _S409 * _S379;
    var _S411 : vec3<f32> = vec3<f32>(max(_S406, max(_S374.colour_14.y, _S374.colour_14.z)));
    var _S412 : pixelOutput_6 = pixelOutput_6( vec4<f32>(pow(_S374.colour_14.xyz / _S411, vec3<f32>((1.6000000238418579f - 0.89999997615814209f * _S410 * _S410))) * _S411 * vec3<f32>(_S410) * vec3<f32>((0.10000000149011612f + 1.1000000238418579f * _S410 * _S410)) * vec3<f32>(_S380), saturate(_S404.w * 1.7000000476837158f) * _S374.colour_14.w * _S380) );
    return _S412;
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
fn air( _S413 : pixelInput_7, @builtin(position) clip_16 : vec4<f32>) -> pixelOutput_7
{
    var _S414 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(vec2<i32>(clip_16.xy)), u32(0)));
    var _S415 : vec4<f32> = (textureLoad((plate_0), ((_S414)).xy, ((_S414)).z));
    var _S416 : vec3<f32> = ray_0(_S413.ndc_4);
    var _S417 : vec3<f32> = frame_0.eye_0.xyz;
    var _S418 : f32 = _S415.w;
    var _S419 : f32;
    if((_S418 > 0.0f))
    {
        _S419 = 1.0f / _S418;
    }
    else
    {
        _S419 = 60.0f;
    }
    var _S420 : vec3<f32> = vec3<f32>(0.0f);
    var _S421 : vec2<f32> = _S416.xz;
    var _S422 : f32 = max(length(_S421), 0.019999999552965164f);
    var i_10 : i32 = i32(0);
    var add_0 : vec3<f32> = _S420;
    loop
    {
        if((i_10 < i32(16)))
        {
        }
        else
        {
            break;
        }
        var _S423 : vec4<f32> = holes_0[i_10];
        var _S424 : f32 = _S423.w;
        if((_S424 <= 0.0f))
        {
            break;
        }
        var _S425 : vec3<f32> = _S423.xyz;
        var _S426 : vec3<f32> = _S417 + _S416 * vec3<f32>(clamp(dot((_S425 - _S417).xz, _S421) / (_S422 * _S422), 0.0f, _S419)) - _S425;
        var _S427 : f32 = _S426.y;
        var _S428 : f32 = max(_S427, 0.0f);
        var _S429 : f32 = _S424 * (0.85000002384185791f + 0.10000000149011612f * _S428);
        var _S430 : vec2<f32> = _S426.xz;
        var _S431 : f32 = length(_S430);
        var _S432 : f32 = _S431 / _S429;
        var _S433 : vec2<f32> = _S430 / vec2<f32>(max(_S431, 0.05000000074505806f)) * vec2<f32>(1.7999999523162842f);
        var add_1 : vec3<f32> = add_0 + mix(vec3<f32>(1.0f, 0.69999998807907104f, 0.31999999284744263f), vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f), vec3<f32>(saturate(_S428 * 0.5f))) * vec3<f32>(exp(- _S432 * _S432 * 2.2000000476837158f)) * vec3<f32>(exp(- _S428 * 0.75f)) * vec3<f32>((0.44999998807907104f + 1.1000000238418579f * grain_0(vec3<f32>(_S433.x + _S423.x, _S428 * 0.34999999403953552f - frame_0.motion_0.x * 1.2999999523162842f, _S433.y + _S423.z)))) * vec3<f32>(min(2.0f * _S429 / _S422, 2.5f * _S429 + 2.0f)) * vec3<f32>(smoothstep(-1.5f, 0.0f, _S427 + 1.0f)) * vec3<f32>(0.085000000894069672f) * vec3<f32>(min(_S424, 1.6000000238418579f));
        i_10 = i_10 + i32(1);
        add_0 = add_1;
    }
    var _S434 : vec3<f32> = _S417 + _S416 * vec3<f32>(min(_S419 * 0.5f, 14.0f));
    var _S435 : f32 = _S434.y;
    var _S436 : vec2<f32> = _S434.xz;
    var _S437 : f32 = smoothstep(9.5f, 17.0f, length((_S417 + _S416 * vec3<f32>(min(_S419, 40.0f))).xz)) * (1.0f - smoothstep(0.0f, 0.14000000059604645f, _S416.y)) * (1.0f - exp(- min(_S419, 60.0f) * 0.017999999225139618f)) * (0.5f + 0.80000001192092896f * cloud_0(vec3<f32>((_S417 + _S416 * vec3<f32>(min(_S419, 30.0f))).xz * vec2<f32>(0.12999999523162842f) + vec2<f32>((frame_0.motion_0.x * 0.05000000074505806f)), 1.0f)));
    var _S438 : pixelOutput_7 = pixelOutput_7( vec4<f32>(_S415.xyz * vec3<f32>((1.0f - 0.5f * _S437)) + vec3<f32>(0.016000000759959221f, 0.026000000536441803f, 0.037000000476837158f) * vec3<f32>(_S437) + (add_0 + vec3<f32>((smoothstep(-0.40000000596046448f, -3.0f, min(_S417.y, _S435 + 1.0f)) * smoothstep(9.5f, 8.0f, length(_S436)))) * vec3<f32>(1.0f, 0.30000001192092896f, 0.054999999701976776f) * vec3<f32>(0.010999999940395355f) * vec3<f32>(min(_S419, 26.0f)) * vec3<f32>(smoothstep(2.0f, -24.0f, _S435)) * vec3<f32>((0.60000002384185791f + 0.80000001192092896f * cloud_0(vec3<f32>(_S436 * vec2<f32>(0.40000000596046448f), _S435 * 0.30000001192092896f - frame_0.motion_0.x * 0.89999997615814209f))))), _S418) );
    return _S438;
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
fn shrink( _S439 : pixelInput_8, @builtin(position) clip_17 : vec4<f32>) -> pixelOutput_8
{
    var w_8 : u32;
    var h_0 : u32;
    {var dim = textureDimensions((plate_0));((w_8)) = dim.x;((h_0)) = dim.y;};
    var _S440 : vec2<f32> = vec2<f32>(1.0f) / vec2<f32>(f32(w_8), f32(h_0));
    var _S441 : vec2<f32> = _S439.ndc_5 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S442 : vec2<f32> = vec2<f32>(1.5f);
    var _S443 : vec3<f32> = vec3<f32>(60.0f);
    var _S444 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(-1.0f, -1.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S445 : f32 = 1.0f / (1.0f + luma_0(_S444) * 0.34999999403953552f);
    var _S446 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(0.0f, -1.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S447 : f32 = 2.0f / (1.0f + luma_0(_S446) * 0.34999999403953552f);
    var _S448 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(1.0f, -1.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S449 : f32 = 1.0f / (1.0f + luma_0(_S448) * 0.34999999403953552f);
    var _S450 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(-1.0f, 0.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S451 : f32 = 2.0f / (1.0f + luma_0(_S450) * 0.34999999403953552f);
    var _S452 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(0.0f, 0.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S453 : f32 = 4.0f / (1.0f + luma_0(_S452) * 0.34999999403953552f);
    var _S454 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(1.0f, 0.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S455 : f32 = 2.0f / (1.0f + luma_0(_S454) * 0.34999999403953552f);
    var _S456 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(-1.0f, 1.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S457 : f32 = 1.0f / (1.0f + luma_0(_S456) * 0.34999999403953552f);
    var _S458 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + vec2<f32>(0.0f, 1.0f) * _S440 * _S442), (0.0f))).xyz, _S443);
    var _S459 : f32 = 2.0f / (1.0f + luma_0(_S458) * 0.34999999403953552f);
    var _S460 : vec3<f32> = min((textureSampleLevel((plate_0), (smooth_0), (_S441 + _S440 * _S442), (0.0f))).xyz, _S443);
    var _S461 : f32 = 1.0f / (1.0f + luma_0(_S460) * 0.34999999403953552f);
    var _S462 : pixelOutput_8 = pixelOutput_8( vec4<f32>((_S444 * vec3<f32>(_S445) + _S446 * vec3<f32>(_S447) + _S448 * vec3<f32>(_S449) + _S450 * vec3<f32>(_S451) + _S452 * vec3<f32>(_S453) + _S454 * vec3<f32>(_S455) + _S456 * vec3<f32>(_S457) + _S458 * vec3<f32>(_S459) + _S460 * vec3<f32>(_S461)) / vec3<f32>((_S445 + _S447 + _S449 + _S451 + _S453 + _S455 + _S457 + _S459 + _S461)), 1.0f) );
    return _S462;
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
fn spread( _S463 : pixelInput_9, @builtin(position) clip_18 : vec4<f32>) -> pixelOutput_9
{
    var w_9 : u32;
    var h_1 : u32;
    {var dim = textureDimensions((plate_0));((w_9)) = dim.x;((h_1)) = dim.y;};
    var _S464 : vec2<f32> = vec2<f32>(1.0f) / vec2<f32>(f32(w_9), f32(h_1));
    var _S465 : vec2<f32> = _S463.ndc_6 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S466 : vec3<f32> = vec3<f32>(2.0f);
    var _S467 : pixelOutput_9 = pixelOutput_9( vec4<f32>(((textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(-1.0f, -1.0f) * _S464), (0.0f))).xyz + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(0.0f, -1.0f) * _S464), (0.0f))).xyz * _S466 + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(1.0f, -1.0f) * _S464), (0.0f))).xyz + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(-1.0f, 0.0f) * _S464), (0.0f))).xyz * _S466 + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(0.0f, 0.0f) * _S464), (0.0f))).xyz * _S466 * _S466 + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(1.0f, 0.0f) * _S464), (0.0f))).xyz * _S466 + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(-1.0f, 1.0f) * _S464), (0.0f))).xyz + (textureSampleLevel((plate_0), (smooth_0), (_S465 + vec2<f32>(0.0f, 1.0f) * _S464), (0.0f))).xyz * _S466 + (textureSampleLevel((plate_0), (smooth_0), (_S465 + _S464), (0.0f))).xyz) / vec3<f32>(16.0f) * vec3<f32>(0.86000001430511475f), 0.0f) );
    return _S467;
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
fn finish( _S468 : pixelInput_10, @builtin(position) clip_19 : vec4<f32>) -> pixelOutput_10
{
    var uv_12 : vec2<f32> = _S468.ndc_7 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S469 : vec3<f32> = (textureSampleLevel((halo_0), (smooth_0), (uv_12), (0.0f))).xyz;
    var _S470 : vec3<f32> = vec3<f32>(_S468.ndc_7 * vec2<f32>(frame_0.motion_0.w / frame_0.motion_0.z, 1.0f) * vec2<f32>(9.0f) - vec2<f32>(0.0f, frame_0.motion_0.x * 3.0f), frame_0.motion_0.x * 1.3999999761581421f);
    var c_20 : vec3<f32> = ((textureSampleLevel((plate_0), (smooth_0), (uv_12 + vec2<f32>(grain_0(_S470) - 0.5f, grain_0(_S470 + vec3<f32>(31.0f)) - 0.5f) * vec2<f32>(smoothstep(0.5f, 3.0f, _S469.x)) * vec2<f32>(0.0044999998062849045f)), (0.0f))).xyz + _S469 * vec3<f32>(0.085000000894069672f)) * vec3<f32>((1.1499999761581421f * (1.0f - 0.20000000298023224f * dot(_S468.ndc_7, _S468.ndc_7))));
    var _S471 : f32 = max(c_20.x, max(c_20.y, c_20.z));
    var c_21 : vec3<f32> = mix(c_20, vec3<f32>(_S471), vec3<f32>(saturate((_S471 - 3.0f) * 0.035000000149011612f)));
    var c_22 : vec3<f32> = saturate(c_21 * (vec3<f32>(2.5099999904632568f) * c_21 + vec3<f32>(0.029999999329447746f)) / (c_21 * (vec3<f32>(2.4300000667572021f) * c_21 + vec3<f32>(0.5899999737739563f)) + vec3<f32>(0.14000000059604645f)));
    var n_32 : u32 = mixed_0(u32(clip_19.x) + u32(clip_19.y) * u32(4099));
    var _S472 : f32 = unit_0(&(n_32));
    var _S473 : pixelOutput_10 = pixelOutput_10( vec4<f32>(c_22 + vec3<f32>(((_S472 - 0.5f) / 255.0f)), 1.0f) );
    return _S473;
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
    var _S474 : Pen_0;
    _S474.clip_20 = clip_21;
    _S474.point_0 = point_1;
    _S474.size_5 = size_6;
    _S474.colour_15 = colour_16;
    return _S474;
}

struct vertexInput_9
{
    @location(0) ends_0 : vec4<f32>,
    @location(1) radius_0 : f32,
    @interpolate(flat) @location(2) colour_17 : u32,
};

@vertex
fn rule( _S475 : vertexInput_9, @builtin(vertex_index) id_0 : u32) -> Pen_0
{
    var _S476 : vec2<f32> = _S475.ends_0.xy;
    var _S477 : vec2<f32> = _S475.ends_0.zw - _S476;
    var _S478 : f32 = length(_S477);
    var _S479 : vec2<f32>;
    if((_S478 > 9.9999997473787516e-05f))
    {
        _S479 = _S477 / vec2<f32>(max(_S478, 9.9999997473787516e-06f));
    }
    else
    {
        _S479 = vec2<f32>(1.0f, 0.0f);
    }
    var _S480 : vec2<f32> = vec2<f32>(- _S479.y, _S479.x);
    var _S481 : f32 = 1.0f / (720.0f * frame_0.motion_0.w);
    var _S482 : bool;
    if(id_0 == u32(1))
    {
        _S482 = true;
    }
    else
    {
        _S482 = id_0 == u32(2);
    }
    if(_S482)
    {
        _S482 = true;
    }
    else
    {
        _S482 = id_0 == u32(4);
    }
    var _S483 : f32;
    if(_S482)
    {
        _S483 = 1.0f;
    }
    else
    {
        _S483 = 0.0f;
    }
    if(id_0 == u32(2))
    {
        _S482 = true;
    }
    else
    {
        _S482 = id_0 == u32(4);
    }
    if(_S482)
    {
        _S482 = true;
    }
    else
    {
        _S482 = id_0 == u32(5);
    }
    var _S484 : f32;
    if(_S482)
    {
        _S484 = 1.0f;
    }
    else
    {
        _S484 = -1.0f;
    }
    var _S485 : f32 = _S475.radius_0 + 1.0f / _S481;
    var _S486 : f32 = mix(- _S485, _S478 + _S485, _S483);
    var _S487 : f32 = _S485 * _S484;
    var _S488 : vec2<f32> = vec2<f32>(_S481);
    return Pen_x24init_0(vec4<f32>((_S476 + _S479 * vec2<f32>(_S486) + _S480 * vec2<f32>(_S487)) * _S488 * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f), 0.0f, 1.0f), vec2<f32>(_S486, _S487) * _S488, vec2<f32>(_S478, _S475.radius_0) * _S488, pigment_0(_S475.colour_17));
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
fn letter( _S489 : pixelInput_11, @builtin(position) clip_22 : vec4<f32>) -> pixelOutput_11
{
    var _S490 : f32 = saturate(0.5f + _S489.size_7.y - length(_S489.point_2 - vec2<f32>(clamp(_S489.point_2.x, 0.0f, _S489.size_7.x), 0.0f)));
    var _S491 : pixelOutput_11 = pixelOutput_11( vec4<f32>(_S489.colour_18 * vec3<f32>(_S490), _S490) );
    return _S491;
}
