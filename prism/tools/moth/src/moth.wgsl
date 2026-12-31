struct Transform_std140_0
{
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
};

struct SceneLighting_std140_0
{
    @align(16) strips_0 : u32,
    @align(4) fill_0 : u32,
    @align(8) vehicles_0 : u32,
    @align(4) sky_0 : u32,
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
    @align(16) patchControls_0 : vec4<f32>,
    @align(16) optics_0 : vec4<f32>,
    @align(16) shaft_0 : vec4<f32>,
    @align(16) crop_0 : vec4<f32>,
    @align(16) aperture_0 : vec4<f32>,
    @align(16) course_0 : vec4<f32>,
    @align(16) route_0 : array<vec4<f32>, i32(64)>,
    @align(16) lighting_0 : SceneLighting_std140_0,
    @align(16) rings_0 : array<vec4<f32>, i32(4)>,
    @align(16) centers_0 : array<vec4<f32>, i32(2)>,
    @align(16) lateral_0 : vec4<f32>,
    @align(16) livery_0 : array<vec4<f32>, i32(2)>,
    @align(16) surface_0 : array<vec4<f32>, i32(2)>,
    @align(16) detail_0 : array<vec4<f32>, i32(2)>,
    @align(16) grade_0 : vec4<f32>,
    @align(16) equipmentFinish_0 : vec4<f32>,
    @align(16) waterPlane_0 : vec4<f32>,
    @align(16) downwelling_0 : vec4<f32>,
};

@binding(0) @group(0) var<uniform> frame_0 : Frame_std140_0;
struct State_std140_0
{
    @align(16) clock_0 : vec4<f32>,
    @align(16) pen_0 : vec4<f32>,
    @align(16) bands_0 : vec4<f32>,
    @align(16) pose_0 : vec4<f32>,
    @align(16) tint_0 : vec4<f32>,
    @align(16) size_0 : vec4<f32>,
    @align(16) axisX_0 : vec4<f32>,
    @align(16) axisY_0 : vec4<f32>,
    @align(16) axisZ_0 : vec4<f32>,
    @align(16) origin_0 : vec4<f32>,
};

@binding(0) @group(1) var<uniform> state_0 : State_std140_0;
@binding(1) @group(1) var<storage, read> wax_0 : array<f32>;

struct Tile_std430_0
{
    @align(16) rect_0 : vec4<f32>,
    @align(16) data_0 : vec4<f32>,
    @align(16) life_0 : vec4<f32>,
};

@binding(2) @group(1) var<storage, read> tiles_0 : array<Tile_std430_0>;

@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

struct Screen_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) ndc_0 : vec2<f32>,
    @interpolate(flat) @location(1) mode_0 : u32,
};

fn Screen_x24init_0( clip_1 : vec4<f32>,  ndc_1 : vec2<f32>,  mode_1 : u32) -> Screen_0
{
    var _S1 : Screen_0;
    _S1.clip_0 = clip_1;
    _S1.ndc_0 = ndc_1;
    _S1.mode_0 = mode_1;
    return _S1;
}

