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
    var _S6 : Transform_std140_0 = frame_0.light_0;
    var _S7 : vec4<f32> = Transform_apply_0(&(_S6), vec4<f32>(p_1 + vec3<f32>(0.018999999389052391f) * n_0, 1.0f));
    var _S8 : vec2<f32> = _S7.xy;
    var _S9 : vec2<f32> = _S8 * vec2<f32>(0.5f, -0.5f) + vec2<f32>(0.5f);
    var _S10 : bool;
    if((any((((abs(_S8)) > vec2<f32>(0.99599999189376831f))))))
    {
        _S10 = true;
    }
    else
    {
        _S10 = ((_S7.z) <= 0.0f);
    }
    if(_S10)
    {
        _S10 = true;
    }
    else
    {
        _S10 = ((_S7.z) >= 1.0f);
    }
    if(_S10)
    {
        return 1.0f;
    }
    var _S11 : f32 = _S7.z - 0.00023000000510364771f;
    return ((textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(-1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(0), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(1), i32(-1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(-1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(0), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(1), i32(0))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(-1), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(0), i32(1))))) + (textureSampleCompareLevel((depthMap_0), (comparison_0), (_S9), (_S11), (vec2<i32>(i32(1), i32(1)))))) / 9.0f;
}

struct Reflectance_0
{
     f0_0 : vec3<f32>,
     diffuse_0 : vec3<f32>,
};

fn Reflectance_x24init_0( f0_1 : vec3<f32>,  diffuse_1 : vec3<f32>) -> Reflectance_0
{
    var _S12 : Reflectance_0;
    _S12.f0_0 = f0_1;
    _S12.diffuse_0 = diffuse_1;
    return _S12;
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
    var _S13 : f32 = - abs(ray_0.y);
    var _S14 : f32 = length(ray_0 - frame_0.sun_0.xyz);
    return mix(vec3<f32>(0.25f, 0.085000000894069672f, 0.38999998569488525f) * vec3<f32>(exp(_S13 * 5.0f)) + vec3<f32>(0.017000000923871994f, 0.045000001788139343f, 0.14000000059604645f), vec3<f32>(1.5499999523162842f, 0.38999998569488525f, 0.23999999463558197f), vec3<f32>(exp(_S13 * 17.0f))) + vec3<f32>(1.0f, 0.34999999403953552f, 0.094999998807907104f) * vec3<f32>((0.063000001013278961f / (_S14 * _S14 + 0.035999998450279236f) + 5.0f * (1.0f - smoothstep(0.043000001460313797f, 0.046000000089406967f + roughness_0 * 0.37999999523162842f, _S14)) / (1.0f + roughness_0 * roughness_0 * 95.0f)));
}

fn submergedField_0( ray_1 : vec3<f32>) -> vec3<f32>
{
    var up_1 : f32 = 0.5f + 0.5f * ray_1.y;
    return mix(vec3<f32>(0.0099999997764825821f, 0.061999998986721039f, 0.11500000208616257f), vec3<f32>(0.30000001192092896f, 0.86000001430511475f, 1.0499999523162842f), vec3<f32>((up_1 * up_1 * up_1)));
}

fn environment_0( ray_2 : vec3<f32>,  roughness_1 : f32,  pixelHeight_0 : f32) -> vec3<f32>
{
    var _S15 : vec3<f32> = environmentClear_0(ray_2, roughness_1);
    var _S16 : vec3<f32>;
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        _S16 = submergedField_0(ray_2);
    }
    else
    {
        _S16 = _S15;
    }
    return _S16;
}

