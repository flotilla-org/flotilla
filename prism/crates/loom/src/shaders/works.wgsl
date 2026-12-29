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
@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

const bulge_0 : array<f32, i32(11)> = array<f32, i32(11)>( 0.0f, 0.0f, 0.34999999403953552f, 0.85000002384185791f, 1.0f, 1.0f, 0.85000002384185791f, 0.34999999403953552f, 0.0f, 0.0f, 0.0f );
const at_0 : array<f32, i32(11)> = array<f32, i32(11)>( -24.0f, -0.55000001192092896f, -0.34000000357627869f, -0.18000000715255737f, -0.059999998658895493f, 0.059999998658895493f, 0.18000000715255737f, 0.34000000357627869f, 0.55000001192092896f, 12.0f, 24.0f );
const c_0 : array<vec2<f32>, i32(6)> = array<vec2<f32>, i32(6)>( vec2<f32>(-1.0f, 0.0f), vec2<f32>(1.0f, 0.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(1.0f, 0.0f), vec2<f32>(1.0f, 1.0f) );
fn corner_0( v_0 : u32) -> vec2<f32>
{
    return c_0[v_0 % u32(6)];
}

fn figure_0( x_1 : f32,  v_1 : f32) -> f32
{
    var _S1 : f32 = abs(x_1);
    var _S2 : f32 = v_1 - 90.0f;
    var _S3 : vec2<f32> = vec2<f32>(_S1, _S2);
    if((_S1 > 74.0f))
    {
        return step(0.5f, fract((v_1 + 1.3999999761581421f * abs(_S1 - 77.0f)) / 6.0f));
    }
    if((_S1 > 72.5f))
    {
        return 1.0f;
    }
    if(((length(_S3 / vec2<f32>(3.5999999046325684f - 1.3999999761581421f * smoothstep(-6.0f, -26.0f, _S2), 25.0f) + vec2<f32>(0.0f, 0.15999999642372131f))) < 1.0f))
    {
        return step(0.34999999403953552f, fract(_S2 / 3.2000000476837158f));
    }
    var _S4 : f32 = _S2 - 18.0f;
    var _S5 : bool;
    if(((abs(_S1 - 2.0f - 0.020999999716877937f * _S4 * _S4)) < 0.89999997615814209f))
    {
        _S5 = (_S2 > 18.0f);
    }
    else
    {
        _S5 = false;
    }
    if(_S5)
    {
        _S5 = (_S2 < 44.0f);
    }
    else
    {
        _S5 = false;
    }
    if(_S5)
    {
        return 1.0f;
    }
    var _S6 : f32 = length(_S3);
    var _S7 : f32 = atan2(_S2, _S1);
    var _S8 : f32 = 68.0f * pow(max(cos((_S7 - 0.41999998688697815f) * 1.5499999523162842f), 0.0f), 0.41999998688697815f);
    var _S9 : f32 = 47.0f * pow(max(cos((_S7 + 0.77999997138977051f) * 1.4199999570846558f), 0.0f), 0.5f) * (1.0f + 0.05000000074505806f * sin(_S7 * 22.0f));
    var _S10 : bool = (_S6 < _S8);
    var _S11 : f32;
    if(_S10)
    {
        _S11 = _S8;
    }
    else
    {
        _S11 = _S9;
    }
    if((_S6 < _S11))
    {
        var _S12 : f32 = _S6 / _S11;
        var _S13 : vec2<f32>;
        if(_S10)
        {
            _S13 = vec2<f32>(37.0f, 17.0f);
        }
        else
        {
            _S13 = vec2<f32>(21.0f, -19.0f);
        }
        var _S14 : f32 = length(_S3 - _S13);
        if(_S10)
        {
            _S11 = 9.5f;
        }
        else
        {
            _S11 = 7.5f;
        }
        var _S15 : f32 = _S14 / _S11;
        if((_S15 < 1.0f))
        {
            return step(0.5f, fract(_S15 * 1.7000000476837158f + 0.34999999403953552f));
        }
        if((_S12 > 0.9100000262260437f))
        {
            return 1.0f;
        }
        if((_S12 > 0.85000002384185791f))
        {
            return 0.0f;
        }
        if((_S12 > 0.76999998092651367f))
        {
            return step(0.44999998807907104f, fract(_S7 * 13.0f));
        }
        if((_S12 > 0.72000002861022949f))
        {
            return 0.0f;
        }
        return step(0.17000000178813934f, abs(fract(_S7 * 5.1999998092651367f + 0.20000000298023224f) - 0.5f) * min(_S6 / 9.0f, 1.0f));
    }
    var _S16 : vec2<f32> = fract(vec2<f32>(x_1 / 14.0f + 0.5f * floor(v_1 / 12.0f), v_1 / 12.0f)) - vec2<f32>(0.5f);
    return step(abs(_S16.x) * 14.0f + abs(_S16.y) * 12.0f, 1.6000000238418579f);
}

fn raised_0( end_0 : f32,  pick_1 : f32) -> bool
{
    return ((figure_0((end_0 + 0.5f) * 0.10000000149011612f - 80.0f, pick_1 * 0.10000000149011612f)) > 0.5f) == (((i32(end_0) + i32(3) * i32(pick_1)) % i32(8)) == i32(0));
}

fn height_0( end_1 : f32) -> f32
{
    var _S17 : f32;
    if(raised_0(end_1, loom_0.pick_0 - 1.0f))
    {
        _S17 = 1.0f;
    }
    else
    {
        _S17 = -1.0f;
    }
    var _S18 : f32;
    if(raised_0(end_1, loom_0.pick_0))
    {
        _S18 = 1.0f;
    }
    else
    {
        _S18 = -1.0f;
    }
    return mix(_S17, _S18, loom_0.shed_0);
}

fn hash3_0( p_0 : f32) -> vec3<f32>
{
    var q_0 : vec3<f32> = fract(vec3<f32>(p_0) * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_1 : vec3<f32> = q_0 + vec3<f32>(dot(q_0, q_0.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_1.xxy + q_1.yzz) * q_1.zyx);
}

fn heddle_z_0( end_2 : f32) -> f32
{
    return 20.0f + 0.41999998688697815f * f32(i32(end_2) % i32(8));
}

fn warp_at_0( end_3 : f32,  h_0 : f32,  step_0 : f32) -> vec3<f32>
{
    var _S19 : vec3<f32> = hash3_0(end_3 + 7.0f);
    var _S20 : f32 = heddle_z_0(end_3);
    var x_2 : f32 = (end_3 + 0.5f) * 0.10000000149011612f - 80.0f;
    var _S21 : f32 = h_0 * 9.0f * _S20 / 20.0f;
    if((step_0 > 20.0f))
    {
        var _S22 : f32 = (step_0 - 20.0f) / 6.0f;
        return vec3<f32>(x_2, mix(_S21, 0.0f, _S22), mix(_S20, 95.0f, _S22));
    }
    var _S23 : f32 = step_0 / 20.0f;
    var _S24 : f32 = _S20 * _S23;
    var _S25 : f32 = exp(- pow((_S24 - loom_0.reed_0) * 0.55000001192092896f, 2.0f));
    var _S26 : f32 = sin(3.1415927410125732f * _S23);
    var x_3 : f32 = x_2 + (_S19.x - 0.5f) * 0.034000001847743988f * _S26;
    var _S27 : f32;
    if((i32(end_3) % i32(2)) == i32(0))
    {
        _S27 = 0.016000000759959221f;
    }
    else
    {
        _S27 = -0.016000000759959221f;
    }
    var _S28 : f32 = _S19.z;
    var _S29 : f32 = 0.15999999642372131f * exp(- loom_0.phase_0 * 9.0f) * sin(loom_0.phase_0 * (190.0f + 60.0f * _S19.y) + _S28 * 6.3000001907348633f) * _S26;
    return vec3<f32>(x_3 + _S27 * _S25 + _S29 * 0.30000001192092896f, _S21 * _S23 + _S29 - 0.05000000074505806f * _S28 * _S26, _S24);
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_1 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_1.x) + (*this_0).y_0 * vec4<f32>(p_1.y) + (*this_0).z_0 * vec4<f32>(p_1.z) + (*this_0).w_0 * vec4<f32>(p_1.w);
}

struct Strand_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) p_2 : vec3<f32>,
    @location(1) side_0 : vec3<f32>,
    @location(2) along_0 : vec3<f32>,
    @location(3) st_0 : vec3<f32>,
    @interpolate(flat) @location(4) look_0 : vec4<f32>,
};

