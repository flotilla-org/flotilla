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
@binding(1) @group(0) var depthMap_0 : texture_depth_2d;

@binding(2) @group(0) var comparison_0 : sampler_comparison;

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

struct Surface_0
{
    @builtin(position) clip_0 : vec4<f32>,
    @location(0) point_0 : vec4<f32>,
    @location(1) normal_0 : vec4<f32>,
    @location(2) paint_0 : vec4<f32>,
    @location(3) station_0 : vec2<f32>,
    @location(4) transfer_0 : vec4<f32>,
};

struct vertexInput_0
{
    @location(0) point_1 : vec4<f32>,
    @location(1) normal_1 : vec4<f32>,
    @location(2) paint_1 : vec4<f32>,
    @location(3) translation_0 : vec4<f32>,
    @location(4) right_0 : vec3<f32>,
    @location(5) up_0 : vec3<f32>,
    @location(6) forward_0 : vec3<f32>,
};

@vertex
fn projectRigid( _S1 : vertexInput_0) -> Surface_0
{
    var _S2 : vec4<f32> = _S1.point_1;
    var _S3 : vec3<f32> = _S1.point_1.xyz + _S1.translation_0.xyz;
    _S2.x = _S3.x;
    _S2.y = _S3.y;
    _S2.z = _S3.z;
    var s_0 : Surface_0;
    s_0.point_0 = _S2;
    s_0.normal_0 = _S1.normal_1;
    s_0.paint_0 = _S1.paint_1;
    s_0.transfer_0 = vec4<f32>(0.0f);
    s_0.station_0 = vec2<f32>(0.0f);
    var _S4 : Transform_std140_0 = frame_0.camera_0;
    var _S5 : vec4<f32> = Transform_apply_0(&(_S4), vec4<f32>(_S2.xyz, 1.0f));
    s_0.clip_0 = _S5;
    return s_0;
}

fn visibility_0( p_1 : vec3<f32>,  n_0 : vec3<f32>) -> f32
{
    var _S6 : bool = ((frame_0.directLight_0.w) > 0.0f);
    var _S7 : f32 = dot(n_0, frame_0.sun_0.xyz);
    var _S8 : bool;
    if(_S6)
    {
        _S8 = (_S7 < 0.0f);
    }
    else
    {
        _S8 = false;
    }
    var _S9 : vec3<f32>;
    if(_S8)
    {
        _S9 = - n_0;
    }
    else
    {
        _S9 = n_0;
    }
    var _S10 : Transform_std140_0 = frame_0.light_0;
    var _S11 : vec4<f32> = Transform_apply_0(&(_S10), vec4<f32>(p_1 + vec3<f32>(0.018999999389052391f) * _S9, 1.0f));
    var _S12 : vec2<f32> = _S11.xy;
    var _S13 : vec2<f32> = _S12 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    if((any((((abs(_S12)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S8 = true;
    }
    else
    {
        _S8 = ((_S11.z) <= 0.0f);
    }
    if(_S8)
    {
        _S8 = true;
    }
    else
    {
        _S8 = ((_S11.z) >= 1.0f);
    }
    if(_S8)
    {
        return 1.0f;
    }
    var _S14 : vec2<f32> = vec2<f32>(0.0f);
    var bias_0 : f32;
    var stepZ_0 : vec2<f32>;
    if(_S6)
    {
        var _S15 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.x, frame_0.light_0.y_0.x, frame_0.light_0.z_0.x);
        var _S16 : vec3<f32> = vec3<f32>(frame_0.light_0.x_0.y, frame_0.light_0.y_0.y, frame_0.light_0.z_0.y);
        var stepZ_1 : vec2<f32> = vec2<f32>(dot(_S9, _S15), - dot(_S9, _S16)) / vec2<f32>(dot(_S15, _S15), dot(_S16, _S16)) * vec2<f32>((2.0f * frame_0.sun_0.w * length(vec3<f32>(frame_0.light_0.x_0.z, frame_0.light_0.y_0.z, frame_0.light_0.z_0.z)) / max(0.15000000596046448f, abs(_S7))));
        bias_0 = 0.00023000000510364771f + max(0.0f, dot(abs(stepZ_1), vec2<f32>(0.5f)) - 0.0001500000071246177f);
        stepZ_0 = stepZ_1;
    }
    else
    {
        bias_0 = 0.00023000000510364771f;
        stepZ_0 = _S14;
    }
    var _S17 : f32 = _S11.z - bias_0;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(-1.0f, -1.0f))), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(0.0f, -1.0f))), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(1.0f, -1.0f))), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(-1.0f, 0.0f))), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(0.0f, 0.0f))), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(1.0f, 0.0f))), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(-1.0f, 1.0f))), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(0.0f, 1.0f))), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S13), (_S17 + dot(stepZ_0, vec2<f32>(1.0f, 1.0f))), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S18 : Reflectance_0;
    _S18.f0_0 = f0_1;
    _S18.diffuse_0 = diffuse_1;
    return _S18;
}

