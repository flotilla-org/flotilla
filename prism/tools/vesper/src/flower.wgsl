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

@binding(0) @group(1) var source_0 : texture_2d<f32>;

const corners_0 : array<vec2<f32>, i32(6)> = array<vec2<f32>, i32(6)>( vec2<f32>(-1.0f, -1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(-1.0f, 1.0f), vec2<f32>(1.0f, -1.0f), vec2<f32>(1.0f, 1.0f) );
fn random3_0( p_0 : f32) -> vec3<f32>
{
    var q_0 : vec3<f32> = fract(vec3<f32>(p_0) * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_1 : vec3<f32> = q_0 + vec3<f32>(dot(q_0, q_0.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_1.xxy + q_1.yzz) * q_1.zyx);
}

struct Whorl_0
{
     layer_0 : f32,
     angle_0 : f32,
     opened_0 : f32,
     seed_0 : vec3<f32>,
};

fn Whorl_x24init_0( layer_1 : f32,  angle_1 : f32,  opened_1 : f32,  seed_1 : vec3<f32>) -> Whorl_0
{
    var _S1 : Whorl_0;
    _S1.layer_0 = layer_1;
    _S1.angle_0 = angle_1;
    _S1.opened_0 = opened_1;
    _S1.seed_0 = seed_1;
    return _S1;
}

fn whorl_0( id_0 : u32) -> Whorl_0
{
    var _S2 : f32 = f32(id_0);
    if((_S2 >= 66.0f))
    {
        return Whorl_x24init_0(-1.0f, _S2 - 66.0f, 0.0f, random3_0(_S2));
    }
    var _S3 : f32 = floor(sqrt(_S2 + 6.25f) - 2.5f);
    var _S4 : vec3<f32> = random3_0(_S2 + 19.0f);
    var _S5 : f32 = (_S2 - _S3 * (_S3 + 5.0f) + 0.11999999731779099f * _S4.x) * 3.1415927410125732f / (3.0f + _S3) + _S3 * 2.4000000953674316f;
    var _S6 : f32 = 0.34999999403953552f + 1.2000000476837158f * _S3 + 1.1499999761581421f * _S4.y + 0.36000001430511475f * cos(_S5);
    return Whorl_x24init_0(_S3 / 5.0f, _S5, smoothstep(_S6, _S6 + 4.3000001907348633f, frame_0.motion_0.x), _S4);
}

fn uv_0( v_0 : u32) -> vec2<f32>
{
    return vec2<f32>(f32(v_0 % u32(25)) / 12.0f - 1.0f, f32(v_0 / u32(25)) / 48.0f);
}

fn radial_0( a_0 : f32) -> vec3<f32>
{
    return vec3<f32>(cos(a_0), 0.0f, sin(a_0));
}

fn blade_0( w_1 : Whorl_0,  x_1 : f32,  u_0 : f32) -> vec3<f32>
{
    var _S7 : f32 = frame_0.motion_0.x;
    if(((w_1.layer_0) < 0.0f))
    {
        var _S8 : vec3<f32> = vec3<f32>(0.31999999284744263f * u_0 * u_0, -9.0f * u_0 + 0.15000000596046448f, 0.34000000357627869f * sin(4.0f * u_0));
        if((w_1.angle_0) == 0.0f)
        {
            return _S8 + radial_0(x_1 * 3.1415927410125732f) * vec3<f32>((0.11500000208616257f + 0.34000000357627869f * exp(- u_0 * 35.0f)));
        }
        var _S9 : vec3<f32> = radial_0(w_1.angle_0 * 2.4000000953674316f + 0.44999998807907104f * u_0);
        var _S10 : f32 = 0.76999998092651367f * sin(3.1415927410125732f * u_0);
        return _S9 * vec3<f32>((0.070000000298023224f + u_0 * 4.1999998092651367f)) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((- w_1.angle_0 * 0.95999997854232788f + 1.5499999523162842f * sin(u_0 * 3.2999999523162842f) + _S10 * x_1 * x_1 * 0.37000000476837158f)) + cross(_S9, vec3<f32>(0.0f, 1.0f, 0.0f)) * vec3<f32>(_S10) * vec3<f32>(x_1) + vec3<f32>(0.0f, 0.0f, 0.34000000357627869f * sin(w_1.angle_0 * 0.43000000715255737f));
    }
    var _S11 : f32 = w_1.seed_0.x * 6.2800002098083496f;
    var _S12 : f32 = 1.0f - w_1.opened_0;
    var _S13 : vec3<f32> = radial_0(w_1.angle_0 + 0.38999998569488525f * u_0 * _S12 + 0.20999999344348907f * sin(_S11 + u_0 * 3.0f) * u_0);
    var _S14 : vec2<f32> = mix(vec2<f32>((0.36000001430511475f + 0.93000000715255737f * sin(u_0 * 3.1415927410125732f)) * (1.0f - 0.5899999737739563f * w_1.layer_0) - 0.34000000357627869f * u_0, 3.5499999523162842f * u_0 * (1.0f - 0.31999999284744263f * w_1.layer_0)), vec2<f32>(0.36000001430511475f + u_0 * (4.119999885559082f - 2.2999999523162842f * w_1.layer_0), u_0 * (-0.31999999284744263f + 1.690000057220459f * w_1.layer_0 + 0.28999999165534973f * (w_1.seed_0.y - 0.5f) + 1.0399999618530273f * sin(3.1415927410125732f * u_0) + 0.52999997138977051f * u_0 * u_0 * u_0) + 0.62000000476837158f * w_1.layer_0 * u_0), vec2<f32>(w_1.opened_0)) * vec2<f32>((1.0f + 0.15000000596046448f * (w_1.seed_0.z - 0.5f)));
    var _S15 : f32 = pow(max(9.9999997473787516e-06f, sin(3.1415927410125732f * pow(max(9.9999997473787516e-06f, u_0), 1.1399999856948853f))), 0.68999999761581421f);
    var _S16 : f32 = _S15 * (1.1000000238418579f - 0.76999998092651367f * w_1.layer_0) * (0.68000000715255737f + 0.56999999284744263f * w_1.opened_0);
    var _S17 : f32 = _S16 * x_1 * x_1 * (0.34000000357627869f + 0.18999999761581421f * cos(u_0 * 6.0f + _S11) + 0.064999997615814209f * (sin(31.0f * u_0 + _S11 + 4.0f * x_1) + 0.34999999403953552f * sin(71.0f * u_0 - 5.0f * x_1)));
    return _S13 * vec3<f32>((_S14.x - _S12 * _S17)) + cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S13) * vec3<f32>((x_1 * _S16)) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((_S14.y + 0.46000000834465027f * w_1.layer_0 + w_1.opened_0 * (_S17 + 0.054999999701976776f * sin(2.4000000953674316f * _S7 + _S11 + 5.0f * u_0) * u_0 * u_0 + 0.0080000003799796104f * cos(x_1 * 24.0f) * _S15 + 0.2199999988079071f * x_1 * _S15 * sin(_S11 + 4.0f * u_0))));
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_1 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_1.x) + (*this_0).y_0 * vec4<f32>(p_1.y) + (*this_0).z_0 * vec4<f32>(p_1.z) + (*this_0).w_0 * vec4<f32>(p_1.w);
}