struct Knot_0
{
     p_3 : vec3<f32>,
     t_0 : vec3<f32>,
     r_0 : f32,
     s_0 : f32,
};

fn ribbon_0( k_0 : Knot_0,  corner_1 : vec2<f32>,  look_1 : vec4<f32>,  cast_0 : bool) -> Strand_0
{
    var o_0 : Strand_0;
    var _S30 : vec3<f32>;
    if(cast_0)
    {
        _S30 = frame_0.sun_0.xyz;
    }
    else
    {
        _S30 = normalize(frame_0.eye_0.xyz - k_0.p_3);
    }
    var _S31 : vec3<f32> = normalize(cross(k_0.t_0, _S30) + vec3<f32>(9.99999997475242708e-07f, 0.0f, 0.0f));
    var r_1 : f32;
    var cover_0 : f32;
    if(!cast_0)
    {
        var _S32 : Transform_std140_0 = frame_0.camera_0;
        var _S33 : vec4<f32> = Transform_apply_0(&(_S32), vec4<f32>(k_0.p_3, 1.0f));
        var _S34 : f32 = max(k_0.r_0, 1.1000000238418579f * max(_S33.w, 0.05000000074505806f) * frame_0.motion_0.w / length(vec3<f32>(frame_0.camera_0.x_0.y, frame_0.camera_0.y_0.y, frame_0.camera_0.z_0.y)));
        var _S35 : f32 = k_0.r_0 / _S34;
        r_1 = _S34;
        cover_0 = _S35;
    }
    else
    {
        r_1 = k_0.r_0;
        cover_0 = 1.0f;
    }
    var _S36 : f32 = corner_1.x;
    var _S37 : vec3<f32> = k_0.p_3 + _S31 * vec3<f32>(_S36) * vec3<f32>(r_1);
    if(cast_0)
    {
        var _S38 : Transform_std140_0 = frame_0.light_0;
        var _S39 : vec4<f32> = Transform_apply_0(&(_S38), vec4<f32>(_S37, 1.0f));
        o_0.clip_0 = _S39;
    }
    else
    {
        var _S40 : Transform_std140_0 = frame_0.camera_0;
        var _S41 : vec4<f32> = Transform_apply_0(&(_S40), vec4<f32>(_S37, 1.0f));
        o_0.clip_0 = _S41;
    }
    o_0.p_2 = _S37;
    o_0.side_0 = _S31;
    o_0.along_0 = k_0.t_0;
    o_0.st_0 = vec3<f32>(_S36, k_0.s_0, cover_0);
    o_0.look_0 = look_1;
    return o_0;
}

fn warp_vertex_0( v_2 : u32,  i_0 : u32,  cast_1 : bool) -> Strand_0
{
    var _S42 : vec2<f32> = corner_0(v_2);
    var _S43 : f32 = f32(i_0);
    var _S44 : f32 = f32(v_2 / u32(6)) + _S42.y;
    var _S45 : f32 = height_0(_S43);
    var _S46 : vec3<f32> = warp_at_0(_S43, _S45, _S44);
    var _S47 : vec3<f32> = warp_at_0(_S43, _S45, _S44 + 0.0099999997764825821f);
    var _S48 : vec3<f32> = hash3_0(_S43 * 1.7000000476837158f + 3.0f);
    var _S49 : f32 = _S48.x;
    var _S50 : vec3<f32> = mix(vec3<f32>(0.80000001192092896f, 0.67000001668930054f, 0.4699999988079071f), vec3<f32>(0.89999997615814209f, 0.80000001192092896f, 0.62999999523162842f), vec3<f32>(_S49)) * vec3<f32>((0.86000001430511475f + 0.20000000298023224f * _S48.y));
    var tone_0 : vec3<f32>;
    if(((i_0 % u32(200)) > u32(194)))
    {
        tone_0 = vec3<f32>(0.035000000149011612f, 0.070000000298023224f, 0.17000000178813934f);
    }
    else
    {
        tone_0 = _S50;
    }
    var k_1 : Knot_0;
    k_1.p_3 = _S46;
    k_1.t_0 = normalize(_S47 - _S46);
    k_1.r_0 = 0.030999999493360519f * (0.87999999523162842f + 0.25999999046325684f * _S48.z);
    k_1.s_0 = _S46.z + _S49 * 9.0f;
    return ribbon_0(k_1, _S42, vec4<f32>(tone_0, 0.0f), cast_1);
}

@vertex
fn warp(@builtin(vertex_index) v_3 : u32, @builtin(instance_index) i_1 : u32) -> Strand_0
{
    return warp_vertex_0(v_3, i_1, false);
}

@vertex
fn warp_cast(@builtin(vertex_index) v_4 : u32, @builtin(instance_index) i_2 : u32) -> Strand_0
{
    return warp_vertex_0(v_4, i_2, true);
}

fn weft_at_0( s_1 : f32) -> vec3<f32>
{
    var _S51 : f32 = 10.199999809265137f * pow(s_1, 1.3500000238418579f) + 0.2199999988079071f * sin(s_1 * 17.0f) * s_1 * (1.0f - s_1);
    return vec3<f32>(mix(- loom_0.heading_0 * 80.0f, loom_0.shuttle_0 - loom_0.heading_0 * 5.5999999046325684f, s_1), -0.44999998807907104f * _S51 + (1.2400000095367432f * smoothstep(0.89999997615814209f, 1.0f, s_1) + 0.090000003576278687f), _S51);
}

fn weft_vertex_0( v_5 : u32,  cast_2 : bool) -> Strand_0
{
    var _S52 : vec2<f32> = corner_0(v_5);
    var _S53 : f32 = (f32(v_5 / u32(6)) + _S52.y) / 240.0f;
    var k_2 : Knot_0;
    var _S54 : vec3<f32> = weft_at_0(_S53);
    k_2.p_3 = _S54;
    k_2.t_0 = normalize(weft_at_0(_S53 + 0.0010000000474974513f) - _S54);
    k_2.r_0 = 0.061999998986721039f;
    k_2.s_0 = _S54.x;
    var o_1 : Strand_0 = ribbon_0(k_2, _S52, vec4<f32>(0.6600000262260437f, 0.016000000759959221f, 0.014000000432133675f, 0.0f), cast_2);
    var _S55 : bool;
    if(((loom_0.phase_0) < 0.17000000178813934f))
    {
        _S55 = true;
    }
    else
    {
        _S55 = ((loom_0.shuttle_0 * loom_0.heading_0) < -74.0f);
    }
    if(_S55)
    {
        o_1.clip_0 = vec4<f32>(2.0f, 2.0f, 2.0f, 1.0f);
    }
    return o_1;
}