@vertex
fn cover(@builtin(vertex_index) v_0 : u32, @builtin(instance_index) mode_2 : u32) -> Screen_0
{
    var _S2 : vec2<f32> = vec2<f32>(f32((((v_0 << (u32(1)))) & (u32(2)))), f32((v_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f);
    return Screen_x24init_0(vec4<f32>(_S2, 1.0f, 1.0f), _S2, mode_2);
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn reflectY_0( p_1 : vec3<f32>,  mode_3 : u32) -> vec3<f32>
{
    var _S3 : vec3<f32> = p_1;
    if(mode_3 == u32(1))
    {
        _S3[i32(1)] = 2.0f * frame_0.waterPlane_0.x - _S3.y;
    }
    return _S3;
}

fn guest_0() -> bool
{
    return ((state_0.origin_0.w) > 0.0f);
}

fn rotateIn_0( v_1 : vec3<f32>) -> vec3<f32>
{
    return vec3<f32>(dot(v_1, state_0.axisX_0.xyz), dot(v_1, state_0.axisY_0.xyz), dot(v_1, state_0.axisZ_0.xyz));
}

fn offset_0() -> vec3<f32>
{
    return vec3<f32>(state_0.pose_0.x, 0.0f, state_0.pose_0.y);
}

fn spin_0( p_2 : vec3<f32>,  a_0 : vec2<f32>) -> vec3<f32>
{
    var _S4 : f32 = p_2.x;
    var _S5 : f32 = a_0.x;
    var _S6 : f32 = p_2.z;
    var _S7 : f32 = a_0.y;
    return vec3<f32>(_S4 * _S5 - _S6 * _S7, p_2.y * length(a_0), _S4 * _S7 + _S6 * _S5);
}

fn toLocal_0( p_3 : vec3<f32>) -> vec3<f32>
{
    var _S8 : vec3<f32>;
    if(guest_0())
    {
        _S8 = rotateIn_0(p_3 - state_0.origin_0.xyz) / vec3<f32>(state_0.origin_0.w);
    }
    else
    {
        _S8 = p_3;
    }
    var _S9 : vec2<f32> = state_0.pose_0.zw;
    return spin_0(_S8 - offset_0(), vec2<f32>(_S9.x, - _S9.y) / vec2<f32>(dot(_S9, _S9)));
}

fn original_0( p_4 : vec2<f32>) -> f32
{
    var _S10 : vec2<f32> = clamp((p_4 / vec2<f32>(state_0.size_0.x) + vec2<f32>(8.0f, 6.0f)) * vec2<f32>(64.0f), vec2<f32>(0.0f), vec2<f32>(1022.0f, 766.0f));
    var _S11 : u32 = u32(_S10.x) + u32(1024) * u32(_S10.y);
    var _S12 : vec2<f32> = fract(_S10);
    var _S13 : f32 = _S12.x;
    return state_0.size_0.x * mix(mix(wax_0[_S11], wax_0[_S11 + u32(1)], _S13), mix(wax_0[_S11 + u32(1024)], wax_0[_S11 + u32(1025)], _S13), _S12.y);
}

fn field_0( p_5 : vec2<f32>) -> f32
{
    var _S14 : f32 = original_0(p_5);
    var _S15 : vec4<f32> = state_0.bands_0;
    var _S16 : f32 = state_0.bands_0.x;
    var _S17 : f32 = state_0.bands_0.y;
    if((_S16 + _S17) == 0.0f)
    {
        return _S14;
    }
    var _S18 : f32 = abs(p_5.x);
    var _S19 : f32 = p_5.y;
    return max(_S14 - min(0.64999997615814209f * _S16 + 0.23999999463558197f * _S17 * (0.5f + 0.5f * cos(_S18 * 2.2000000476837158f + _S19 * 1.7000000476837158f - _S15.w * 4.0f)), max(min(7.940000057220459f * state_0.size_0.x - _S18, 5.940000057220459f * state_0.size_0.x - abs(_S19)), 0.0f)), -1.0f);
}

fn bevel_0( x_1 : f32,  y_1 : f32,  r_0 : f32) -> f32
{
    var _S20 : vec2<f32> = vec2<f32>(x_1, y_1) + vec2<f32>(r_0);
    return min(max(_S20.x, _S20.y), 0.0f) + length(max(_S20, vec2<f32>(0.0f))) - r_0;
}

fn nearer_0( a_1 : vec2<f32>,  d_0 : f32,  id_0 : f32) -> vec2<f32>
{
    var _S21 : vec2<f32>;
    if((d_0 < (a_1.x)))
    {
        _S21 = vec2<f32>(d_0, id_0);
    }
    else
    {
        _S21 = a_1;
    }
    return _S21;
}

struct Tile_0
{
     rect_0 : vec4<f32>,
     data_0 : vec4<f32>,
     life_0 : vec4<f32>,
};

fn tile_0( p_6 : vec2<f32>) -> Tile_0
{
    var _S22 : vec2<u32> = vec2<u32>(clamp(floor(p_6 / vec2<f32>(0.625f)) + vec2<f32>(24.0f, 20.0f), vec2<f32>(0.0f), vec2<f32>(47.0f, 39.0f)));
    var _S23 : Tile_std430_0 = tiles_0[_S22.x + _S22.y * u32(48)];
    var _S24 : Tile_0 = Tile_0( _S23.rect_0, _S23.data_0, _S23.life_0 );
    return _S24;
}

fn box_0( p_7 : vec2<f32>,  h_0 : vec2<f32>) -> f32
{
    var _S25 : vec2<f32> = abs(p_7) - h_0;
    return length(max(_S25, vec2<f32>(0.0f))) + min(max(_S25.x, _S25.y), 0.0f);
}

fn model_0( p_8 : vec3<f32>) -> vec2<f32>
{
    var _S26 : vec2<f32> = p_8.xz;
    var _S27 : f32 = length(_S26);
    var _S28 : f32 = field_0(_S26);
    var _S29 : f32 = p_8.y;
    var hit_0 : vec2<f32> = nearer_0(nearer_0(nearer_0(nearer_0(vec2<f32>(bevel_0(_S28, abs(_S29 + 0.22400000691413879f) - 0.22400000691413879f, 0.10499999672174454f), 1.0f), bevel_0(_S27 - 1.25f, abs(_S29 + 0.15000000596046448f) - 0.31000000238418579f, 0.059999998658895493f), 2.0f), bevel_0(_S27 - 1.1469999551773071f, abs(_S29 - 0.17000000178813934f) - 0.05000000074505806f, 0.028000000864267349f), 3.0f), bevel_0(_S27 - 0.28499999642372131f, abs(_S29 - 0.23499999940395355f) - 0.035999998450279236f, 0.012000000104308128f), 2.0f), bevel_0(_S27 - 0.18199999630451202f, abs(_S29 - 0.27399998903274536f) - 0.032000001519918442f, 0.010999999940395355f), 2.0f);
    var _S30 : Tile_0 = tile_0(_S26);
    var _S31 : f32 = _S30.data_0.x;
    if(_S31 == 0.0f)
    {
        return hit_0;
    }
    var _S32 : f32 = _S30.life_0.x;
    var _S33 : vec2<f32> = (_S26 - _S30.rect_0.xy) / vec2<f32>(_S32);
    var _S34 : f32 = _S29 / _S32;
    var _S35 : vec2<f32> = _S30.rect_0.zw;
    var _S36 : f32 = _S30.data_0.y;
    var part_0 : vec2<f32> = nearer_0(vec2<f32>(10.0f, 0.0f), bevel_0(box_0(_S33, _S35 - vec2<f32>(0.098999999463558197f)) - 0.078000001609325409f, abs(_S34 - 0.024000000208616257f) - 0.045000001788139343f, 0.028999999165534973f), 4.0f);
    var part_1 : vec2<f32>;
    if((_S31 <= 2.0f))
    {
        var _S37 : bool = _S31 == 1.0f;
        if(_S37)
        {
            part_1 = _S33;
        }
        else
        {
            part_1 = _S33.yx;
        }
        var _S38 : vec2<f32>;
        if(_S37)
        {
            _S38 = _S35;
        }
        else
        {
            _S38 = _S35.yx;
        }
        var _S39 : f32 = _S38.y;
        var _S40 : f32 = (_S36 * 2.0f - 1.0f) * _S39 * 0.69999998807907104f;
        var _S41 : f32 = - max(box_0(part_1, vec2<f32>(0.028000000864267349f, _S39 * 0.70999997854232788f)) - 0.028999999165534973f - max(0.0f, _S34 - 0.054000001400709152f) * 0.44999998807907104f, 0.034000001847743988f - _S34);
        var part_2 : vec2<f32>;
        if((_S41 > (part_0.x)))
        {
            part_2 = vec2<f32>(_S41, 9.0f);
        }
        else
        {
            part_2 = part_0;
        }
        var _S42 : vec2<f32> = part_1 - vec2<f32>(0.0f, _S40);
        part_1 = nearer_0(nearer_0(part_2, bevel_0(box_0(_S42, vec2<f32>(0.020999999716877937f, 0.039000000804662704f)) - 0.0080000003799796104f, abs(_S34 - 0.068000003695487976f) - 0.043000001460313797f, 0.0060000000521540642f), 2.0f), bevel_0(box_0(_S42, vec2<f32>(_S38.x * 0.68999999761581421f, 0.10700000077486038f)) - 0.035000000149011612f, abs(_S34 - 0.17700000107288361f) - 0.090000003576278687f, 0.035999998450279236f), 5.0f);
    }
    else
    {
        if(_S31 == 3.0f)
        {
            var _S43 : f32 = length(_S33);
            var _S44 : f32 = _S35.x;
            part_1 = nearer_0(nearer_0(part_0, bevel_0(_S43 - _S44 * 0.70999997854232788f, abs(_S34 - 0.16500000655651093f) - 0.11999999731779099f, 0.032000001519918442f), 6.0f), bevel_0(_S43 - _S44 * 0.56999999284744263f, abs(_S34 - 0.28200000524520874f) - 0.029999999329447746f, 0.017999999225139618f), 7.0f);
        }
        else
        {
            part_1 = nearer_0(part_0, bevel_0(box_0(_S33, _S35 - vec2<f32>(0.18199999630451202f)) - 0.082999996840953827f, abs(_S34 - 0.11400000005960464f) - 0.090000003576278687f + 0.030999999493360519f * step(0.5f, _S36), 0.054000001400709152f), 8.0f);
        }
    }
    return nearer_0(hit_0, max(part_1.x * _S32, _S28 + 0.012000000104308128f), part_1.y);
}

fn rotateOut_0( v_2 : vec3<f32>) -> vec3<f32>
{
    return state_0.axisX_0.xyz * vec3<f32>(v_2.x) + state_0.axisY_0.xyz * vec3<f32>(v_2.y) + state_0.axisZ_0.xyz * vec3<f32>(v_2.z);
}

fn toWorld_0( p_9 : vec3<f32>) -> vec3<f32>
{
    var _S45 : vec3<f32> = spin_0(p_9, state_0.pose_0.zw) + offset_0();
    var _S46 : vec3<f32>;
    if(guest_0())
    {
        _S46 = state_0.origin_0.xyz + vec3<f32>(state_0.origin_0.w) * rotateOut_0(_S45);
    }
    else
    {
        _S46 = _S45;
    }
    return _S46;
}

fn line_0( d_1 : f32,  radius_0 : f32) -> f32
{
    return 1.0f - smoothstep(radius_0 - 0.0060000000521540642f, radius_0 + 0.0060000000521540642f, abs(d_1));
}

fn marks_0( a_2 : f32,  n_0 : f32) -> f32
{
    return abs(fract(a_2 * n_0 / 6.2831854820251465f + 0.5f) - 0.5f);
}

fn worldNormal_0( n_1 : vec3<f32>) -> vec3<f32>
{
    if(guest_0())
    {
        return normalize(rotateOut_0(spin_0(n_1, state_0.pose_0.zw)));
    }
    var _S47 : vec3<f32>;
    if(((state_0.tint_0.w) > 0.0f))
    {
        _S47 = normalize(spin_0(n_1, state_0.pose_0.zw));
    }
    else
    {
        _S47 = n_1;
    }
    return _S47;
}

fn visibility_0( p_10 : vec3<f32>,  n_2 : vec3<f32>) -> f32
{
    var _S48 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S49 : f32 = dot(n_2, frame_0.sun_0.xyz);
    var _S50 : bool;
    if(_S48)
    {
        _S50 = (_S49 < 0.0f);
    }
    else
    {
        _S50 = false;
    }
    var _S51 : vec3<f32>;
    if(_S50)
    {
        _S51 = - n_2;
    }
    else
    {
        _S51 = n_2;
    }
    var _S52 : Transform_std140_0 = frame_0.light_0;
    var _S53 : vec4<f32> = Transform_apply_0(&(_S52), vec4<f32>(p_10 + vec3<f32>(0.018999999389052391f) * _S51, 1.0f));
    var _S54 : vec2<f32> = _S53.xy;
    var _S55 : vec2<f32> = _S54 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S54)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S50 = true;
    }
    else
    {
        _S50 = ((_S53.z) <= 0.0f);
    }
    if(_S50)
    {
        _S50 = true;
    }
    else
    {
        _S50 = ((_S53.z) >= 1.0f);
    }
    if(_S50)
    {
        return 1.0f;
    }
    var _S56 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S48)
    {
        var _S57 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S58 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S51, _S57), - dot(_S51, _S58)) / vec2<f32>(dot(_S57, _S57), dot(_S58, _S58)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S49))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S56;
    }
    var _S59 : f32 = _S53.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S55), (_S59 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

fn paint_0( p_11 : vec3<f32>,  id_1 : f32,  detail_1 : f32) -> vec3<f32>
{
    var _S60 : vec2<f32> = p_11.xz;
    var _S61 : Tile_0 = tile_0(_S60);
    var _S62 : vec2<f32> = (_S60 - _S61.rect_0.xy) / vec2<f32>(max(_S61.life_0.x, 0.0010000000474974513f));
    var _S63 : vec2<f32> = _S61.rect_0.zw;
    var _S64 : f32 = _S61.data_0.x;
    var _S65 : f32 = _S61.data_0.y;
    var _S66 : f32 = _S61.data_0.z;
    var _S67 : vec3<f32> = mix(vec3<f32>(0.019999999552965164f, 2.7000000476837158f, 1.6000000238418579f), vec3<f32>(4.0f, 0.37999999523162842f, 0.02500000037252903f), vec3<f32>(state_0.clock_0.z));
    var c_0 : vec3<f32>;
    if(((state_0.tint_0.w) > 0.0f))
    {
        c_0 = state_0.tint_0.xyz;
    }
    else
    {
        c_0 = vec3<f32>(0.0040000001899898052f, 0.085000000894069672f, 0.1080000028014183f);
    }
    var _S68 : vec3<f32>;
    if((_S66 < 0.2800000011920929f))
    {
        _S68 = vec3<f32>(0.98000001907348633f, 0.10899999737739563f, 0.037000000476837158f);
    }
    else
    {
        if((_S66 < 0.64999997615814209f))
        {
            _S68 = vec3<f32>(0.98000001907348633f, 0.7720000147819519f, 0.46000000834465027f);
        }
        else
        {
            _S68 = c_0 * vec3<f32>(1.7999999523162842f);
        }
    }
    if(id_1 == 1.0f)
    {
        var _S69 : f32 = field_0(_S60);
        var _S70 : f32 = p_11.y;
        var c_1 : vec3<f32> = mix(mix(c_0 * vec3<f32>(0.33000001311302185f), c_0, vec3<f32>(step(-0.23999999463558197f, _S70))), vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f), vec3<f32>((line_0(_S70 + 0.27000001072883606f, 0.02500000037252903f) + line_0(_S69 + 0.13300000131130219f, 0.014999999664723873f) + line_0(_S69 + 0.19799999892711639f, 0.0070000002160668373f)))) + vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(0.34999999403953552f) * vec3<f32>(line_0(_S69 + 0.31000000238418579f, 0.0060000000521540642f));
        var _S71 : vec4<f32> = state_0.bands_0;
        var _S72 : f32 = state_0.bands_0.x;
        var _S73 : f32 = state_0.bands_0.z;
        if(((_S72 + state_0.bands_0.y + _S73) > 0.0f))
        {
            var _S74 : f32 = _S71.w;
            var _S75 : vec3<f32> = mix(vec3<f32>(0.029999999329447746f, 1.7999999523162842f, 1.3999999761581421f), vec3<f32>(1.3999999761581421f, 0.090000003576278687f, 0.62999999523162842f), vec3<f32>((0.5f + 0.5f * sin(abs(_S60.x) * 1.7000000476837158f + _S60.y * 1.2999999523162842f - _S74 * 5.0f))));
            var _S76 : f32 = smoothstep(-0.039999999105930328f, 0.039999999105930328f, original_0(_S60));
            c_0 = c_1 + _S75 * vec3<f32>((_S76 * (0.070000000298023224f + 0.31999999284744263f * _S72) + _S73 * (line_0(_S69 + 0.094999998807907104f, 0.026000000536441803f) + 0.40000000596046448f * exp(-7.0f * abs(_S69 + 0.10000000149011612f))))) + _S75 * vec3<f32>(_S76) * vec3<f32>(line_0(fract(_S69 * 6.0f + _S74 * 1.7999999523162842f) - 0.5f, 0.052000001072883606f)) * vec3<f32>(0.40000000596046448f);
        }
        else
        {
            c_0 = c_1;
        }
        var _S77 : bool;
        if(((state_0.clock_0.x) > 0.0f))
        {
            _S77 = ((abs(_S60.x)) > 3.5099999904632568f);
        }
        else
        {
            _S77 = false;
        }
        if(_S77)
        {
            _S77 = (_S69 < -0.20999999344348907f);
        }
        else
        {
            _S77 = false;
        }
        if(_S77)
        {
            var _S78 : f32 = abs(_S60.x);
            var _S79 : f32 = max(_S78 - 4.0f, 0.0f);
            var _S80 : f32 = _S60.y;
            var _S81 : f32 = atan2(_S79, _S80) * 1.809999942779541f + min(_S78, 4.0f);
            var _S82 : f32 = length(vec2<f32>(length(vec2<f32>(_S79, _S80)) - 1.809999942779541f, fract(_S81 / 0.24300000071525574f) - 0.5f) * vec2<f32>(1.0f, 0.24300000071525574f));
            c_0 = c_0 + (vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(line_0(_S82 - 0.083999998867511749f, 0.008999999612569809f)) + _S67 * vec3<f32>(line_0(_S82, 0.05299999937415123f)) * vec3<f32>((0.070000000298023224f + 2.0f * pow(0.5f + 0.5f * cos(_S81 * 1.690000057220459f - state_0.clock_0.y * 3.0f), 6.0f))));
        }
        return c_0;
    }
    if(id_1 == 2.0f)
    {
        return vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f);
    }
    if(id_1 == 3.0f)
    {
        var _S83 : f32 = length(_S60);
        var _S84 : f32 = atan2(_S60.y, _S60.x);
        var _S85 : f32 = 0.7149999737739563f + 0.14699999988079071f * cos(12.0f * _S84);
        var _S86 : f32 = step(marks_0(_S84, 12.0f), 0.032000001519918442f);
        return mix(vec3<f32>(0.0030000000260770321f, 0.0070000002160668373f, 0.014000000432133675f) + vec3<f32>(0.032000001519918442f, 0.0080000003799796104f, 0.0010000000474974513f) + vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(0.2199999988079071f) * vec3<f32>((line_0(_S83 - _S85, 0.008999999612569809f) + line_0(_S83 - (1.4299999475479126f - _S85), 0.008999999612569809f))) * vec3<f32>(detail_1), vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f), vec3<f32>((line_0(_S83 - 0.9100000262260437f, 0.008999999612569809f) + line_0(_S83 - 0.51999998092651367f, 0.0080000003799796104f) + step(1.0f - 0.054999999701976776f * _S86, _S83) * step(marks_0(_S84, 60.0f), 0.085000000894069672f + 0.056000001728534698f * _S86))));
    }
    var _S87 : vec2<f32>;
    var _S88 : vec2<f32>;
    if(id_1 == 9.0f)
    {
        var _S89 : bool = _S64 == 1.0f;
        if(_S89)
        {
            _S87 = _S62;
        }
        else
        {
            _S87 = _S62.yx;
        }
        if(_S89)
        {
            _S88 = _S63;
        }
        else
        {
            _S88 = _S63.yx;
        }
        var _S90 : f32 = _S87.y / _S88.y;
        var _S91 : f32 = _S87.x;
        return vec3<f32>(0.0030000000260770321f, 0.0070000002160668373f, 0.014000000432133675f) * vec3<f32>(0.15000000596046448f) + vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(0.28999999165534973f) * vec3<f32>(smoothstep(0.043999999761581421f, 0.057999998331069946f, abs(_S91))) + _S67 * vec3<f32>(step(_S90, 1.3999999761581421f * _S65 - 0.69999998807907104f)) * vec3<f32>(step(abs(_S90), 0.72000002861022949f)) * vec3<f32>(line_0(_S91, 0.023000000044703484f));
    }
    if(id_1 == 4.0f)
    {
        var _S92 : f32 = box_0(_S62, _S63 - vec2<f32>(0.098999999463558197f)) - 0.078000001609325409f;
        if((_S66 < 0.27000001072883606f))
        {
            c_0 = c_0 * vec3<f32>(0.72000002861022949f);
        }
        else
        {
            c_0 = vec3<f32>(0.0030000000260770321f, 0.0070000002160668373f, 0.014000000432133675f) * vec3<f32>(1.4500000476837158f);
        }
        var _S93 : f32 = _S61.data_0.w;
        if((_S93 > 1.0f))
        {
            _S68 = _S67 * vec3<f32>(2.0f);
        }
        else
        {
            if((_S93 > 0.0f))
            {
                _S68 = vec3<f32>(2.0f, 0.41999998688697815f, 0.05000000074505806f);
            }
            else
            {
                _S68 = vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(0.6600000262260437f);
            }
        }
        var c_2 : vec3<f32> = mix(c_0, _S68, vec3<f32>(line_0(_S92 + 0.026000000536441803f, 0.0099999997764825821f)));
        if((_S64 <= 2.0f))
        {
            var _S94 : bool = _S64 == 1.0f;
            if(_S94)
            {
                _S87 = _S62;
            }
            else
            {
                _S87 = _S62.yx;
            }
            if(_S94)
            {
                _S88 = _S63;
            }
            else
            {
                _S88 = _S63.yx;
            }
            var _S95 : f32 = _S88.y;
            var _S96 : f32 = _S87.y / _S95;
            var _S97 : vec3<f32> = vec3<f32>(step(abs(_S96), 0.74000000953674316f));
            var _S98 : f32 = _S87.x;
            var _S99 : f32 = _S88.x * 0.60000002384185791f;
            var _S100 : f32 = fract(_S96 * 7.0f + 0.5f) - 0.5f;
            c_0 = mix(c_2, vec3<f32>(0.0010000000474974513f), vec3<f32>(step(box_0(_S87, vec2<f32>(0.023000000044703484f, _S95 * 0.70999997854232788f)) - 0.026000000536441803f, 0.0f))) + vec3<f32>(0.98000001907348633f, 0.7720000147819519f, 0.46000000834465027f) * _S97 * vec3<f32>(step(abs(abs(_S98) - _S99), 0.045000001788139343f)) * vec3<f32>(line_0(_S100, 0.067000001668930054f)) + _S67 * vec3<f32>(step(_S96, sin(state_0.clock_0.y * 2.0f + _S66 * 15.0f) * 0.27000001072883606f + _S65 - 0.5f)) * _S97 * vec3<f32>(step(abs(_S98 + _S99), 0.05000000074505806f)) * vec3<f32>(line_0(_S100, 0.10599999874830246f));
        }
        else
        {
            c_0 = c_2;
        }
        if(_S64 == 3.0f)
        {
            var _S101 : f32 = atan2(_S62.x, _S62.y);
            var _S102 : f32 = step(abs(_S101), 2.5899999141693115f) * line_0(length(_S62) - 0.83399999141693115f * _S63.x, 0.039000000804662704f) * step(marks_0(_S101, 33.0f), 0.11599999666213989f);
            if((_S101 < (5.0f * _S65 - 2.5f)))
            {
                _S68 = _S67;
            }
            else
            {
                _S68 = vec3<f32>(0.98000001907348633f, 0.7720000147819519f, 0.46000000834465027f) * vec3<f32>(0.63999998569488525f);
            }
            c_0 = c_0 + vec3<f32>(_S102) * _S68;
        }
        return c_0;
    }
    if(id_1 == 5.0f)
    {
        var _S103 : bool = _S64 == 1.0f;
        var _S104 : f32;
        if(_S103)
        {
            _S104 = _S62.y;
        }
        else
        {
            _S104 = _S62.x;
        }
        var _S105 : f32;
        if(_S103)
        {
            _S105 = _S63.y;
        }
        else
        {
            _S105 = _S63.x;
        }
        var _S106 : f32 = _S104 - (_S65 * 2.0f - 1.0f) * _S105 * 0.69999998807907104f;
        return mix(_S68, vec3<f32>(0.0030000000260770321f, 0.0070000002160668373f, 0.014000000432133675f), vec3<f32>((line_0(_S106, 0.017000000923871994f) + 0.40000000596046448f * line_0(abs(_S106) - 0.072999998927116394f, 0.0080000003799796104f))));
    }
    if(id_1 == 6.0f)
    {
        return vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>((0.55000001192092896f + 0.44999998807907104f * step(0.23000000417232513f, marks_0(atan2(_S62.x, _S62.y), 45.0f))));
    }
    if(id_1 == 7.0f)
    {
        var _S107 : f32 = (_S65 - 0.5f) * 5.0f;
        var _S108 : f32 = sin(_S107);
        var _S109 : f32 = cos(_S107);
        var _S110 : vec2<f32> = vec2<f32>(_S108, _S109);
        var _S111 : f32 = _S63.x;
        var _S112 : f32 = length(_S62) / _S111;
        if((_S66 < 0.5f))
        {
        }
        else
        {
            c_0 = vec3<f32>(0.0030000000260770321f, 0.0070000002160668373f, 0.014000000432133675f);
        }
        return mix(c_0, vec3<f32>(0.98000001907348633f, 0.7720000147819519f, 0.46000000834465027f), vec3<f32>((line_0(dot(_S62, vec2<f32>(_S109, _S108) * vec2<f32>(-1.0f, 1.0f)), 0.017999999225139618f) * step(0.15999999642372131f * _S111, dot(_S62, _S110))))) + vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(line_0(_S112 - 0.17000000178813934f, 0.02199999988079071f));
    }
    var _S113 : bool = (_S65 > 0.5f);
    if(_S113)
    {
        c_0 = _S68;
    }
    else
    {
        c_0 = _S68 * vec3<f32>(0.25999999046325684f);
    }
    var _S114 : f32 = line_0(length(_S62) - 0.061000000685453415f, 0.012000000104308128f);
    if(_S113)
    {
        _S68 = _S67;
    }
    else
    {
        _S68 = vec3<f32>(0.0030000000260770321f, 0.0070000002160668373f, 0.014000000432133675f);
    }
    return c_0 + vec3<f32>(_S114) * _S68;
}