struct Surface_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) p_2 : vec3<f32>,
    @location(1) n_0 : vec3<f32>,
    @location(2) data_0 : vec4<f32>,
};

fn Surface_x24init_0( clip_1 : vec4<f32>,  p_3 : vec3<f32>,  n_1 : vec3<f32>,  data_1 : vec4<f32>) -> Surface_0
{
    var _S18 : Surface_0;
    _S18.clip_0 = clip_1;
    _S18.p_2 = p_3;
    _S18.n_0 = n_1;
    _S18.data_0 = data_1;
    return _S18;
}

@vertex
fn leaf(@builtin(vertex_index) v_1 : u32, @builtin(instance_index) i_0 : u32) -> Surface_0
{
    var _S19 : Whorl_0 = whorl_0(i_0);
    var _S20 : vec2<f32> = uv_0(v_1);
    var _S21 : f32 = _S20.x;
    var _S22 : f32 = _S20.y;
    var _S23 : vec3<f32> = blade_0(_S19, _S21, _S22);
    var _S24 : vec3<f32> = normalize(cross(blade_0(_S19, _S21 + 0.0010000000474974513f, _S22) - blade_0(_S19, _S21 - 0.0010000000474974513f, _S22), blade_0(_S19, _S21, min(1.0f, _S22 + 0.0010000000474974513f)) - blade_0(_S19, _S21, max(0.0f, _S22 - 0.0010000000474974513f))) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>(1.00000001335143196e-10f));
    var _S25 : Transform_std140_0 = frame_0.camera_0;
    var _S26 : vec4<f32> = Transform_apply_0(&(_S25), vec4<f32>(_S23, 1.0f));
    return Surface_x24init_0(_S26, _S23, _S24, vec4<f32>(_S20, _S19.layer_0, _S19.seed_0.x));
}

struct vertexOutput_0
{
    @builtin(position) output_0 : vec4<f32>,
};

@vertex
fn leafSun(@builtin(vertex_index) v_2 : u32, @builtin(instance_index) i_1 : u32) -> vertexOutput_0
{
    var _S27 : vec2<f32> = uv_0(v_2);
    var _S28 : Transform_std140_0 = frame_0.light_0;
    var _S29 : vec4<f32> = Transform_apply_0(&(_S28), vec4<f32>(blade_0(whorl_0(i_1), _S27.x, _S27.y), 1.0f));
    var _S30 : vertexOutput_0 = vertexOutput_0( _S29 );
    return _S30;
}