fn metallicWorkflow_0( base_0 : vec3<f32>,  metal_0 : f32) -> Reflectance_0
{
    return Reflectance_x24init_0(mix(vec3<f32>(0.039999999105930328f), base_0, vec3<f32>(metal_0)), base_0 * vec3<f32>((1.0f - metal_0)));
}

fn fresnelResponse_0( material_0 : Reflectance_0,  weights_0 : vec2<f32>) -> vec3<f32>
{
    return material_0.f0_0 * vec3<f32>(weights_0.x) + (vec3<f32>(1.0f) - material_0.f0_0) * vec3<f32>(weights_0.y);
}

fn reflectedRay_0( material_1 : Reflectance_0,  cosine_0 : f32) -> vec3<f32>
{
    return fresnelResponse_0(material_1, vec2<f32>(1.0f, pow(1.0f - cosine_0, 5.0f)));
}

fn environmentClear_0( ray_0 : vec3<f32>,  roughness_0 : f32) -> vec3<f32>
{
    var _S19 : f32 = - abs(ray_0.y);
    var _S20 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S19 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S19 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S20 * _S20 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S20)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn submergedField_0( ray_1 : vec3<f32>) -> vec3<f32>
{
    var up_1 : f32 = 0.5f + 0.5f * ray_1.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_1 * up_1 * up_1)));
}

fn environment_0( ray_2 : vec3<f32>,  roughness_1 : f32,  pixelHeight_0 : f32) -> vec3<f32>
{
    var _S21 : vec3<f32> = environmentClear_0(ray_2, roughness_1);
    var _S22 : vec3<f32>;
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        _S22 = submergedField_0(ray_2);
    }
    else
    {
        _S22 = _S21;
    }
    return _S22;
}