fn enamel_0( c_3 : vec3<f32>,  n_3 : vec3<f32>,  v_3 : vec3<f32>,  visibility_1 : f32) -> vec3<f32>
{
    var _S115 : vec3<f32> = reflect(- v_3, n_3);
    var _S116 : f32 = smoothstep(0.93000000715255737f, 0.99000000953674316f, dot(_S115, normalize(vec3<f32>(-0.63999998569488525f, 0.56999999284744263f, 0.47999998927116394f))));
    var _S117 : f32 = pow(saturate(dot(_S115, normalize(vec3<f32>(0.34999999403953552f, 0.47999998927116394f, 0.79000002145767212f)))), 12.0f);
    var _S118 : f32 = mix(0.012000000104308128f, 0.51999998092651367f, pow(1.0f - saturate(dot(n_3, v_3)), 4.0f));
    var _S119 : bool = guest_0();
    var _S120 : f32;
    if(_S119)
    {
        _S120 = 0.47999998927116394f * saturate(dot(n_3, worldNormal_0(vec3<f32>(-0.77999997138977051f, 0.49000000953674316f, 0.38999998569488525f))));
    }
    else
    {
        _S120 = 0.0f;
    }
    var _S121 : f32 = 0.11999999731779099f + _S120;
    var _S122 : vec3<f32>;
    if(_S119)
    {
        _S122 = frame_0.sun_0.xyz;
    }
    else
    {
        _S122 = vec3<f32>(-0.77999997138977051f, 0.49000000953674316f, 0.38999998569488525f);
    }
    return c_3 * vec3<f32>((_S121 + 1.3400000333786011f * saturate(dot(n_3, _S122)) * visibility_1)) + (vec3<f32>(_S118) + c_3 * vec3<f32>(0.082000002264976501f)) * (vec3<f32>((6.0f * _S116 * visibility_1 + _S117 * 0.63999998569488525f)) + vec3<f32>(0.31999999284744263f, 0.57999998331069946f, 0.75999999046325684f) * vec3<f32>(smoothstep(-0.20000000298023224f, 0.57999998331069946f, _S115.y)));
}