@vertex
fn weft(@builtin(vertex_index) v_6 : u32) -> Strand_0
{
    return weft_vertex_0(v_6, false);
}

@vertex
fn weft_cast(@builtin(vertex_index) v_7 : u32) -> Strand_0
{
    return weft_vertex_0(v_7, true);
}

fn wire_vertex_0( v_8 : u32,  i_3 : u32,  cast_3 : bool) -> Strand_0
{
    var _S56 : vec2<f32> = corner_0(v_8);
    var k_3 : Knot_0;
    k_3.t_0 = vec3<f32>(0.0f, 1.0f, 0.0f);
    const _S57 : vec3<f32> = vec3<f32>(0.30000001192092896f, 0.33000001311302185f, 0.37999999523162842f);
    var _S58 : f32 = f32(v_8 / u32(6)) + _S56.y;
    var tone_1 : vec3<f32>;
    if((i_3 <= u32(800)))
    {
        k_3.p_3 = vec3<f32>(f32(i_3) * 0.20000000298023224f - 80.0f, mix(-7.5999999046325684f, 7.5999999046325684f, _S58 / 10.0f), loom_0.reed_0);
        k_3.r_0 = 0.026000000536441803f;
        tone_1 = _S57;
    }
    else
    {
        var _S59 : f32 = f32(i_3 - u32(801));
        var _S60 : f32 = heddle_z_0(_S59);
        var _S61 : u32 = u32(_S58);
        k_3.p_3 = vec3<f32>((_S59 + 0.5f) * 0.10000000149011612f - 80.0f, height_0(_S59) * 9.0f * _S60 / 20.0f + at_0[_S61], _S60);
        k_3.r_0 = 0.008999999612569809f + 0.034000001847743988f * bulge_0[_S61];
        tone_1 = vec3<f32>(0.5f, 0.41999998688697815f, 0.30000001192092896f);
    }
    k_3.s_0 = k_3.p_3.y;
    return ribbon_0(k_3, _S56, vec4<f32>(tone_1, 1.0f), cast_3);
}

@vertex
fn wire(@builtin(vertex_index) v_9 : u32, @builtin(instance_index) i_4 : u32) -> Strand_0
{
    return wire_vertex_0(v_9, i_4, false);
}

@vertex
fn wire_cast(@builtin(vertex_index) v_10 : u32, @builtin(instance_index) i_5 : u32) -> Strand_0
{
    return wire_vertex_0(v_10, i_5, true);
}

struct SunPoint_0
{
     uv_0 : vec2<f32>,
     depth_0 : f32,
     edge_0 : f32,
};

fn sunPoint_0( p_4 : vec3<f32>) -> SunPoint_0
{
    var _S62 : Transform_std140_0 = frame_0.light_0;
    var _S63 : vec4<f32> = Transform_apply_0(&(_S62), vec4<f32>(p_4, 1.0f));
    var _S64 : vec3<f32> = _S63.xyz;
    var s_2 : SunPoint_0;
    s_2.uv_0 = _S64.xy * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S65 : f32 = _S64.z;
    s_2.depth_0 = _S65;
    s_2.edge_0 = smoothstep(0.86000001430511475f, 0.98500001430511475f, max(abs(_S64.x), abs(_S64.y)));
    var _S66 : bool;
    if((_S65 <= 0.0f))
    {
        _S66 = true;
    }
    else
    {
        _S66 = (_S65 >= 1.0f);
    }
    if(_S66)
    {
        s_2.edge_0 = 1.0f;
    }
    return s_2;
}

fn open_light_0( p_5 : vec3<f32>) -> f32
{
    var _S67 : vec3<f32> = frame_0.sun_0.xyz;
    var _S68 : f32 = (0.44999998807907104f * p_5.z - p_5.y) / (_S67.y - 0.44999998807907104f * _S67.z);
    var _S69 : vec3<f32> = p_5 + _S67 * vec3<f32>(_S68);
    var _S70 : bool;
    if((_S68 < 0.15000000596046448f))
    {
        _S70 = true;
    }
    else
    {
        _S70 = ((_S69.z) < 0.0f);
    }
    if(_S70)
    {
        _S70 = true;
    }
    else
    {
        _S70 = ((_S69.z) > 20.0f);
    }
    if(_S70)
    {
        _S70 = true;
    }
    else
    {
        _S70 = ((abs(_S69.x)) > 80.0f);
    }
    if(_S70)
    {
        return 1.0f;
    }
    return mix(0.41999998688697815f, 0.9100000262260437f, mix(0.11999999731779099f, figure_0(_S69.x, loom_0.pick_0 * 0.10000000149011612f), loom_0.shed_0));
}

fn panes_0( p_6 : vec3<f32>) -> f32
{
    var _S71 : f32 = smoothstep(-20.0f, -40.0f, p_6.y);
    var _S72 : f32 = p_6.z;
    var _S73 : f32 = max(max(smoothstep(-3.0f, -16.0f, _S72), _S71), loom_0.broad_0);
    if((_S73 <= 0.0f))
    {
        return 1.0f;
    }
    var _S74 : vec3<f32> = frame_0.sun_0.xyz;
    var _S75 : vec3<f32> = p_6 + _S74 * vec3<f32>(((-300.0f - _S72) / _S74.z));
    return mix(1.0f, smoothstep(2.0f, 9.0f, abs(fract((_S75.x - 96.699996948242188f) / 150.0f) - 0.5f) * 150.0f) * smoothstep(2.5f, 11.0f, abs(fract((_S75.y - 118.5f) / 200.0f) - 0.5f) * 200.0f) * mix(1.0f, smoothstep(190.0f, 150.0f, abs(p_6.x)) * smoothstep(-200.0f, -160.0f, _S72) * smoothstep(150.0f, 110.0f, _S72), _S71), _S73);
}

fn map_light_0( p_7 : vec3<f32>,  wide_0 : bool) -> f32
{
    var _S76 : SunPoint_0 = sunPoint_0(p_7);
    var _S77 : f32 = panes_0(p_7);
    var _S78 : f32 = open_light_0(p_7) * _S77;
    var _S79 : f32 = max(loom_0.fine_0, loom_0.broad_0);
    var _S80 : bool;
    if(((_S76.edge_0) >= 1.0f))
    {
        _S80 = true;
    }
    else
    {
        _S80 = (_S79 <= 0.0f);
    }
    if(_S80)
    {
        return _S78;
    }
    var _S81 : f32 = frame_0.sun_0.w;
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
            var i_6 : i32 = i32(-1);
            loop
            {
                if((i_6 <= i32(1)))
                {
                }
                else
                {
                    break;
                }
                var sum_1 : f32 = sum_0 + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S76.uv_0 + vec2<f32>(f32(i_6), f32(j_0)) * vec2<f32>(_S81) * vec2<f32>(1.25f)), (_S76.depth_0 - 0.00039999998989515007f)));
                i_6 = i_6 + i32(1);
                sum_0 = sum_1;
            }
            j_0 = j_0 + i32(1);
        }
        sum_0 = sum_0 / 9.0f;
    }
    else
    {
        sum_0 = (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S76.uv_0), (_S76.depth_0 - 0.00039999998989515007f)));
    }
    if(((loom_0.fine_0) > 0.0f))
    {
        sum_0 = sum_0 * _S77;
    }
    else
    {
        sum_0 = sum_0 * _S78;
    }
    return mix(sum_0, _S78, max(_S76.edge_0, 1.0f - _S79));
}