fn shadeMaterial_0( s_1 : Surface_0,  eye_1 : vec3<f32>,  bounce_0 : vec4<f32>,  pixelHeight_1 : f32) -> vec3<f32>
{
    var _S17 : vec3<f32> = s_1.point_0.xyz;
    var _S18 : vec3<f32> = normalize(eye_1 - _S17);
    var _S19 : vec3<f32> = frame_0.sun_0.xyz;
    var n_1 : vec3<f32> = normalize(s_1.normal_0.xyz);
    var n_2 : vec3<f32>;
    if(((dot(n_1, _S18)) < 0.0f))
    {
        n_2 = - n_1;
    }
    else
    {
        n_2 = n_1;
    }
    var _S20 : f32 = s_1.point_0.w;
    var rough_0 : f32 = clamp(s_1.normal_0.w, 0.11999999731779099f, 1.0f);
    var paint_2 : vec3<f32> = s_1.paint_0.xyz;
    var access_0 : f32 = 1.0f - s_1.transfer_0.w;
    var _S21 : f32 = visibility_0(_S17, n_2);
    var _S22 : bool = ((abs(_S20 - 20.0f)) < 0.5f);
    var _S23 : bool;
    if(_S22)
    {
        _S23 = ((s_1.paint_0.w) < -0.5f);
    }
    else
    {
        _S23 = false;
    }
    var _S24 : f32 = s_1.paint_0.w;
    var _S25 : i32;
    if((_S24 < -1.5f))
    {
        _S25 = i32(1);
    }
    else
    {
        _S25 = i32(0);
    }
    var _S26 : vec4<f32>;
    if(_S23)
    {
        _S26 = frame_0.surface_0[_S25];
    }
    else
    {
        _S26 = vec4<f32>(0.31999999284744263f, 0.62000000476837158f, 1.0f, 0.0f);
    }
    var _S27 : f32;
    if(((abs(_S20 - 3.0f)) < 0.5f))
    {
        _S27 = 0.81999999284744263f;
    }
    else
    {
        if(_S22)
        {
            _S27 = _S26.y;
        }
        else
        {
            _S27 = 0.0f;
        }
    }
    var _S28 : bool = ((abs(_S20 - 2.0f)) < 0.5f);
    var _S29 : vec3<f32> = vec3<f32>((0.61000001430511475f + 0.38999998569488525f * _S21)) * mix(frame_0.groundLight_0.xyz, frame_0.skyLight_0.xyz, vec3<f32>(saturate(n_2.y * 0.68999999761581421f + 0.31000000238418579f)));
    var _S30 : f32 = saturate(dot(n_2, _S19));
    var _S31 : f32 = saturate(dot(n_2, _S18));
    var _S32 : vec3<f32> = normalize(_S18 + _S19);
    var _S33 : f32 = saturate(dot(n_2, _S32));
    var _S34 : f32 = rough_0 * rough_0;
    var _S35 : f32 = _S34 * _S34;
    var _S36 : f32 = 1.0f - _S33 * _S33 * (1.0f - _S35);
    var _S37 : f32 = rough_0 + 1.0f;
    var _S38 : f32 = _S37 * _S37 * 0.125f;
    var _S39 : f32 = _S35 / (_S36 * _S36 * 4.0f * mix(_S30, 1.0f, _S38) * mix(_S31, 1.0f, _S38));
    var _S40 : Reflectance_0 = metallicWorkflow_0(paint_2, _S27);
    var _S41 : vec3<f32> = reflectedRay_0(_S40, saturate(dot(_S32, _S18)));
    var _S42 : bool;
    if((frame_0.lighting_0.sky_0) == u32(3))
    {
        _S42 = ((abs(_S20 - 24.0f)) < 0.5f);
    }
    else
    {
        _S42 = false;
    }
    var _S43 : vec3<f32> = vec3<f32>(access_0);
    var _S44 : vec3<f32> = _S40.diffuse_0 * _S29 * (_S43 + vec3<f32>(0.51999998092651367f) * s_1.transfer_0.xyz);
    if(_S23)
    {
        _S23 = true;
    }
    else
    {
        _S23 = _S42;
    }
    if(_S23)
    {
        _S27 = 0.0f;
    }
    else
    {
        _S27 = _S24;
    }
    var color_0 : vec3<f32> = _S44 + paint_2 * vec3<f32>(_S27);
    if(_S42)
    {
        _S27 = clamp(1.0f + 4.0f * _S24, 0.15000000596046448f, 4.0f);
    }
    else
    {
        _S27 = 1.0f;
    }
    var _S45 : vec3<f32> = reflect(- _S18, n_2);
    var color_1 : vec3<f32> = color_0 + frame_0.directLight_0.xyz * vec3<f32>(_S21) * vec3<f32>(_S30) * vec3<f32>(_S27) * ((vec3<f32>(1.0f) - _S41) * _S40.diffuse_0 + _S41 * vec3<f32>(min(_S39, 80.0f))) + _S43 * mix(environment_0(_S45, rough_0, pixelHeight_1) + frame_0.rimLight_0.xyz * vec3<f32>(pow(saturate(dot(_S45, normalize(vec3<f32>(1.0f, 0.5f, -0.20000000298023224f)))), 10.0f)), bounce_0.xyz, vec3<f32>(bounce_0.w)) * reflectedRay_0(_S40, _S31) * vec3<f32>((1.0f - 0.87999999523162842f * rough_0));
    var color_2 : vec3<f32>;
    if(_S28)
    {
        color_2 = vec3<f32>(0.37999999523162842f) * color_1 + vec3<f32>(0.40000000596046448f, 1.5f, 1.8999999761581421f) * vec3<f32>((0.079999998211860657f + pow(1.0f - _S31, 3.0f)));
    }
    else
    {
        color_2 = color_1;
    }
    return color_2;
}

fn publishesDepth_0() -> bool
{
    var _S46 : bool;
    if(((frame_0.detail_0[i32(0)].w) > 0.5f))
    {
        _S46 = true;
    }
    else
    {
        _S46 = (frame_0.lighting_0.sky_0) == u32(4);
    }
    return _S46;
}

fn downwelling_1( y_1 : f32,  profile_0 : vec4<f32>) -> vec3<f32>
{
    return exp(vec3<f32>(min(y_1 - profile_0.w, 0.0f)) * profile_0.xyz);
}

fn atmosphere_0( ray_3 : vec3<f32>) -> vec3<f32>
{
    return environment_0(ray_3, 0.0f, frame_0.motion_0.w);
}

fn mist_0( color_3 : vec3<f32>,  delta_0 : vec3<f32>) -> vec3<f32>
{
    if((frame_0.lighting_0.sky_0) == u32(4))
    {
        return color_3 * downwelling_1(frame_0.eye_0.y - delta_0.y, frame_0.downwelling_0);
    }
    return mix(atmosphere_0(- normalize(delta_0)), color_3, vec3<f32>(exp(-0.00031000000308267772f * dot(delta_0, delta_0))));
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
fn shadeRigid( _S47 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> pixelOutput_0
{
    var _S48 : Surface_0 = Surface_0( clip_1, _S47.point_2, _S47.normal_2, _S47.paint_3, _S47.station_1, _S47.transfer_1 );
    var _S49 : vec3<f32> = _S47.normal_2.xyz;
    if(((dot(_S49, _S49)) < 9.999999960041972e-13f))
    {
        discard;
    }
    var _S50 : vec3<f32> = shadeMaterial_0(_S48, frame_0.eye_0.xyz, vec4<f32>(0.0f), frame_0.motion_0.w);
    var _S51 : f32;
    if(publishesDepth_0())
    {
        _S51 = - clip_1.w;
    }
    else
    {
        _S51 = 0.0f;
    }
    var _S52 : pixelOutput_0 = pixelOutput_0( vec4<f32>(mist_0(_S50, frame_0.eye_0.xyz - _S47.point_2.xyz), _S51) );
    return _S52;
}