fn coverage_0( y_2 : f32,  mode_4 : u32) -> f32
{
    var _S123 : f32 = frame_0.waterPlane_0.x - y_2;
    if(mode_4 == u32(1))
    {
        if((_S123 > 0.0f))
        {
            discard;
        }
        return 1.0f;
    }
    if(mode_4 == u32(2))
    {
        if((_S123 < (- frame_0.waterPlane_0.y)))
        {
            discard;
        }
        return _S123;
    }
    return 0.0f;
}

struct Pixel_0
{
    @location(0) colour_0 : vec4<f32>,
    @builtin(frag_depth) depth_0 : f32,
};

fn Pixel_x24init_0( colour_1 : vec4<f32>,  depth_1 : f32) -> Pixel_0
{
    var _S124 : Pixel_0;
    _S124.colour_0 = colour_1;
    _S124.depth_0 = depth_1;
    return _S124;
}

struct pixelInput_0
{
    @location(0) ndc_2 : vec2<f32>,
    @interpolate(flat) @location(1) mode_5 : u32,
};

@fragment
fn studio( _S125 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> Pixel_0
{
    var _S126 : bool;
    var id_2 : f32;
    var _S127 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S128 : vec4<f32> = Transform_apply_0(&(_S127), vec4<f32>(_S125.ndc_2, 1.0f, 1.0f));
    var _S129 : vec3<f32> = toLocal_0(reflectY_0(frame_0.eye_0.xyz, _S125.mode_5));
    var dir_0 : vec3<f32> = _S128.xyz - frame_0.eye_0.xyz * vec3<f32>(_S128.w);
    if((_S125.mode_5) == u32(1))
    {
        dir_0[i32(1)] = - dir_0.y;
    }
    var _S130 : bool = guest_0();
    var p_12 : vec3<f32>;
    if(_S130)
    {
        p_12 = rotateIn_0(dir_0);
    }
    else
    {
        p_12 = dir_0;
    }
    const _S131 : vec2<f32> = vec2<f32>(1.0f, -1.0f);
    var _S132 : vec3<f32> = normalize(spin_0(p_12, state_0.pose_0.zw * _S131));
    var _S133 : f32 = max(length(dpdx(_S132)), length(dpdy(_S132)));
    var _S134 : f32 = _S129.y;
    var _S135 : f32 = _S132.y;
    var _S136 : vec3<f32> = _S129 + _S132 * vec3<f32>(((0.34000000357627869f - _S134) / _S135));
    if(_S130)
    {
        var _S137 : vec3<f32> = select(_S132, vec3<f32>(9.99999997475242708e-07f), ((abs(_S132)) < vec3<f32>(9.99999997475242708e-07f)));
        var _S138 : vec3<f32> = (vec3<f32>(-8.0f, -0.46000000834465027f, -6.0f) * vec3<f32>(state_0.size_0.x, 1.0f, state_0.size_0.x) - _S129) / _S137;
        var _S139 : vec3<f32> = (vec3<f32>(8.0f, 0.34000000357627869f, 6.0f) * vec3<f32>(state_0.size_0.x, 1.0f, state_0.size_0.x) - _S129) / _S137;
        var _S140 : vec3<f32> = min(_S138, _S139);
        var _S141 : vec3<f32> = max(_S138, _S139);
        var _S142 : f32 = max(0.0f, max(_S140.x, max(_S140.y, _S140.z)));
        if((_S142 > (min(_S141.x, min(_S141.y, _S141.z)))))
        {
            discard;
        }
        p_12 = _S129 + _S132 * vec3<f32>(_S142);
    }
    else
    {
        p_12 = _S136;
    }
    var i_0 : i32 = i32(0);
    loop
    {
        if((i_0 < i32(64)))
        {
        }
        else
        {
            id_2 = 0.0f;
            break;
        }
        var _S143 : vec2<f32> = model_0(p_12);
        var _S144 : f32 = _S143.x;
        if((_S144 < 0.001500000013038516f))
        {
            id_2 = _S143.y;
            break;
        }
        var _S145 : vec2<f32> = vec2<f32>(0.625f);
        var _S146 : vec2<f32> = _S132.xz;
        var _S147 : vec2<f32> = abs((step(vec2<f32>(0.0f), _S146) - fract(p_12.xz / _S145)) * _S145) / (abs(_S146) + vec2<f32>(9.9999997473787516e-06f));
        var p_13 : vec3<f32> = p_12 + _S132 * vec3<f32>(min(_S144 / (1.0f + 0.34000000357627869f * state_0.bands_0.y), min(_S147.x, _S147.y) + 0.0060000000521540642f));
        var _S148 : f32 = p_13.y;
        if((_S148 < -0.46000000834465027f))
        {
            _S126 = true;
        }
        else
        {
            if(_S130)
            {
                _S126 = (_S148 > 0.34099999070167542f);
            }
            else
            {
                _S126 = false;
            }
        }
        if(_S126)
        {
            id_2 = 0.0f;
            p_12 = p_13;
            break;
        }
        i_0 = i_0 + i32(1);
        p_12 = p_13;
    }
    var finish_0 : vec3<f32>;
    if(_S130)
    {
        finish_0 = normalize(spin_0(rotateIn_0(frame_0.sun_0.xyz), state_0.pose_0.zw * _S131));
    }
    else
    {
        if(((state_0.tint_0.w) > 0.0f))
        {
            finish_0 = normalize(toLocal_0(vec3<f32>(-0.77999997138977051f, 0.49000000953674316f, 0.38999998569488525f) + offset_0()));
        }
        else
        {
            finish_0 = vec3<f32>(-0.77999997138977051f, 0.49000000953674316f, 0.38999998569488525f);
        }
    }
    var c_4 : vec3<f32>;
    if(id_2 == 0.0f)
    {
        if(_S130)
        {
            discard;
        }
        var p_14 : vec3<f32> = _S129 + _S132 * vec3<f32>(((-0.61000001430511475f / length(state_0.pose_0.zw) - _S134) / _S135));
        var _S149 : vec2<f32> = p_14.xz;
        var _S150 : f32 = smoothstep(-0.34000000357627869f, 0.49000000953674316f, min(field_0(_S149 + finish_0.xz * vec2<f32>(0.4699999988079071f)), length(_S149) - 1.2999999523162842f));
        var _S151 : vec2<f32> = toWorld_0(p_14).xz;
        var _S152 : vec2<f32> = vec2<f32>(0.5f);
        var _S153 : vec2<f32> = _S151 + vec2<f32>(3.0f);
        var c_5 : vec3<f32> = vec3<f32>(0.016000000759959221f, 0.024000000208616257f, 0.043999999761581421f) * vec3<f32>((0.10999999940395355f + 0.88999998569488525f * _S150)) * vec3<f32>((0.23000000417232513f + 1.3200000524520874f * exp(-0.02199999988079071f * dot(_S153, _S153)))) + vec3<f32>((0.023000000044703484f * line_0(length(fract(_S151 * vec2<f32>(1.6000000238418579f) + _S152) - _S152), 0.02199999988079071f) * _S150));
        if(((state_0.tint_0.w) > 0.0f))
        {
            var _S154 : f32 = length(_S151);
            var _S155 : f32 = atan2(_S151.y, _S151.x);
            var _S156 : vec3<f32> = vec3<f32>(_S150);
            var _S157 : vec2<f32> = _S151 * vec2<f32>(0.54000002145767212f);
            var _S158 : f32 = fract(52.981998443603516f * fract(dot(floor(_S157), vec2<f32>(0.067110002040863037f, 0.0058300001546740532f))));
            c_4 = c_5 + _S156 * (vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(0.11999999731779099f) + state_0.tint_0.xyz * vec3<f32>(pow(0.5f + 0.5f * cos(_S155 * 3.0f - state_0.bands_0.w * 0.60000002384185791f), 6.0f)) * vec3<f32>(0.87000000476837158f)) * vec3<f32>((line_0(_S154 - 6.820000171661377f, 0.0080000003799796104f) + line_0(_S154 - 7.2800002098083496f, 0.010999999940395355f) + line_0(_S154 - 7.3899998664855957f, 0.0060000000521540642f) + line_0(_S154 - 7.0f, 0.090000003576278687f + 0.086999997496604919f * step(marks_0(_S155, 24.0f), 0.059999998658895493f)) * step(marks_0(_S155, 144.0f), 0.054999999701976776f))) + _S156 * vec3<f32>(0.98000001907348633f, 0.7720000147819519f, 0.46000000834465027f) * vec3<f32>((0.059999998658895493f + pow(0.5f + 0.5f * sin(_S158 * 84.0f + state_0.bands_0.w * 2.0f), 3.0f))) * vec3<f32>(exp(-42.0f * length(abs(fract(_S157) - _S152 - (fract(vec2<f32>(_S158) * vec2<f32>(55.299999237060547f, 76.900001525878906f)) - _S152) * vec2<f32>(0.75f))))) * vec3<f32>((1.0f + state_0.bands_0.z * 2.0f));
        }
        else
        {
            c_4 = c_5;
        }
        p_12 = p_14;
    }
    else
    {
        const _S159 : vec3<f32> = vec3<f32>(0.0024999999441206455f, 0.0f, 0.0f);
        const _S160 : vec3<f32> = vec3<f32>(0.0f, 0.0024999999441206455f, 0.0f);
        const _S161 : vec3<f32> = vec3<f32>(0.0f, 0.0f, 0.0024999999441206455f);
        var _S162 : vec3<f32> = normalize(vec3<f32>(model_0(p_12 + _S159).x - model_0(p_12 - _S159).x, model_0(p_12 + _S160).x - model_0(p_12 - _S160).x, model_0(p_12 + _S161).x - model_0(p_12 - _S161).x));
        var t_0 : f32;
        var vis_0 : f32;
        if(((state_0.clock_0.w) > 0.0f))
        {
            var j_0 : i32 = i32(0);
            t_0 = 0.017999999225139618f;
            vis_0 = 1.0f;
            loop
            {
                if((j_0 < i32(16)))
                {
                }
                else
                {
                    break;
                }
                var _S163 : f32 = model_0(p_12 + _S162 * vec3<f32>(0.008999999612569809f) + finish_0 * vec3<f32>(t_0)).x;
                var _S164 : f32 = min(vis_0, 3.7000000476837158f * _S163 / t_0);
                var t_1 : f32 = t_0 + clamp(_S163, 0.018999999389052391f, 0.15000000596046448f);
                var _S165 : f32 = p_12.y;
                var _S166 : f32;
                if(_S130)
                {
                    _S166 = finish_0.y;
                }
                else
                {
                    _S166 = 0.49000000953674316f;
                }
                if(((_S165 + t_1 * _S166) > 0.33000001311302185f))
                {
                    vis_0 = _S164;
                    break;
                }
                j_0 = j_0 + i32(1);
                t_0 = t_1;
                vis_0 = _S164;
            }
        }
        else
        {
            vis_0 = 1.0f;
        }
        var _S167 : f32 = saturate(0.18000000715255737f + 0.81999999284744263f * model_0(p_12 + _S162 * vec3<f32>(0.14000000059604645f)).x / 0.14000000059604645f);
        var _S168 : vec2<f32> = p_12.xz;
        var _S169 : vec2<f32> = _S168 + vec2<f32>(2.0f, -1.0f);
        var _S170 : f32 = exp(-0.039999999105930328f * dot(_S169, _S169));
        if(_S130)
        {
            vis_0 = vis_0 * visibility_0(toWorld_0(p_12), worldNormal_0(_S162));
        }
        var _S171 : f32 = _S133 * length(p_12 - _S129);
        var _S172 : vec3<f32> = paint_0(p_12, id_2, 1.0f - smoothstep(0.017999999225139618f, 0.041999999433755875f, _S171));
        if(id_2 == 7.0f)
        {
            _S126 = ((_S162.y) > 0.94999998807907104f);
        }
        else
        {
            _S126 = false;
        }
        if(_S126)
        {
            var _S173 : vec2<f32> = _S168 - tile_0(_S168).rect_0.xy;
            var _S174 : f32 = length(_S173);
            finish_0 = normalize(_S162 + vec3<f32>(_S173.x, 0.0f, _S173.y) * vec3<f32>((((sin(_S174 * 132.0f) * 0.065999999642372131f + sin(_S174 * 69.0f) * 0.046999998390674591f) * (1.0f - smoothstep(0.012000000104308128f, 0.024000000208616257f, _S171)) + 0.090000003576278687f * _S174) * smoothstep(0.059999998658895493f, 0.11999999731779099f, _S174) / max(_S174, 0.0099999997764825821f))));
        }
        else
        {
            finish_0 = _S162;
        }
        var c_6 : vec3<f32> = enamel_0(_S172, worldNormal_0(finish_0), worldNormal_0(- _S132), saturate(vis_0)) * vec3<f32>(_S167) * vec3<f32>((0.41999998688697815f + 0.86000001430511475f * _S170));
        if(id_2 == 9.0f)
        {
            c_4 = c_6 + _S172 * vec3<f32>(0.43999999761581421f);
        }
        else
        {
            c_4 = c_6;
        }
        if((id_2 >= 4.0f))
        {
            var _S175 : f32 = tile_0(_S168).life_0.x;
            var _S176 : f32 = 4.0f * _S175 * (1.0f - _S175);
            if(((state_0.tint_0.w) > 0.0f))
            {
                t_0 = 1.0f;
            }
            else
            {
                t_0 = 0.10000000149011612f;
            }
            c_4 = c_4 + vec3<f32>(1.8999999761581421f, 0.4699999988079071f, 0.057000000029802322f) * vec3<f32>((_S176 * t_0)) * vec3<f32>((0.059999998658895493f + 0.85000002384185791f * exp(-32.0f * abs(box_0(_S168 - tile_0(_S168).rect_0.xy, tile_0(_S168).rect_0.zw * vec2<f32>(_S175)))) + 0.33000001311302185f * pow(1.0f - abs(_S162.y), 2.0f)));
        }
        var _S177 : f32 = length(_S168);
        var c_7 : vec3<f32> = c_4 + vec3<f32>(1.3999999761581421f, 0.23999999463558197f, 0.02500000037252903f) * vec3<f32>(exp(-3.9000000953674316f * _S177)) * vec3<f32>((0.60000002384185791f + state_0.clock_0.z));
        if(id_2 == 3.0f)
        {
            var _S178 : f32 = atan2(p_12.z, p_12.x) - state_0.clock_0.y;
            c_4 = c_7 + vec3<f32>(2.0f, 0.50999999046325684f, 0.059999998658895493f) * vec3<f32>(line_0(sin(_S178) * _S177, 0.012000000104308128f)) * vec3<f32>(step(0.0f, cos(_S178)));
        }
        else
        {
            c_4 = c_7;
        }
    }
    var c_8 : vec3<f32> = c_4 + vec3<f32>((line_0(length(_S129.xz + _S132.xz * vec2<f32>((- _S134 / _S135)) - state_0.pen_0.xy) - state_0.pen_0.z, 0.014000000432133675f) * state_0.pen_0.w)) * vec3<f32>(0.98000001907348633f, 0.7720000147819519f, 0.46000000834465027f);
    var _S179 : vec3<f32> = toWorld_0(p_12);
    var _S180 : Transform_std140_0 = frame_0.camera_0;
    var _S181 : vec4<f32> = Transform_apply_0(&(_S180), vec4<f32>(reflectY_0(_S179, _S125.mode_5), 1.0f));
    if(_S130)
    {
        var _S182 : f32 = _S181.w;
        if((_S182 <= 0.0f))
        {
            _S126 = true;
        }
        else
        {
            _S126 = ((_S181.z) < 0.0f);
        }
        if(_S126)
        {
            _S126 = true;
        }
        else
        {
            _S126 = ((_S181.z) > _S182);
        }
    }
    else
    {
        _S126 = false;
    }
    if(_S126)
    {
        discard;
    }
    var _S183 : f32 = coverage_0(_S179.y, _S125.mode_5);
    return Pixel_x24init_0(vec4<f32>(c_8, _S183), _S181.z / _S181.w);
}

struct Surface_0
{
    @builtin(position) clip_3 : vec4<f32>,
    @location(0) p_15 : vec3<f32>,
    @location(1) n_4 : vec3<f32>,
    @location(2) c_9 : vec3<f32>,
    @interpolate(flat) @location(3) mode_6 : u32,
};

fn Surface_x24init_0( clip_4 : vec4<f32>,  p_16 : vec3<f32>,  n_5 : vec3<f32>,  c_10 : vec3<f32>,  mode_7 : u32) -> Surface_0
{
    var _S184 : Surface_0;
    _S184.clip_3 = clip_4;
    _S184.p_15 = p_16;
    _S184.n_4 = n_5;
    _S184.c_9 = c_10;
    _S184.mode_6 = mode_7;
    return _S184;
}

struct vertexInput_0
{
    @location(0) p_17 : vec3<f32>,
    @location(1) n_6 : vec3<f32>,
    @location(2) c_11 : vec3<f32>,
};

@vertex
fn place( _S185 : vertexInput_0, @builtin(instance_index) mode_8 : u32) -> Surface_0
{
    var _S186 : Transform_std140_0 = frame_0.camera_0;
    var _S187 : vec4<f32> = Transform_apply_0(&(_S186), vec4<f32>(reflectY_0(toWorld_0(_S185.p_17), mode_8), 1.0f));
    return Surface_x24init_0(_S187, _S185.p_17, _S185.n_6, _S185.c_11, mode_8);
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) p_18 : vec3<f32>,
    @location(1) n_7 : vec3<f32>,
    @location(2) c_12 : vec3<f32>,
    @interpolate(flat) @location(3) mode_9 : u32,
};