fn ambient_0( p_8 : vec3<f32>,  n_0 : vec3<f32>) -> vec3<f32>
{
    var _S82 : f32 = p_8.z;
    var _S83 : f32 = smoothstep(0.0f, 1.5f, 0.44999998807907104f * _S82 - abs(p_8.y)) * step(0.0f, _S82) * step(_S82, 20.0f);
    var _S84 : f32 = n_0.y;
    var _S85 : f32 = 0.5f * _S84;
    return (vec3<f32>(0.15000000596046448f, 0.25f, 0.4699999988079071f) * vec3<f32>((0.5f + _S85)) + vec3<f32>(0.20000000298023224f, 0.10999999940395355f, 0.054999999701976776f) * vec3<f32>((0.5f - _S85)) + vec3<f32>(0.10000000149011612f, 0.14000000059604645f, 0.2199999988079071f) * vec3<f32>(abs(n_0.x))) * vec3<f32>(mix(1.0f, 0.41999998688697815f, _S83)) + vec3<f32>(0.5f, 0.27000001072883606f, 0.11500000208616257f) * vec3<f32>((open_light_0(vec3<f32>(p_8.x, -0.44999998807907104f * _S82, _S82)) * _S83)) * vec3<f32>((0.31999999284744263f - 0.20000000298023224f * _S84));
}

fn silk_0( p_9 : vec3<f32>,  n_1 : vec3<f32>,  t_1 : vec3<f32>,  e_0 : vec3<f32>,  tone_2 : vec3<f32>,  sheen_0 : f32) -> vec3<f32>
{
    var _S86 : vec3<f32> = frame_0.sun_0.xyz;
    var _S87 : f32 = dot(n_1, _S86);
    var _S88 : f32 = dot(t_1, normalize(_S86 + e_0));
    return frame_0.directLight_0.xyz * vec3<f32>(map_light_0(p_9 + n_1 * vec3<f32>(0.029999999329447746f), true)) * (tone_2 * vec3<f32>(clamp((_S87 + 0.30000001192092896f) / 1.2999999523162842f, 0.0f, 1.0f)) * vec3<f32>(0.89999997615814209f) + vec3<f32>((sheen_0 * (pow(max(1.0f - _S88 * _S88, 0.0f), 70.0f) * clamp(_S87 + 0.40000000596046448f, 0.0f, 1.0f)))) * mix(tone_2, vec3<f32>(1.0f), vec3<f32>(0.5f)) + tone_2 * vec3<f32>((pow(max(dot(- e_0, _S86), 0.0f), 3.0f) * pow(1.0f - abs(dot(n_1, e_0)), 1.5f))) * vec3<f32>(1.6000000238418579f)) + ambient_0(p_9, n_1) * tone_2;
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) p_10 : vec3<f32>,
    @location(1) side_1 : vec3<f32>,
    @location(2) along_1 : vec3<f32>,
    @location(3) st_1 : vec3<f32>,
    @interpolate(flat) @location(4) look_2 : vec4<f32>,
};

@fragment
fn strand( _S89 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S90 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S89.p_10);
    var _S91 : vec3<f32> = normalize(_S89.along_1);
    var _S92 : f32 = clamp(_S89.st_1.x, -1.0f, 1.0f);
    var _S93 : vec3<f32> = cross(_S89.side_1, _S91);
    var _S94 : f32 = _S89.st_1.y * 7.0f;
    var _S95 : f32 = clamp(1.2999999523162842f - (fwidth((_S94))) * 2.5999999046325684f, 0.0f, 1.0f) * clamp(_S89.st_1.z * 1.6000000238418579f - 0.60000002384185791f, 0.0f, 1.0f);
    var _S96 : f32 = cos((_S94 + _S92 * 0.55000001192092896f) * 2.0f * 3.1415927410125732f);
    var n_2 : vec3<f32> = normalize(_S89.side_1 * vec3<f32>(_S92) + normalize(_S93) * vec3<f32>(f32((i32(sign((dot(_S93, _S90))))))) * vec3<f32>(sqrt(max(1.0f - _S92 * _S92, 0.0f))) + _S91 * vec3<f32>(_S96) * vec3<f32>(0.2199999988079071f) * vec3<f32>(_S95));
    if(((_S89.look_2.w) > 0.5f))
    {
        var _S97 : vec3<f32> = frame_0.sun_0.xyz;
        var _S98 : f32 = dot(n_2, _S97);
        var _S99 : vec3<f32> = _S89.look_2.xyz;
        var _S100 : pixelOutput_0 = pixelOutput_0( vec4<f32>(frame_0.directLight_0.xyz * vec3<f32>(map_light_0(_S89.p_10 + n_2 * vec3<f32>(0.029999999329447746f), true)) * _S99 * vec3<f32>((0.2199999988079071f * max(_S98, 0.0f) + 0.5f * (pow(max(1.0f - pow(dot(_S91, normalize(_S97 + _S90)), 2.0f), 0.0f), 90.0f) * clamp(_S98 + 0.5f, 0.0f, 1.0f)))) + ambient_0(_S89.p_10, reflect(- _S90, n_2)) * _S99 * vec3<f32>(0.80000001192092896f), 1.0f) );
        return _S100;
    }
    var _S101 : pixelOutput_0 = pixelOutput_0( vec4<f32>(silk_0(_S89.p_10, n_2, _S91, _S90, _S89.look_2.xyz * vec3<f32>(mix(1.0f, 0.74000000953674316f + 0.25999999046325684f * smoothstep(-1.0f, -0.20000000298023224f, _S96), _S95)), 0.2199999988079071f), 1.0f) );
    return _S101;
}

@vertex
fn lint(@builtin(vertex_index) v_11 : u32, @builtin(instance_index) i_7 : u32) -> Strand_0
{
    var _S102 : vec2<f32> = corner_0(v_11);
    var _S103 : f32 = f32(i_7);
    var _S104 : vec3<f32> = hash3_0(_S103 + 91.0f);
    var _S105 : f32 = _S104.x * 26.0f;
    var _S106 : f32 = clamp(floor((_S105 + 26.0f * round((frame_0.eye_0.x + 8.0f - _S105) / 26.0f) + 80.0f) / 0.10000000149011612f), 0.0f, 1599.0f);
    var _S107 : vec3<f32> = hash3_0(_S103 * 3.0999999046325684f + _S106);
    var _S108 : f32 = (f32(v_11 / u32(6)) + _S102.y) / 5.0f;
    var _S109 : f32 = _S107.x * 2.0f * 3.1415927410125732f;
    var _S110 : vec3<f32> = vec3<f32>(cos(_S109), sin(_S109), _S107.y - 0.5f);
    var _S111 : f32 = _S107.z;
    var k_4 : Knot_0;
    var _S112 : vec3<f32> = vec3<f32>(_S108);
    var _S113 : vec3<f32> = vec3<f32>(sin(_S109 * 3.0f), cos(_S109 * 2.0f), cos(_S109 * 5.0f)) * _S112;
    k_4.p_3 = warp_at_0(_S106, height_0(_S106), 2.0f + 15.0f * _S104.y) + vec3<f32>((0.11999999731779099f + 0.34000000357627869f * _S111 * _S111)) * (_S110 * _S112 + _S113 * _S112 * vec3<f32>(0.60000002384185791f));
    k_4.t_0 = normalize(_S110 + _S113 * vec3<f32>(1.2000000476837158f));
    k_4.r_0 = 0.00279999990016222f;
    k_4.s_0 = 0.0f;
    var o_2 : Strand_0 = ribbon_0(k_4, _S102, vec4<f32>(0.89999997615814209f, 0.80000001192092896f, 0.63999998569488525f, 0.0f), false);
    o_2.st_0[i32(2)] = o_2.st_0[i32(2)] * (1.0f - 0.60000002384185791f * _S108);
    return o_2;
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) p_11 : vec3<f32>,
    @location(1) side_2 : vec3<f32>,
    @location(2) along_2 : vec3<f32>,
    @location(3) st_2 : vec3<f32>,
    @interpolate(flat) @location(4) look_3 : vec4<f32>,
};