fn shadeMaterial_0( s_1 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>,  pixelHeight_1 : f32) -> vec3<f32>
{
    var _S23 : vec3<f32> = s_1.point_0.xyz;
    var _S24 : vec3<f32> = normalize(eye_1 - _S23);
    var _S25 : vec3<f32> = frame_0.sun_0.xyz;
    var n_1 : vec3<f32> = normalize(s_1.normal_0.xyz);
    var n_2 : vec3<f32>;
    if(((dot(n_1, _S24)) < 0.0f))
    {
        n_2 = - n_1;
    }
    else
    {
        n_2 = n_1;
    }
    var _S26 : f32 = s_1.point_0.w;
    var rough_0 : f32 = clamp(s_1.normal_0.w, 0.11999999731779099f, 1.0f);
    var paint_2 : vec3<f32> = s_1.paint_0.xyz;
    var access_0 : f32 = 1.0f - s_1.transfer_0.w;
    var _S27 : f32 = visibility_0(_S23, n_2);
    var _S28 : bool = ((abs(_S26 - 20.0f)) < 0.5f);
    var _S29 : bool;
    if(_S28)
    {
        _S29 = ((s_1.paint_0.w) < -0.5f);
    }
    else
    {
        _S29 = false;
    }
    var _S30 : f32 = s_1.paint_0.w;
    var _S31 : i32;
    if((_S30 < -1.5f))
    {
        _S31 = i32(1);
    }
    else
    {
        _S31 = i32(0);
    }
    var _S32 : vec4<f32>;
    if(_S29)
    {
        _S32 = frame_0.surface_0[_S31];
    }
    else
    {
        _S32 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    var _S33 : f32;
    if(((abs(_S26 - 3.0f)) < 0.5f))
    {
        _S33 = 0.81999999284744263f;
    }
    else
    {
        if(_S28)
        {
            _S33 = _S32.y;
        }
        else
        {
            _S33 = 0.0f;
        }
    }
    var _S34 : bool = ((abs(_S26 - 2.0f)) < 0.5f);
    var _S35 : bool = ((abs(_S26 - 28.0f)) < 0.5f);
    var _S36 : bool;
    if(((abs(_S26 - 26.0f)) < 0.5f))
    {
        _S36 = true;
    }
    else
    {
        _S36 = _S35;
    }
    var _S37 : f32;
    if(_S36)
    {
        _S37 = 0.5f + 0.5f * n_2.y;
    }
    else
    {
        _S37 = saturate(n_2.y * 0.68999999761581421f + 0.31000000238418579f);
    }
    var _S38 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S27)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(_S37));
    var _S39 : f32 = dot(n_2, _S25);
    var _S40 : f32 = saturate(_S39);
    var _S41 : f32 = saturate(dot(n_2, _S24));
    var _S42 : vec3<f32> = normalize(_S24 + _S25);
    var _S43 : f32 = saturate(dot(n_2, _S42));
    var _S44 : f32 = rough_0 * rough_0;
    var _S45 : f32 = _S44 * _S44;
    var _S46 : f32 = 1.0f - _S43 * _S43 * (1.0f - _S45);
    var _S47 : f32 = rough_0 + 1.0f;
    var _S48 : f32 = _S47 * _S47 * 0.125f;
    var _S49 : f32 = _S45 / (_S46 * _S46 * 4.0f * mix(_S40, 1.0f, _S48) * mix(_S41, 1.0f, _S48));
    var _S50 : Reflectance_0 = metallicWorkflow_0(paint_2, _S33);
    var _S51 : vec3<f32> = reflectedRay_0(_S50, saturate(dot(_S42, _S24)));
    var _S52 : bool;
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S52 = ((abs(_S26 - 24.0f)) < 0.5f);
    }
    else
    {
        _S52 = false;
    }
    var _S53 : vec3<f32> = vec3<f32>(access_0);
    var _S54 : vec3<f32> = _S50.diffuse_0 * _S38 * (_S53 + vec3<f32>(0.51999998092651367f) * s_1.transfer_0.xyz);
    if(_S29)
    {
        _S29 = true;
    }
    else
    {
        _S29 = _S52;
    }
    if(_S29)
    {
        _S29 = true;
    }
    else
    {
        _S29 = _S35;
    }
    if(_S29)
    {
        _S33 = 0.0f;
    }
    else
    {
        _S33 = _S30;
    }
    var color_0 : vec3<f32> = _S54 + paint_2 * vec3<f32>(_S33);
    if(_S52)
    {
        _S33 = clamp(1.0f + 4.0f * _S30, 0.15000000596046448f, 4.0f);
    }
    else
    {
        _S33 = 1.0f;
    }
    var _S55 : vec3<f32> = vec3<f32>(_S27);
    var _S56 : vec3<f32> = vec3<f32>(1.0f) - _S51;
    var color_1 : vec3<f32> = color_0 + frame_0.directLight_0.xyz * _S55 * vec3<f32>(_S40) * vec3<f32>(_S33) * (_S56 * _S50.diffuse_0 + _S51 * vec3<f32>(min(_S49, 80.0f)));
    var color_2 : vec3<f32>;
    if(_S36)
    {
        color_2 = color_1 + frame_0.directLight_0.xyz * _S55 * vec3<f32>((max(0.0f, _S39 + 0.34999999403953552f) / 1.8225001096725464f - _S40)) * _S56 * _S50.diffuse_0;
    }
    else
    {
        color_2 = color_1;
    }
    if(_S35)
    {
        color_2 = color_2 + paint_2 * vec3<f32>(0.31999999284744263f, 0.40999999642372131f, 0.15999999642372131f) * (vec3<f32>((0.34000000357627869f * access_0)) * frame_0.skyLight_0.xyz * vec3<f32>((1.0f - _S37)) + _S55 * frame_0.directLight_0.xyz * vec3<f32>(saturate(- _S39)));
    }
    var _S57 : vec3<f32> = reflect(- _S24, n_2);
    var _S58 : vec3<f32> = normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f));
    var _S59 : f32 = saturate(dot(_S57, _S58));
    var _S60 : vec3<f32> = _S53 * mix(environment_0(_S57, rough_0, pixelHeight_1) + frame_0.rimLight_0.xyz * vec3<f32>(pow(_S59, 10.0f)), bounce_0.xyz, vec3<f32>(bounce_0.w)) * reflectedRay_0(_S50, _S41) * vec3<f32>((1.0f - 0.87999999523162842f * rough_0));
    if(_S35)
    {
        _S33 = 0.11999999731779099f;
    }
    else
    {
        _S33 = 1.0f;
    }
    var color_3 : vec3<f32> = color_2 + _S60 * vec3<f32>(_S33);
    if(((abs(_S26 - 27.0f)) < 0.5f))
    {
        var _S61 : vec3<f32> = normalize(cross(_S58, vec3<f32>(0.0f, 1.0f, 0.0f)));
        var _S62 : vec2<f32> = vec2<f32>(dot(_S57, _S61), dot(_S57, cross(_S61, _S58))) / (vec2<f32>(0.097999997437000275f, 0.061000000685453415f) + vec2<f32>((_S44 * 0.31000000238418579f)));
        color_2 = color_3 + vec3<f32>((access_0 * (_S59 * exp(- dot(_S62, _S62))))) * (frame_0.skyLight_0.xyz + vec3<f32>(0.25f) * frame_0.rimLight_0.xyz) * vec3<f32>((1.0f - rough_0));
    }
    else
    {
        color_2 = color_3;
    }
    if(_S34)
    {
        color_2 = vec3<f32>(0.37999999523162842f) * color_2 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S41, 3.0f)));
    }
    return color_2;
}