fn filament_0( i_2 : f32,  u_1 : f32) -> vec3<f32>
{
    var _S31 : f32 = sqrt((i_2 + 0.5f) / 377.0f);
    var _S32 : f32 = i_2 * 2.3999631404876709f;
    var _S33 : vec3<f32> = random3_0(i_2 + 5.0f);
    var _S34 : f32 = frame_0.motion_0.x;
    var _S35 : f32 = smoothstep(8.0f + 2.0f * (1.0f - _S31), 12.0f + _S33.y * 2.0f, _S34);
    var _S36 : f32 = sin(_S34 * 3.2000000476837158f - _S31 * 7.0f + _S32 + 0.60000002384185791f * _S33.x);
    var _S37 : f32 = 0.12999999523162842f * _S36;
    return radial_0(_S32 + u_1 * (0.44999998807907104f + 0.14000000059604645f * _S35 * _S36)) * vec3<f32>((_S31 * (0.43000000715255737f + u_1 * u_1 * (0.11999999731779099f + _S35 * (0.4699999988079071f + _S37))))) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((0.44999998807907104f + u_1 * (0.6600000262260437f + 0.28999999165534973f * _S31 * _S31 + 0.20000000298023224f * _S33.z + _S35 * (0.82999998331069946f - 0.64999997615814209f * _S31 + _S37))));
}

fn stamen_0( v_3 : u32,  i_3 : u32,  cast_0 : bool) -> Surface_0
{
    var _S38 : f32 = f32(v_3 / u32(8));
    var _S39 : f32 = f32(v_3 % u32(8)) * 2.0f * 3.1415927410125732f / 7.0f;
    var _S40 : f32 = min(1.0f, _S38 / 16.0f);
    var _S41 : f32 = max(0.0f, _S38 - 16.0f) * 3.1415927410125732f / 6.0f;
    var _S42 : f32 = f32(i_3);
    var _S43 : vec3<f32> = filament_0(_S42, _S40);
    var _S44 : vec3<f32> = normalize(_S43 - filament_0(_S42, _S40 - 0.0099999997764825821f));
    var _S45 : vec3<f32> = normalize(cross(_S44, vec3<f32>(1.0f, 0.0f, 0.0f)));
    var _S46 : vec3<f32> = _S45 * vec3<f32>(cos(_S39)) + cross(_S44, _S45) * vec3<f32>(sin(_S39));
    var _S47 : f32 = cos(_S41);
    var _S48 : vec3<f32> = _S43 + vec3<f32>((0.010999999940395355f + 0.034000001847743988f * sin(_S41))) * _S46 + _S44 * vec3<f32>(0.070000000298023224f) * vec3<f32>((1.0f - _S47));
    var _S49 : vec3<f32> = normalize(_S46 - _S44 * vec3<f32>(0.60000002384185791f) * vec3<f32>(_S47) * vec3<f32>(step(16.0f, _S38)));
    var _S50 : vec4<f32>;
    if(cast_0)
    {
        var _S51 : Transform_std140_0 = frame_0.light_0;
        var _S52 : vec4<f32> = Transform_apply_0(&(_S51), vec4<f32>(_S48, 1.0f));
        _S50 = _S52;
    }
    else
    {
        var _S53 : Transform_std140_0 = frame_0.camera_0;
        var _S54 : vec4<f32> = Transform_apply_0(&(_S53), vec4<f32>(_S48, 1.0f));
        _S50 = _S54;
    }
    return Surface_x24init_0(_S50, _S48, _S49, vec4<f32>(_S40, _S41, 2.0f, random3_0(_S42).x));
}

@vertex
fn pin(@builtin(vertex_index) v_4 : u32, @builtin(instance_index) i_4 : u32) -> Surface_0
{
    return stamen_0(v_4, i_4, false);
}

struct vertexOutput_1
{
    @builtin(position) output_1 : vec4<f32>,
};

@vertex
fn pinSun(@builtin(vertex_index) v_5 : u32, @builtin(instance_index) i_5 : u32) -> vertexOutput_1
{
    var _S55 : vertexOutput_1 = vertexOutput_1( stamen_0(v_5, i_5, true).clip_0 );
    return _S55;
}