@fragment
fn lint_shade( _S114 : pixelInput_1, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_1
{
    var _S115 : f32 = clamp(_S114.st_2.z, 0.0f, 1.0f) * 0.75f;
    var _S116 : pixelOutput_1 = pixelOutput_1( vec4<f32>(_S114.look_3.xyz * (frame_0.directLight_0.xyz * vec3<f32>(map_light_0(_S114.p_11, false)) * vec3<f32>((0.25f + 2.2000000476837158f * pow(max(dot(- normalize(frame_0.eye_0.xyz - _S114.p_11), frame_0.sun_0.xyz), 0.0f), 4.0f))) * vec3<f32>(0.44999998807907104f) + vec3<f32>(0.11999999731779099f)) * vec3<f32>(_S115), _S115) );
    return _S116;
}

struct Mote_0
{
    @builtin(position) clip_3 : vec4<f32>,
    @location(0) uv_1 : vec2<f32>,
    @interpolate(flat) @location(1) light_1 : vec3<f32>,
};

@vertex
fn mote(@builtin(vertex_index) v_12 : u32, @builtin(instance_index) i_8 : u32) -> Mote_0
{
    var _S117 : vec2<f32> = corner_0(v_12);
    var o_3 : Mote_0;
    var _S118 : vec2<f32> = vec2<f32>(_S117.x, _S117.y * 2.0f - 1.0f);
    o_3.uv_1 = _S118;
    var _S119 : f32 = f32(i_8);
    var _S120 : vec3<f32> = hash3_0(_S119 + 311.0f);
    var _S121 : vec3<f32> = hash3_0(_S119 * 1.8999999761581421f + 17.0f);
    const _S122 : vec3<f32> = vec3<f32>(52.0f, 18.0f, 22.0f);
    var _S123 : vec3<f32> = _S120 * _S122 + ((_S121 - vec3<f32>(0.5f)) * vec3<f32>(1.1000000238418579f, 0.5f, 0.80000001192092896f) * vec3<f32>(loom_0.seconds_0) + vec3<f32>(0.0f, 0.14000000059604645f, 0.0f) * sin(vec3<f32>((loom_0.seconds_0 * 0.40000000596046448f)) + _S120 * vec3<f32>(20.0f)));
    var _S124 : f32 = frame_0.eye_0.x + 22.0f;
    var _S125 : vec3<f32> = _S123 + _S122 * round((vec3<f32>(_S124, 0.0f, 9.0f) - _S123) / _S122);
    var _S126 : Transform_std140_0 = frame_0.camera_0;
    var _S127 : vec4<f32> = Transform_apply_0(&(_S126), vec4<f32>(_S125, 1.0f));
    var _S128 : f32 = length(vec3<f32>(frame_0.camera_0.x_0.y, frame_0.camera_0.y_0.y, frame_0.camera_0.z_0.y));
    var _S129 : f32 = _S127.w;
    var _S130 : f32 = _S121.x;
    var _S131 : f32 = 0.0099999997764825821f + 0.016000000759959221f * _S130 * _S130;
    var _S132 : f32 = max(_S131, 0.89999997615814209f * (2.0f * max(_S129, 0.05000000074505806f) * frame_0.motion_0.w / _S128));
    o_3.light_1 = frame_0.directLight_0.xyz * vec3<f32>(map_light_0(_S125, false)) * vec3<f32>((0.059999998658895493f + 1.5f * pow(max(dot(- normalize(frame_0.eye_0.xyz - _S125), frame_0.sun_0.xyz), 0.0f), 5.0f))) * vec3<f32>(pow(_S131 / _S132, 2.0f)) * vec3<f32>(smoothstep(0.80000001192092896f, 2.5f, _S129)) * vec3<f32>(smoothstep(1.0f, 0.69999998807907104f, abs(_S125.x - _S124) * 2.0f / 52.0f));
    o_3.clip_3 = _S127 + vec4<f32>(_S118 * vec2<f32>(_S132) * vec2<f32>(_S128 * frame_0.motion_0.z / frame_0.motion_0.w, _S128), 0.0f, 0.0f);
    return o_3;
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) uv_2 : vec2<f32>,
    @interpolate(flat) @location(1) light_2 : vec3<f32>,
};

@fragment
fn mote_shade( _S133 : pixelInput_2, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_2
{
    var _S134 : pixelOutput_2 = pixelOutput_2( vec4<f32>(_S133.light_2 * vec3<f32>((1.0f - smoothstep(0.20000000298023224f, 1.0f, length(_S133.uv_2)))) * vec3<f32>(0.80000001192092896f), 0.0f) );
    return _S134;
}

struct Cloth_0
{
    @builtin(position) clip_5 : vec4<f32>,
    @location(0) p_12 : vec3<f32>,
};

@vertex
fn cloth(@builtin(vertex_index) v_13 : u32) -> Cloth_0
{
    var _S135 : vec2<f32> = corner_0(v_13);
    var o_4 : Cloth_0;
    var _S136 : vec3<f32> = vec3<f32>(_S135.x * 80.0f, 0.0f, -110.0f * _S135.y);
    o_4.p_12 = _S136;
    var _S137 : Transform_std140_0 = frame_0.camera_0;
    var _S138 : vec4<f32> = Transform_apply_0(&(_S137), vec4<f32>(_S136, 1.0f));
    o_4.clip_5 = _S138;
    return o_4;
}

struct vertexOutput_0
{
    @builtin(position) output_3 : vec4<f32>,
};

@vertex
fn cloth_cast(@builtin(vertex_index) v_14 : u32) -> vertexOutput_0
{
    var _S139 : vec2<f32> = corner_0(v_14);
    var _S140 : Transform_std140_0 = frame_0.light_0;
    var _S141 : vec4<f32> = Transform_apply_0(&(_S140), vec4<f32>(_S139.x * 80.0f, -0.60000002384185791f, -110.0f * _S139.y, 1.0f));
    var _S142 : vertexOutput_0 = vertexOutput_0( _S141 );
    return _S142;
}

fn satin_ties_0( at_1 : vec2<f32>) -> f32
{
    var _S143 : vec2<f32> = (at_1 - vec2<f32>(0.5f)) / vec2<f32>(8.0f);
    var _S144 : f32 = _S143.x;
    var _S145 : f32 = _S143.y;
    var _S146 : vec3<f32> = vec3<f32>(_S144 + 3.0f * _S145, 3.0f * _S144 + _S145, 2.0f * (_S144 - _S145));
    var _S147 : vec3<f32> = dpdx(_S146);
    var _S148 : vec3<f32> = dpdy(_S146);
    return dot(cos(_S146 * vec3<f32>(6.2831854820251465f)), exp(vec3<f32>(-6.0f) * (_S147 * _S147 + _S148 * _S148))) * 0.25f;
}

fn hash2_0( p_13 : vec2<f32>) -> f32
{
    var q_2 : vec3<f32> = fract(p_13.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_3 : vec3<f32> = q_2 + vec3<f32>(dot(q_2, q_2.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_3.x + q_3.y) * q_3.z);
}

fn noise_0( p_14 : vec2<f32>) -> f32
{
    var _S149 : vec2<f32> = floor(p_14);
    var f_0 : vec2<f32> = fract(p_14);
    var f_1 : vec2<f32> = f_0 * f_0 * (vec2<f32>(3.0f) - vec2<f32>(2.0f) * f_0);
    var _S150 : f32 = f_1.x;
    return mix(mix(hash2_0(_S149), hash2_0(_S149 + vec2<f32>(1.0f, 0.0f)), _S150), mix(hash2_0(_S149 + vec2<f32>(0.0f, 1.0f)), hash2_0(_S149 + vec2<f32>(1.0f)), _S150), f_1.y);
}

struct pixelOutput_3
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) p_15 : vec3<f32>,
};