fn publishesDepth_0() -> bool
{
    var _S63 : bool;
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        _S63 = true;
    }
    else
    {
        _S63 = (frame_0.lighting_0.sky_0) == u32(4);
    }
    return _S63;
}

fn downwelling_1( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn atmosphere_0( ray_3 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_3, 0.0f, frame_0.motion_0.w);
}

fn mist_0( color_4 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return color_4 * downwelling_1(frame_0.eye_0.y - delta_0.y, frame_0.downwelling_0);
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_4, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) point_2 : vec4<f32>,
    @location(1) normal_2 : vec4<f32>,
    @location(2) paint_3 : vec4<f32>,
    @location(3) station_1 : vec2<f32>,
    @location(4) transfer_1 : vec4<f32>,
};

@fragment
fn shadeRigid( _S64 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S65 : Surface_0 = Surface_0( clip_1, _S64.point_2, _S64.normal_2, _S64.paint_3, _S64.station_1, _S64.transfer_1 );
    var _S66 : vec3<f32> = _S64.normal_2.xyz;
    if(((dot(_S66, _S66)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S67 : vec3<f32> = shadeMaterial_0(_S65, frame_0.eye_0.xyz, vec4<f32>(0.0f), frame_0.motion_0.w);
    var _S68 : f32;
    if(publishesDepth_0())
    {
        _S68 = - clip_1.w;
    }
    else
    {
        _S68 = 0.0f;
    }
    var _S69 : pixelOutput_0 = pixelOutput_0( vec4<f32>(mist_0(_S67, frame_0.eye_0.xyz - _S64.point_2.xyz), _S68) );
    return _S69;
}