@fragment
fn jewellery( _S188 : pixelInput_1, @builtin(position) clip_5 : vec4<f32>) -> pixelOutput_0
{
    var _S189 : vec3<f32> = normalize(_S188.n_7);
    var _S190 : vec3<f32> = vec3<f32>(0.0f, 0.79000002145767212f, 0.0f) - _S188.p_18;
    var _S191 : vec3<f32> = worldNormal_0(_S189);
    var _S192 : vec3<f32> = toWorld_0(_S188.p_18);
    var _S193 : vec3<f32> = normalize(reflectY_0(frame_0.eye_0.xyz, _S188.mode_9) - _S192);
    var _S194 : f32;
    if(guest_0())
    {
        _S194 = visibility_0(_S192, _S191);
    }
    else
    {
        _S194 = 1.0f;
    }
    var _S195 : vec3<f32> = enamel_0(_S188.c_12, _S191, _S193, _S194);
    var _S196 : f32 = 1.0f - smoothstep(0.024000000208616257f, 0.057000000029802322f, max(length(dpdx(_S188.p_18)), length(dpdy(_S188.p_18))));
    var _S197 : vec3<f32> = _S195 + vec3<f32>(1.0f, 0.2800000011920929f, 0.037999998778104782f) * vec3<f32>((0.090000003576278687f + state_0.clock_0.z)) * vec3<f32>(saturate(dot(_S189, normalize(_S190)))) * vec3<f32>(0.60000002384185791f);
    var _S198 : bool;
    if(((dot(_S189, _S190)) < -0.28999999165534973f))
    {
        _S198 = ((dot(_S190, _S190)) < 0.18000000715255737f);
    }
    else
    {
        _S198 = false;
    }
    var c_13 : vec3<f32>;
    if(_S198)
    {
        var _S199 : f32 = atan2(_S189.z, _S189.x) - state_0.clock_0.y;
        var _S200 : f32 = _S189.y;
        var _S201 : f32 = 0.5f + 0.5f * sin(8.0f * _S199 + 5.0f * _S200) * (1.0f - _S200 * _S200);
        var _S202 : vec3<f32> = vec3<f32>(1.0f, 0.23000000417232513f + 0.2199999988079071f * _S201, 0.035999998450279236f) * vec3<f32>((0.44999998807907104f + state_0.clock_0.z));
        c_13 = mix(_S195 + _S202, mix(_S195 * vec3<f32>((0.41999998688697815f + 0.51999998092651367f * _S201)) + _S202, vec3<f32>(0.9100000262260437f, 0.46000000834465027f, 0.12700000405311584f) * vec3<f32>(0.5f) + _S195 * vec3<f32>(0.090000003576278687f), vec3<f32>(saturate(line_0(_S200, 0.045000001788139343f) + line_0(abs(_S200) - 0.68999999761581421f, 0.02199999988079071f) + (1.0f - smoothstep(0.029999999329447746f, 0.14000000059604645f, marks_0(_S199, 8.0f) * length(_S189.xz)))))), vec3<f32>(_S196));
    }
    else
    {
        c_13 = _S197;
    }
    var _S203 : f32 = coverage_0(_S192.y, _S188.mode_9);
    var _S204 : pixelOutput_0 = pixelOutput_0( vec4<f32>(c_13, _S203) );
    return _S204;
}