@fragment
fn cloth_shade( _S151 : pixelInput_3, @builtin(position) clip_6 : vec4<f32>) -> pixelOutput_3
{
    var _S152 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S151.p_15);
    var _S153 : f32 = _S151.p_15.x;
    var _S154 : f32 = (_S153 + 80.0f) / 0.10000000149011612f;
    var _S155 : f32 = _S151.p_15.z;
    var _S156 : f32 = loom_0.woven_0 + _S155 / 0.10000000149011612f;
    var _S157 : vec2<f32> = vec2<f32>(_S154, _S156);
    var _S158 : vec2<f32> = floor(_S157);
    var _S159 : vec2<f32> = fract(_S157) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    var _S160 : f32 = _S158.y;
    var _S161 : vec2<f32> = (fwidth((_S157)));
    var _S162 : f32 = clamp(1.3999999761581421f - max(_S161.x, _S161.y) * 1.6000000238418579f, 0.0f, 1.0f);
    var _S163 : f32 = figure_0(_S153, _S160 * 0.10000000149011612f);
    var _S164 : vec3<f32> = frame_0.sun_0.xyz;
    const _S165 : vec3<f32> = vec3<f32>(0.86000001430511475f, 0.76999998092651367f, 0.60000002384185791f);
    const _S166 : vec3<f32> = vec3<f32>(0.40000000596046448f, 0.0070000002160668373f, 0.012000000104308128f);
    var _S167 : f32 = f32((i32(sign((_S152.y)))));
    var _S168 : bool = (_S167 > 0.0f);
    var _S169 : f32;
    if((raised_0(_S158.x, _S160)) == _S168)
    {
        _S169 = 1.0f;
    }
    else
    {
        _S169 = 0.0f;
    }
    var _S170 : f32 = satin_ties_0(_S157) * (1.0f - _S162);
    var _S171 : f32;
    if(_S168)
    {
        _S171 = _S163;
    }
    else
    {
        _S171 = 1.0f - _S163;
    }
    var _S172 : f32 = saturate(mix(mix(0.94999998807907104f, 0.035000000149011612f, _S171), _S169, _S162) + _S170 * (0.23499999940395355f * _S171 - 0.14499999582767487f));
    var _S173 : vec2<f32> = vec2<f32>(0.5f);
    var _S174 : vec2<f32> = vec2<f32>(noise_0(_S157 * vec2<f32>(0.19499999284744263f, 0.008999999612569809f)), noise_0(_S157 * vec2<f32>(0.0080000003799796104f, 0.17000000178813934f))) - _S173;
    var _S175 : f32 = mix(_S174.y, _S174.x, _S172);
    var _S176 : f32 = 1.0f - _S172;
    var _S177 : vec3<f32> = vec3<f32>(_S172);
    var _S178 : vec3<f32> = vec3<f32>((1.0f + 0.20000000298023224f * (noise_0(vec2<f32>(_S154 * 0.89999997615814209f, _S156 * 0.0040000001899898052f)) - 0.5f) * _S172 + 0.25999999046325684f * (noise_0(vec2<f32>(_S154 * 0.0060000000521540642f, _S156 * 0.80000001192092896f)) - 0.5f) * _S176 + 0.2800000011920929f * _S175));
    var _S179 : vec3<f32> = mix(_S166, _S165, _S177) * _S178;
    var _S180 : vec2<f32> = _S151.p_15.xz;
    var _S181 : f32 = noise_0(_S180 * vec2<f32>(0.05000000074505806f)) * 1.3999999761581421f;
    var _S182 : f32 = _S155 * 0.02199999988079071f;
    var _S183 : vec2<f32> = vec2<f32>(0.035000000149011612f);
    var _S184 : vec2<f32> = vec2<f32>(9.0f);
    var _S185 : vec2<f32> = (vec2<f32>((noise_0(vec2<f32>((_S153 + 0.34999999403953552f) * 0.10999999940395355f + _S181, _S182)) - noise_0(vec2<f32>(_S153 * 0.10999999940395355f + _S181, _S182))) * 2.4000000953674316f, (noise_0((_S180 + vec2<f32>(0.0f, 0.5f)) * _S183 + _S184) - noise_0(_S180 * _S183 + _S184)) * 5.0f) + vec2<f32>(0.14499999582767487f, 0.082000002264976501f) * (vec2<f32>(noise_0(_S157 * vec2<f32>(0.028999999165534973f, 0.0040000001899898052f)), noise_0(_S157 * vec2<f32>(0.0030000000260770321f, 0.02199999988079071f))) - _S173) + vec2<f32>(0.041999999433755875f) * _S174) * vec2<f32>(smoothstep(-1.0f, -26.0f, _S155));
    var _S186 : f32 = _S185.x;
    var _S187 : f32 = _S185.y;
    var _S188 : f32 = _S159.x;
    var _S189 : f32 = _S159.y;
    var _S190 : vec3<f32> = normalize(vec3<f32>(- _S186, _S167, - _S187) + mix(vec3<f32>(_S188 * 0.25f, 0.0f, _S189 * 0.80000001192092896f), vec3<f32>(_S188 * 0.80000001192092896f, 0.0f, _S189 * 0.25f), vec3<f32>(_S169)) * vec3<f32>(_S162));
    var _S191 : vec3<f32> = normalize(_S164 + _S152);
    var _S192 : f32 = dot(normalize(vec3<f32>(0.0f, _S187 * 1.6000000238418579f, 1.0f)), _S191);
    var _S193 : f32 = dot(normalize(vec3<f32>(1.0f, _S186 * 1.6000000238418579f, 0.0f)), _S191);
    var _S194 : f32 = pow(max(1.0f - _S192 * _S192, 0.0f), 16.0f);
    var _S195 : f32 = pow(max(1.0f - _S193 * _S193, 0.0f), 16.0f);
    var _S196 : vec3<f32> = vec3<f32>(((1.0f - 0.5f * _S162 * max(_S188 * _S188 * _S188 * _S188, _S189 * _S189 * _S189 * _S189)) * (1.0f - 0.2800000011920929f * _S170)));
    var _S197 : pixelOutput_3 = pixelOutput_3( vec4<f32>(frame_0.directLight_0.xyz * vec3<f32>(map_light_0(_S151.p_15 + vec3<f32>(0.0f, 0.05000000074505806f * _S167, 0.0f), true)) * (_S179 * vec3<f32>(max(dot(_S190, _S164), 0.0f)) * vec3<f32>(0.37000000476837158f) + ((_S165 * vec3<f32>(_S194) * _S177 + mix(_S166, vec3<f32>(1.0f, 0.30000001192092896f, 0.2199999988079071f), vec3<f32>(0.2199999988079071f)) * vec3<f32>(_S195) * vec3<f32>(_S176)) * vec3<f32>(0.14000000059604645f) + mix(vec3<f32>(1.0f, 0.37999999523162842f, 0.23999999463558197f), _S165, _S177) * vec3<f32>(mix(pow(_S195, 4.0f), pow(_S194, 4.0f), _S172)) * vec3<f32>((0.10000000149011612f + 0.094999998807907104f * _S175)) * vec3<f32>(saturate(1.0f - 1.7000000476837158f * _S170))) * _S178) * _S196 + (ambient_0(_S151.p_15, _S190) + vec3<f32>(0.05000000074505806f, 0.039999999105930328f, 0.035000000149011612f)) * _S179 * _S196, 1.0f) );
    return _S197;
}