fn visibility_0( p_4 : vec3<f32>,  n_2 : vec3<f32>) -> f32
{
    var _S56 : Transform_std140_0 = frame_0.light_0;
    var _S57 : vec4<f32> = Transform_apply_0(&(_S56), vec4<f32>(p_4 + vec3<f32>(0.018999999389052391f) * n_2, 1.0f));
    var _S58 : vec2<f32> = _S57.xy;
    var _S59 : vec2<f32> = _S58 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S60 : bool;
    if((any((((abs(_S58)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S60 = true;
    }
    else
    {
        _S60 = ((_S57.z) <= 0.0f);
    }
    if(_S60)
    {
        _S60 = true;
    }
    else
    {
        _S60 = ((_S57.z) >= 1.0f);
    }
    if(_S60)
    {
        return 1.0f;
    }
    var _S61 : f32 = _S57.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S59), (_S61), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn hash_0( p_5 : vec2<f32>) -> f32
{
    var q_2 : vec3<f32> = fract(p_5.xyx * vec3<f32>(0.1031000018119812f, 0.10300000011920929f, 0.097300000488758087f));
    var q_3 : vec3<f32> = q_2 + vec3<f32>(dot(q_2, q_2.yzx + vec3<f32>(33.330001831054688f)));
    return fract((q_3.x + q_3.y) * q_3.z);
}

struct pixelOutput_0
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) p_6 : vec3<f32>,
    @location(1) n_3 : vec3<f32>,
    @location(2) data_2 : vec4<f32>,
};

@fragment
fn shade( _S62 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S63 : f32 = _S62.data_2.x;
    var _S64 : f32 = _S62.data_2.y;
    var _S65 : f32 = _S62.data_2.z;
    var _S66 : f32 = _S62.data_2.w;
    var _S67 : vec3<f32> = normalize(frame_0.eye_0.xyz - _S62.p_6);
    var _S68 : vec3<f32> = frame_0.sun_0.xyz;
    var _S69 : vec3<f32> = normalize(_S62.n_3);
    var c_0 : vec3<f32>;
    if(((dot(_S69, _S67)) < 0.0f))
    {
        c_0 = - _S69;
    }
    else
    {
        c_0 = _S69;
    }
    var _S70 : vec3<f32>;
    if(((dot(_S69, _S68)) < 0.0f))
    {
        _S70 = - _S69;
    }
    else
    {
        _S70 = _S69;
    }
    var _S71 : f32 = visibility_0(_S62.p_6, _S70);
    var _S72 : f32 = dot(c_0, _S68);
    var _S73 : f32 = pow(1.0f - saturate(dot(c_0, _S67)), 3.0f);
    var _S74 : f32 = pow(saturate(dot(c_0, normalize(_S67 + _S68))), 36.0f);
    if((_S65 > 1.5f))
    {
        var _S75 : vec3<f32> = vec3<f32>(1.0f, 0.2199999988079071f + 0.38999998569488525f * _S66, 0.043999999761581421f);
        c_0 = mix(vec3<f32>(0.18000000715255737f, 0.014000000432133675f, 0.029999999329447746f), _S75, vec3<f32>((_S63 * _S63))) * vec3<f32>((0.28999999165534973f + _S71 * 1.4500000476837158f * abs(_S72))) + vec3<f32>(step(0.10000000149011612f, _S64)) * _S75 * vec3<f32>((0.36000001430511475f + 2.0f * _S66 + _S71 * 2.0f)) * vec3<f32>((0.63999998569488525f + 0.36000001430511475f * sin(_S64))) + vec3<f32>((_S71 * _S74));
    }
    else
    {
        var _S76 : f32 = _S63 * (1.0f - 0.14000000059604645f * cos(5.0f * _S64)) + 0.023000000044703484f * sin(7.0f * _S64 + _S66 * 5.0f + 3.0f * _S63);
        var _S77 : f32 = pow(0.5f + 0.5f * cos(63.0f * _S76), 10.0f) + 0.44999998807907104f * pow(0.5f + 0.5f * cos(211.0f * _S76), 6.0f);
        var _S78 : f32 = abs(_S63);
        var _S79 : vec2<f32> = vec2<f32>(_S76 * 12.0f, _S64 * 34.0f);
        var _S80 : vec3<f32> = mix(vec3<f32>(0.008999999612569809f, 0.14499999582767487f, 0.13199999928474426f) * vec3<f32>((0.55000001192092896f + _S64)), mix(mix(vec3<f32>(0.23000000417232513f, 0.0020000000949949026f, 0.041999999433755875f), vec3<f32>(1.2100000381469727f, 0.037999998778104782f, 0.068000003695487976f), vec3<f32>(_S64)), vec3<f32>(1.6499999761581421f, 0.5f, 0.23999999463558197f), vec3<f32>(smoothstep(0.72000002861022949f, 1.2200000286102295f, _S64 + 0.17000000178813934f * _S65))), vec3<f32>(smoothstep(0.039999999105930328f, 0.33000001311302185f, _S65 + 0.14000000059604645f * _S66))) * vec3<f32>((0.85000002384185791f + 0.15000000596046448f * sin(327.0f * _S76 + sin(71.0f * _S76)) + 0.2199999988079071f * _S77 + 0.37999999523162842f * exp(- _S78 * 48.0f) + 0.18999999761581421f * pow(0.5f + 0.5f * cos(80.0f * (_S64 - 0.49000000953674316f * abs(_S76) + 0.17000000178813934f * _S76 * _S76)), 12.0f))) * vec3<f32>((1.0f - 0.9100000262260437f * ((1.0f - smoothstep(0.045000001788139343f, 0.27000001072883606f, length(fract(_S79) - vec2<f32>(0.5f)))) * step(0.61000001430511475f, hash_0(floor(_S79) + vec2<f32>(_S66))) * smoothstep(0.2800000011920929f, 0.55000001192092896f, _S64) * (1.0f - smoothstep(0.57999998331069946f, 0.86000001430511475f, _S64)) * step(0.30000001192092896f, _S65))));
        c_0 = _S80 * vec3<f32>((0.064999997615814209f + 0.10000000149011612f * _S64 + 0.15000000596046448f * max(0.0f, c_0.y) + _S71 * (0.079999998211860657f + 1.2300000190734863f * abs(_S72)))) + _S80 * vec3<f32>(2.0f, 0.5899999737739563f, 0.15999999642372131f) * vec3<f32>(exp(-1.6499999761581421f * length(_S62.p_6 - vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>(1.4800000190734863f)))) + vec3<f32>(0.2800000011920929f, 0.57999998331069946f, 0.74000000953674316f) * vec3<f32>((0.17000000178813934f * _S73 + _S71 * _S74 * 0.60000002384185791f)) + vec3<f32>((smoothstep(0.92000001668930054f, 1.0f, _S78) + 0.80000001192092896f * smoothstep(0.93999999761581421f, 1.0f, _S64) + 0.10999999940395355f * _S77)) * mix(vec3<f32>(0.090000003576278687f, 0.55000001192092896f, 0.37999999523162842f), vec3<f32>(1.0f, 0.46000000834465027f, 0.15000000596046448f), vec3<f32>(step(0.10000000149011612f, _S65))) * vec3<f32>((0.31999999284744263f + _S71 * 0.87999999523162842f));
    }
    var _S81 : pixelOutput_0 = pixelOutput_0( vec4<f32>(c_0, clip_2.w) );
    return _S81;
}

struct Screen_0
{
    @builtin(position) clip_3 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
};

fn Screen_x24init_0( clip_4 : vec4<f32>,  ndc_1 : vec2<f32>) -> Screen_0
{
    var _S82 : Screen_0;
    _S82.clip_3 = clip_4;
    _S82.ndc_0 = ndc_1;
    return _S82;
}

@vertex
fn cover(@builtin(vertex_index) v_6 : u32) -> Screen_0
{
    var _S83 : vec2<f32> = vec2<f32>(f32((((v_6 << (u32(1)))) & (u32(2)))), f32((v_6 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Screen_x24init_0(vec4<f32>(_S83, 0.99999988079071045f, 1.0f), _S83);
}

struct pixelOutput_1
{
    @location(0) output_3 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn night( _S84 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_1
{
    var _S85 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S86 : vec4<f32> = Transform_apply_0(&(_S85), vec4<f32>(_S84.ndc_2, 0.5f, 1.0f));
    var _S87 : vec3<f32> = normalize(_S86.xyz / vec3<f32>(_S86.w) - frame_0.eye_0.xyz);
    var _S88 : f32 = _S87.y;
    var _S89 : vec2<f32> = _S87.xz / vec2<f32>((1.25f - _S88));
    var _S90 : vec3<f32> = vec3<f32>(0.0010000000474974513f, 0.004999999888241291f, 0.012000000104308128f) + vec3<f32>(0.008999999612569809f, 0.075999997556209564f, 0.098999999463558197f) * vec3<f32>(smoothstep(-1.0f, 0.44999998807907104f, _S88));
    var i_6 : i32 = i32(0);
    var c_1 : vec3<f32> = _S90;
    loop
    {
        if((i_6 < i32(4)))
        {
        }
        else
        {
            break;
        }
        var _S91 : f32 = f32(i_6);
        var _S92 : vec2<f32> = _S89 * vec2<f32>((4.0f + _S91 * 5.0f)) + vec2<f32>((_S91 * 33.0f));
        var _S93 : vec2<f32> = floor(_S92);
        var c_2 : vec3<f32> = c_1 + vec3<f32>(0.012000000104308128f, 0.083999998867511749f, 0.082000002264976501f) * vec3<f32>(pow(hash_0(_S93 + vec2<f32>(73.0f)), 8.0f)) * vec3<f32>((1.0f - smoothstep(0.079999998211860657f, 0.33000001311302185f, length(fract(_S92) - vec2<f32>(0.20000000298023224f) - vec2<f32>(0.60000002384185791f) * vec2<f32>(hash_0(_S93), hash_0(_S93 + vec2<f32>(31.0f)))))));
        i_6 = i_6 + i32(1);
        c_1 = c_2;
    }
    var _S94 : pixelOutput_1 = pixelOutput_1( vec4<f32>(c_1 + vec3<f32>(0.004999999888241291f, 0.064999997615814209f, 0.093000002205371857f) * vec3<f32>(pow(saturate(dot(_S87, normalize(vec3<f32>(-1.0f, -0.63999998569488525f, 0.23000000417232513f)))), 8.0f)), 0.0f) );
    return _S94;
}

fn flight_0( t_0 : f32) -> vec3<f32>
{
    var _S95 : f32 = smoothstep(16.0f, 24.0f, t_0);
    return vec3<f32>(-0.2199999988079071f - 5.0f * _S95, 3.8499999046325684f + 1.5f * _S95 + 0.15000000596046448f * sin(t_0 * 3.0f), 0.41999998688697815f * sin(t_0 * 1.5299999713897705f));
}

fn moth_0( r_0 : vec3<f32>,  s_0 : vec3<f32>,  t_1 : f32,  colour_0 : ptr<function, vec3<f32>>,  size_0 : ptr<function, f32>) -> vec3<f32>
{
    var _S96 : f32;
    if(((r_0.x) < 0.5f))
    {
        _S96 = -1.0f;
    }
    else
    {
        _S96 = 1.0f;
    }
    var _S97 : bool = ((s_0.z) < 0.57999998331069946f);
    var _S98 : f32 = sqrt(s_0.y);
    var _S99 : f32 = r_0.z * 2.0f - 1.0f;
    var _S100 : f32 = pow(sin(3.1415927410125732f * _S98), 0.62000000476837158f);
    var along_0 : f32;
    if(_S97)
    {
        along_0 = 2.2799999713897705f;
    }
    else
    {
        along_0 = 1.4800000190734863f;
    }
    var _S101 : f32 = _S98 * along_0;
    if(_S97)
    {
        along_0 = 0.18999999761581421f + _S98 * 1.3799999952316284f + _S99 * _S100 * 0.73000001907348633f;
    }
    else
    {
        along_0 = -0.079999998211860657f - _S98 * 0.63999998569488525f + _S99 * _S100 * 0.77999997138977051f;
    }
    if(!_S97)
    {
        var _S102 : f32 = _S98 - 0.79000002145767212f;
        along_0 = along_0 - 1.0700000524520874f * exp(-115.0f * _S102 * _S102) * pow(saturate(- _S99), 3.0f);
    }
    var _S103 : f32 = length(vec2<f32>(_S98 - 0.73000001907348633f, _S99 * 0.23999999463558197f + 0.029999999329447746f));
    var _S104 : f32 = cos(23.0f * _S98 + _S99 * _S99 * 2.0f);
    var _S105 : f32 = pow(0.5f + 0.5f * cos(_S99 * 23.0f + 3.0f * _S98), 8.0f);
    var _S106 : f32 = step(0.93000000715255737f, abs(_S99)) + step(0.95499998331069946f, _S98);
    (*colour_0) = mix(vec3<f32>(0.028000000864267349f, 0.51999998092651367f, 0.63999998569488525f), vec3<f32>(0.25f, 3.0f, 2.7000000476837158f), vec3<f32>(s_0.x));
    (*size_0) = 0.56000000238418579f + _S105 * 0.40999999642372131f + 0.20999999344348907f * _S104;
    var _S107 : bool;
    if((_S104 > 0.86000001430511475f))
    {
        _S107 = true;
    }
    else
    {
        _S107 = (_S106 > 0.0f);
    }
    if(_S107)
    {
        (*colour_0) = vec3<f32>(3.7999999523162842f, 1.4800000190734863f, 0.2199999988079071f);
        (*size_0) = 0.85000002384185791f;
    }
    var span_0 : f32;
    if((_S103 < 0.11400000005960464f))
    {
        if((_S103 < 0.072999998927116394f))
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
    if((_S103 < 0.030999999493360519f))
    {
        (*size_0) = 1.0f;
        (*colour_0) = vec3<f32>(0.5f, 4.0f, 4.0f);
    }
    var _S108 : f32 = r_0.y;
    if((_S108 < 0.079999998211860657f))
    {
        var _S109 : f32 = 0.061999998986721039f * _S99 * sin(_S98 * 3.1415927410125732f);
        var _S110 : f32 = 1.4299999475479126f * _S98 - 0.86000001430511475f;
        if((_S108 < 0.02199999988079071f))
        {
            var _S111 : f32 = 0.49000000953674316f + 0.77999997138977051f * _S98;
            span_0 = 0.41999998688697815f * _S98 * _S98;
            along_0 = _S111;
        }
        else
        {
            span_0 = _S109;
            along_0 = _S110;
        }
        (*colour_0) = vec3<f32>(4.0f, 2.2999999523162842f, 0.75999999046325684f);
        (*size_0) = 0.85000002384185791f;
    }
    else
    {
        span_0 = _S101;
    }
    var _S112 : vec3<f32> = radial_0(0.23000000417232513f * sin(t_1 * 1.5399999618530273f));
    var _S113 : f32 = 0.37000000476837158f + 0.55000001192092896f * sin(t_1 * 5.5999999046325684f - 2.5999999046325684f * smoothstep(21.0f, 24.0f, t_1) - 0.64999997615814209f * _S98 + 0.36000001430511475f * along_0) + _S96 * (0.15999999642372131f * sin(t_1 * 1.8999999761581421f));
    return flight_0(t_1) - _S112 * vec3<f32>(along_0) + cross(vec3<f32>(0.0f, 1.0f, 0.0f), _S112) * vec3<f32>((_S96 * span_0 * cos(_S113))) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((span_0 * sin(_S113) + 0.2199999988079071f * along_0 + 0.05000000074505806f * _S108));
}

struct Dust_0
{
    @builtin(position) clip_6 : vec4<f32>,
    @location(0) uv_1 : vec2<f32>,
    @location(1) tint_0 : vec4<f32>,
};

fn Dust_x24init_0( clip_7 : vec4<f32>,  uv_2 : vec2<f32>,  tint_1 : vec4<f32>) -> Dust_0
{
    var _S114 : Dust_0;
    _S114.clip_6 = clip_7;
    _S114.uv_1 = uv_2;
    _S114.tint_0 = tint_1;
    return _S114;
}

@vertex
fn grain(@builtin(vertex_index) v_7 : u32, @builtin(instance_index) i_7 : u32) -> Dust_0
{
    var _S115 : f32 = f32(i_7);
    var _S116 : vec3<f32> = random3_0(_S115 + 82.0f);
    var _S117 : vec3<f32> = random3_0(_S115 + 4371.0f);
    var _S118 : f32 = frame_0.motion_0.x;
    var _S119 : f32 = _S116.x;
    var _S120 : f32 = max(0.0f, _S118 - 11.800000190734863f - _S119 * 3.0f);
    var _S121 : f32 = 6.2800002098083496f * _S116.y;
    var _S122 : f32 = _S117.z;
    var p_7 : vec3<f32> = filament_0(f32(i_7 % u32(377)), 1.0f) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>(0.12999999523162842f) + vec3<f32>(_S120) * (radial_0(_S121 + _S120 * 0.37000000476837158f) * vec3<f32>((0.34000000357627869f + _S122 * 0.77999997138977051f)) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((0.17000000178813934f + 0.62999999523162842f * _S117.x)));
    var _S123 : f32 = smoothstep(0.0f, 0.43000000715255737f, _S120) * (1.0f - smoothstep(3.0f, 7.0f, _S120));
    var p_8 : vec3<f32>;
    var strength_0 : f32;
    if((i_7 < u32(1300)))
    {
        var _S124 : f32 = 0.10999999940395355f + 0.079999998211860657f * sin(_S121 + _S118);
        p_8 = (_S116 - vec3<f32>(0.5f)) * vec3<f32>(17.0f) + vec3<f32>(0.38999998569488525f) * radial_0(_S121 + _S118 * 0.4699999988079071f) + vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>(0.11999999731779099f) * vec3<f32>(_S118);
        strength_0 = _S124;
    }
    else
    {
        p_8 = p_7;
        strength_0 = _S123;
    }
    var _S125 : f32 = _S117.y;
    var colour_1 : vec3<f32> = vec3<f32>(6.0f, 2.7999999523162842f, 0.47999998927116394f) * vec3<f32>((0.5f + _S125));
    var size_1 : f32 = 0.010999999940395355f + 0.027000000700354576f * _S125 * _S125;
    var colour_2 : vec3<f32>;
    var size_2 : f32;
    if((i_7 >= u32(3200)))
    {
        var _S126 : f32 = smoothstep(13.800000190734863f + 0.89999997615814209f * _S122, 16.899999618530273f + 0.80000001192092896f * _S119, _S118);
        var tint_2 : vec3<f32>;
        var scale_0 : f32;
        var _S127 : vec3<f32> = moth_0(_S117, _S116, _S118, &(tint_2), &(scale_0));
        var _S128 : vec3<f32> = vec3<f32>(_S126);
        var p_9 : vec3<f32> = mix(p_8, _S127, _S128);
        var strength_1 : f32 = mix(0.31000000238418579f * strength_0, 0.88999998569488525f, _S126);
        var _S129 : vec3<f32> = mix(colour_1, tint_2, _S128);
        var _S130 : f32 = mix(size_1, 0.061999998986721039f * scale_0, _S126);
        if((i_7 > u32(14900)))
        {
            var _S131 : f32 = max(_S118 - 16.899999618530273f - 4.8000001907348633f * _S116.z, 0.0f);
            var _S132 : f32 = min(_S131, 2.4000000953674316f);
            var _S133 : vec3<f32> = moth_0(_S117, _S116, _S118 - _S132, &(tint_2), &(scale_0));
            var _S134 : vec3<f32> = vec3<f32>(0.63999998569488525f);
            var strength_2 : f32 = strength_1 * (1.0f - smoothstep(0.10000000149011612f, 2.4000000953674316f, _S131));
            p_8 = mix(p_9, _S133 + vec3<f32>(_S132) * (radial_0(_S121 + _S132) * _S134 - vec3<f32>(0.0f, 1.0f, 0.0f) * _S134), _S128);
            strength_0 = strength_2;
        }
        else
        {
            p_8 = p_9;
            strength_0 = strength_1;
        }
        size_2 = _S130;
        colour_2 = _S129;
    }
    else
    {
        size_2 = size_1;
        colour_2 = colour_1;
    }
    var _S135 : Transform_std140_0 = frame_0.camera_0;
    var _S136 : vec4<f32> = Transform_apply_0(&(_S135), vec4<f32>(p_8, 1.0f));
    var q_4 : vec4<f32> = _S136;
    var _S137 : vec2<f32> = _S136.xy + corners_0[v_7] * vec2<f32>(frame_0.motion_0.z / frame_0.motion_0.w, 1.0f) * vec2<f32>((size_2 * sqrt(strength_0)));
    q_4.x = _S137.x;
    q_4.y = _S137.y;
    return Dust_x24init_0(q_4, corners_0[v_7], vec4<f32>(colour_2, strength_0));
}

struct pixelOutput_2
{
    @location(0) output_4 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) uv_3 : vec2<f32>,
    @location(1) tint_3 : vec4<f32>,
};

@fragment
fn glow( _S138 : pixelInput_2, @builtin(position) clip_8 : vec4<f32>) -> pixelOutput_2
{
    var _S139 : vec2<f32> = _S138.uv_3;
    var _S140 : f32 = exp(-3.9000000953674316f * dot(_S139, _S139)) * _S138.tint_3.w;
    var _S141 : pixelOutput_2 = pixelOutput_2( vec4<f32>(_S138.tint_3.xyz * vec3<f32>(_S140), _S140) );
    return _S141;
}

fn focusRadius_0( reciprocal_0 : f32,  t_2 : f32) -> f32
{
    return min(1.0f, abs(reciprocal_0 - 1.0f / max(0.20000000298023224f, length(frame_0.eye_0.xyz - vec3<f32>(0.0f, 1.0f, 0.0f) * vec3<f32>((1.5499999523162842f + 0.25f * smoothstep(6.0f, 12.0f, t_2)))) - 0.95999997854232788f * (1.0f - smoothstep(2.0f, 8.0f, t_2)))) * 19.0f) * 0.004999999888241291f * (1.0f - smoothstep(14.0f, 17.0f, t_2));
}

struct pixelOutput_3
{
    @location(0) output_5 : vec4<f32>,
};

struct pixelInput_3
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn focus( _S142 : pixelInput_3, @builtin(position) clip_9 : vec4<f32>) -> pixelOutput_3
{
    var _S143 : vec2<i32> = vec2<i32>(clip_9.xy);
    var _S144 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S143), u32(0)));
    var _S145 : vec4<f32> = (textureLoad((source_0), ((_S144)).xy, ((_S144)).z));
    var _S146 : f32 = frame_0.motion_0.x;
    var _S147 : f32 = _S145.w;
    var _S148 : f32 = focusRadius_0(_S147, _S146) / frame_0.motion_0.w;
    if((_S146 >= 17.0f))
    {
        var _S149 : pixelOutput_3 = pixelOutput_3( vec4<f32>(_S145.xyz, 1.0f) );
        return _S149;
    }
    var _S150 : vec3<f32> = _S145.xyz;
    var width_0 : u32;
    var height_0 : u32;
    {var dim = textureDimensions((source_0));((width_0)) = dim.x;((height_0)) = dim.y;};
    var i_8 : i32 = i32(0);
    var sum_0 : vec3<f32> = _S150;
    var total_0 : f32 = 1.0f;
    loop
    {
        if((i_8 < i32(28)))
        {
        }
        else
        {
            break;
        }
        var _S151 : f32 = f32(i_8);
        var _S152 : f32 = _S151 * 2.3999600410461426f;
        var _S153 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(clamp(_S143 + vec2<i32>(round(vec2<f32>(cos(_S152), sin(_S152)) * vec2<f32>(_S148) * vec2<f32>(sqrt((_S151 + 0.5f) / 28.0f)))), vec2<i32>(i32(0)), vec2<i32>(i32(width_0), i32(height_0)) - vec2<i32>(i32(1)))), u32(0)));
        var _S154 : vec4<f32> = (textureLoad((source_0), ((_S153)).xy, ((_S153)).z));
        var _S155 : f32 = 1.0f - smoothstep(0.004999999888241291f, 0.035000000149011612f, abs(_S154.w - _S147));
        var sum_1 : vec3<f32> = sum_0 + _S154.xyz * vec3<f32>(_S155);
        var total_1 : f32 = total_0 + _S155;
        i_8 = i_8 + i32(1);
        sum_0 = sum_1;
        total_0 = total_1;
    }
    var _S156 : pixelOutput_3 = pixelOutput_3( vec4<f32>(sum_0 / vec3<f32>(total_0), 1.0f) );
    return _S156;
}