struct Wing_0
{
    @builtin(position) clip_6 : vec4<f32>,
    @location(0) local_0 : vec2<f32>,
};

fn Wing_x24init_0( clip_7 : vec4<f32>,  local_1 : vec2<f32>) -> Wing_0
{
    var _S205 : Wing_0;
    _S205.clip_6 = clip_7;
    _S205.local_0 = local_1;
    return _S205;
}

@vertex
fn wing(@builtin(vertex_index) id_3 : u32) -> Wing_0
{
    var _S206 : bool;
    if(id_3 == u32(1))
    {
        _S206 = true;
    }
    else
    {
        _S206 = (id_3 >= u32(4));
    }
    var _S207 : f32;
    if(_S206)
    {
        _S207 = 1.0f;
    }
    else
    {
        _S207 = -1.0f;
    }
    if(id_3 == u32(2))
    {
        _S206 = true;
    }
    else
    {
        _S206 = id_3 == u32(3);
    }
    if(_S206)
    {
        _S206 = true;
    }
    else
    {
        _S206 = id_3 == u32(5);
    }
    var _S208 : f32;
    if(_S206)
    {
        _S208 = 1.0f;
    }
    else
    {
        _S208 = -1.0f;
    }
    var _S209 : vec2<f32> = vec2<f32>(_S207, _S208) * vec2<f32>(8.0f, 6.0f) * vec2<f32>(state_0.size_0.x);
    var _S210 : Transform_std140_0 = frame_0.light_0;
    var _S211 : vec4<f32> = Transform_apply_0(&(_S210), vec4<f32>(toWorld_0(vec3<f32>(_S209.x, -0.22400000691413879f, _S209.y)), 1.0f));
    return Wing_x24init_0(_S211, _S209);
}

struct pixelInput_2
{
    @location(0) local_2 : vec2<f32>,
};

@fragment
fn outline( _S212 : pixelInput_2, @builtin(position) clip_8 : vec4<f32>)
{
    if(((min(field_0(_S212.local_2), length(_S212.local_2) - 1.25f)) > 0.0f))
    {
        discard;
    }
    return;
}

struct vertexOutput_0
{
    @builtin(position) output_1 : vec4<f32>,
};

struct vertexInput_1
{
    @location(0) p_19 : vec3<f32>,
    @location(1) n_8 : vec3<f32>,
    @location(2) c_14 : vec3<f32>,
};

@vertex
fn mechanism( _S213 : vertexInput_1) -> vertexOutput_0
{
    var _S214 : Transform_std140_0 = frame_0.light_0;
    var _S215 : vec4<f32> = Transform_apply_0(&(_S214), vec4<f32>(toWorld_0(_S213.p_19), 1.0f));
    var _S216 : vertexOutput_0 = vertexOutput_0( _S215 );
    return _S216;
}