struct Solid_0
{
    @builtin(position) clip_7 : vec4<f32>,
    @location(0) p_16 : vec3<f32>,
    @location(1) n_3 : vec3<f32>,
    @location(2) local_0 : vec3<f32>,
    @interpolate(flat) @location(3) kind_0 : f32,
};

fn place_0( at_2 : vec4<f32>,  n_4 : vec3<f32>) -> Solid_0
{
    var o_5 : Solid_0;
    var _S198 : vec3<f32> = at_2.xyz;
    o_5.local_0 = _S198;
    var _S199 : f32 = at_2.w;
    o_5.kind_0 = _S199 % 8.0f;
    o_5.p_16 = _S198;
    o_5.n_3 = n_4;
    if((_S199 >= 16.0f))
    {
        var _S200 : f32 = 1.0f / sqrt(1.2024999856948853f);
        var _S201 : vec3<f32> = vec3<f32>(0.0f, _S200, 0.44999998807907104f * _S200);
        var _S202 : vec3<f32> = vec3<f32>(0.0f, -0.44999998807907104f * _S200, _S200);
        var _S203 : vec3<f32> = vec3<f32>(loom_0.heading_0, 0.0f, 0.0f);
        o_5.p_16 = vec3<f32>(loom_0.shuttle_0, -4.8149995803833008f, 10.699999809265137f) + _S201 * vec3<f32>(1.1200000047683716f) + _S203 * vec3<f32>(at_2.x) + _S201 * vec3<f32>(at_2.y) + _S202 * vec3<f32>(at_2.z);
        o_5.n_3 = _S203 * vec3<f32>(n_4.x) + _S201 * vec3<f32>(n_4.y) + _S202 * vec3<f32>(n_4.z);
    }
    else
    {
        if((_S199 >= 8.0f))
        {
            o_5.p_16[i32(2)] = o_5.p_16[i32(2)] + loom_0.reed_0;
        }
    }
    return o_5;
}

struct vertexInput_0
{
    @location(0) at_3 : vec4<f32>,
    @location(1) n_5 : vec4<f32>,
};

@vertex
fn solid( _S204 : vertexInput_0) -> Solid_0
{
    var o_6 : Solid_0 = place_0(_S204.at_3, _S204.n_5.xyz);
    var _S205 : Transform_std140_0 = frame_0.camera_0;
    var _S206 : vec4<f32> = Transform_apply_0(&(_S205), vec4<f32>(o_6.p_16, 1.0f));
    o_6.clip_7 = _S206;
    return o_6;
}

struct vertexOutput_1
{
    @builtin(position) output_5 : vec4<f32>,
};

struct vertexInput_1
{
    @location(0) at_4 : vec4<f32>,
    @location(1) n_6 : vec4<f32>,
};

@vertex
fn solid_cast( _S207 : vertexInput_1) -> vertexOutput_1
{
    var _S208 : Transform_std140_0 = frame_0.light_0;
    var _S209 : vec4<f32> = Transform_apply_0(&(_S208), vec4<f32>(place_0(_S207.at_4, _S207.n_6.xyz).p_16, 1.0f));
    var _S210 : vertexOutput_1 = vertexOutput_1( _S209 );
    return _S210;
}

fn hash1_0( p_17 : f32) -> f32
{
    var x_4 : f32 = fract(p_17 * 0.1031000018119812f);
    var x_5 : f32 = x_4 * (x_4 + 33.330001831054688f);
    return fract(x_5 * (x_5 + x_5));
}

struct pixelOutput_4
{
    @location(0) output_6 : vec4<f32>,
};

struct pixelInput_4
{
    @location(0) p_18 : vec3<f32>,
    @location(1) n_7 : vec3<f32>,
    @location(2) local_1 : vec3<f32>,
    @interpolate(flat) @location(3) kind_1 : f32,
};

@fragment
fn solid_shade( _S211 : pixelInput_4, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_4
{
    var _S212 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S211.p_18);
    var _S213 : vec3<f32> = frame_0.sun_0.xyz;
    var n_8 : vec3<f32> = normalize(_S211.n_7);
    var n_9 : vec3<f32>;
    if(((dot(n_8, _S212)) < 0.0f))
    {
        n_9 = - n_8;
    }
    else
    {
        n_9 = n_8;
    }
    var tone_3 : vec3<f32>;
    var gloss_0 : f32;
    var tight_0 : f32;
    if(((_S211.kind_1) < 0.5f))
    {
        var _S214 : f32 = _S211.local_1.x;
        var _S215 : f32 = _S211.local_1.y;
        var _S216 : f32 = _S211.local_1.z;
        var _S217 : vec3<f32> = mix(vec3<f32>(0.30000001192092896f, 0.125f, 0.037999998778104782f), vec3<f32>(0.62000000476837158f, 0.34000000357627869f, 0.12999999523162842f), vec3<f32>((noise_0(vec2<f32>(_S214 * 0.2199999988079071f, (_S215 * 1.2999999523162842f + _S216) * 3.2000000476837158f)) * 0.60000002384185791f + noise_0(vec2<f32>(_S214 * 1.3999999761581421f, (_S215 - _S216) * 21.0f)) * 0.40000000596046448f)));
        gloss_0 = 0.2800000011920929f;
        tight_0 = 140.0f;
        tone_3 = _S217;
    }
    else
    {
        if(((_S211.kind_1) < 1.5f))
        {
            const _S218 : vec3<f32> = vec3<f32>(0.5f, 0.5f, 0.51999998092651367f);
            gloss_0 = 1.2999999523162842f;
            tight_0 = 180.0f;
            tone_3 = _S218;
        }
        else
        {
            if(((_S211.kind_1) < 2.5f))
            {
                var _S219 : f32 = _S211.local_1.x;
                var _S220 : f32 = _S219 * 8.5f + 0.15999999642372131f * sin(_S219 * 3.0f);
                var _S221 : f32 = clamp(1.2999999523162842f - (fwidth((_S220))) * 2.0f, 0.0f, 1.0f);
                var _S222 : f32 = _S220 * 2.0f * 3.1415927410125732f;
                var _S223 : vec3<f32> = vec3<f32>(0.62000000476837158f, 0.02199999988079071f, 0.017999999225139618f) * vec3<f32>(mix(1.0f, 0.55000001192092896f + 0.44999998807907104f * smoothstep(-1.0f, 0.20000000298023224f, cos(_S222)), _S221));
                n_9 = normalize(n_9 + vec3<f32>(loom_0.heading_0, 0.0f, 0.0f) * vec3<f32>(sin(_S222)) * vec3<f32>(0.55000001192092896f) * vec3<f32>(_S221));
                gloss_0 = 0.10000000149011612f;
                tight_0 = 60.0f;
                tone_3 = _S223;
            }
            else
            {
                if(((_S211.kind_1) > 3.5f))
                {
                    var _S224 : f32 = _S211.local_1.z;
                    var _S225 : f32 = floor(_S224 / 19.0f);
                    var _S226 : f32 = _S211.local_1.x;
                    var _S227 : vec3<f32> = mix(vec3<f32>(0.054999999701976776f, 0.029999999329447746f, 0.017999999225139618f), vec3<f32>(0.17000000178813934f, 0.097999997437000275f, 0.054000001400709152f), vec3<f32>((noise_0(vec2<f32>(_S226 * 0.017999999225139618f + _S225 * 7.3000001907348633f, _S224 * 0.55000001192092896f)) * 0.60000002384185791f + noise_0(vec2<f32>(_S226 * 0.11999999731779099f, _S224 * 3.0f)) * 0.40000000596046448f))) * vec3<f32>((0.69999998807907104f + 0.5f * hash1_0(_S225 + 40.0f))) * vec3<f32>((0.25f + 0.75f * smoothstep(0.0f, 0.5f, 9.5f - abs(_S224 - (_S225 + 0.5f) * 19.0f))));
                    gloss_0 = 0.10000000149011612f;
                    tight_0 = 25.0f;
                    tone_3 = _S227;
                }
                else
                {
                    var _S228 : f32 = _S211.local_1.x;
                    var _S229 : bool = ((abs(_S228)) > 98.5f);
                    if(_S229)
                    {
                        gloss_0 = _S211.local_1.z + _S211.local_1.y;
                    }
                    else
                    {
                        gloss_0 = _S228;
                    }
                    if(_S229)
                    {
                        tight_0 = _S228;
                    }
                    else
                    {
                        tight_0 = _S211.local_1.z + _S211.local_1.y;
                    }
                    var _S230 : vec3<f32> = mix(vec3<f32>(0.094999998807907104f, 0.046000000089406967f, 0.019999999552965164f), vec3<f32>(0.28999999165534973f, 0.1550000011920929f, 0.068000003695487976f), vec3<f32>((noise_0(vec2<f32>(gloss_0 * 0.059999998658895493f, tight_0 * 2.0999999046325684f)) * 0.55000001192092896f + noise_0(vec2<f32>(gloss_0 * 0.69999998807907104f, tight_0 * 17.0f)) * 0.44999998807907104f)));
                    gloss_0 = 0.11999999731779099f;
                    tight_0 = 60.0f;
                    tone_3 = _S230;
                }
            }
        }
    }
    var _S231 : f32 = map_light_0(_S211.p_18 + n_9 * vec3<f32>(0.05000000074505806f), true);
    var _S232 : f32 = 0.25f + 0.75f * pow(1.0f - max(dot(n_9, _S212), 0.0f), 4.0f);
    var _S233 : f32 = max(dot(n_9, normalize(_S213 + _S212)), 0.0f);
    var _S234 : f32 = gloss_0 * pow(_S233, tight_0) * 3.0f + gloss_0 * 0.5f * pow(_S233, 12.0f);
    if(((_S211.kind_1) < 2.5f))
    {
        tight_0 = 0.34999999403953552f + 0.64999997615814209f * smoothstep(-0.69999998807907104f, 0.64999997615814209f, _S211.local_1.y);
    }
    else
    {
        tight_0 = 1.0f;
    }
    var _S235 : pixelOutput_4 = pixelOutput_4( vec4<f32>(frame_0.directLight_0.xyz * vec3<f32>(_S231) * (tone_3 * vec3<f32>(max(dot(n_9, _S213), 0.0f)) + vec3<f32>(_S234)) + ambient_0(_S211.p_18, n_9) * tone_3 * vec3<f32>(tight_0) + ambient_0(_S211.p_18, reflect(- _S212, n_9)) * vec3<f32>(_S232) * vec3<f32>(gloss_0) * vec3<f32>(tight_0), 1.0f) );
    return _S235;
}

struct Far_0
{
    @builtin(position) clip_9 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn Far_x24init_0( clip_10 : vec4<f32>,  ndc_1 : vec2<f32>) -> Far_0
{
    var _S236 : Far_0;
    _S236.clip_9 = clip_10;
    _S236.ndc_0 = ndc_1;
    return _S236;
}

@vertex
fn far(@builtin(vertex_index) v_15 : u32) -> Far_0
{
    var _S237 : vec2<f32> = vec2<f32>(f32((((v_15 << (u32(1)))) & (u32(2)))), f32((v_15 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Far_x24init_0(vec4<f32>(_S237, 0.99999988079071045f, 1.0f), _S237);
}

fn room_0( ray_0 : vec3<f32>) -> vec3<f32>
{
    var _S238 : f32 = max(dot(ray_0, frame_0.sun_0.xyz), 0.0f);
    var _S239 : f32 = abs(ray_0.x);
    var _S240 : vec2<f32> = ray_0.zy / vec2<f32>(max(_S239, 0.0010000000474974513f));
    var _S241 : f32 = _S240.y;
    return mix(vec3<f32>(0.012000000104308128f, 0.0099999997764825821f, 0.012000000104308128f), vec3<f32>(0.029999999329447746f, 0.035999998450279236f, 0.054999999701976776f), vec3<f32>(smoothstep(-0.30000001192092896f, 0.89999997615814209f, ray_0.y))) + vec3<f32>(0.41999998688697815f, 0.20000000298023224f, 0.079999998211860657f) * vec3<f32>(pow(_S238, 5.0f)) + vec3<f32>(9.0f, 6.0f, 3.2000000476837158f) * vec3<f32>(pow(_S238, 90.0f)) + vec3<f32>(0.15999999642372131f, 0.20999999344348907f, 0.30000001192092896f) * vec3<f32>((smoothstep(0.40000000596046448f, 0.23999999463558197f, abs(fract(_S240.x * 1.6000000238418579f + 0.5f) - 0.5f)) * smoothstep(-0.11999999731779099f, 0.0f, _S241) * smoothstep(1.2999999523162842f, 0.5f, _S241))) * vec3<f32>(step(0.0010000000474974513f, _S239));
}

struct pixelOutput_5
{
    @location(0) output_7 : vec4<f32>,
};

struct pixelInput_5
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn far_shade( _S242 : pixelInput_5, @builtin(position) clip_11 : vec4<f32>) -> pixelOutput_5
{
    var _S243 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S244 : vec4<f32> = Transform_apply_0(&(_S243), vec4<f32>(_S242.ndc_2, 0.5f, 1.0f));
    var _S245 : pixelOutput_5 = pixelOutput_5( vec4<f32>(room_0(normalize(_S244.xyz / vec3<f32>(_S244.w) - frame_0.eye_0.xyz)), 1.0f) );
    return _S245;
}
