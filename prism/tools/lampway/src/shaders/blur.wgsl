@binding(2) @group(2) var depths_0 : texture_2d<f32>;

@binding(1) @group(2) var image_0 : texture_2d<f32>;

struct Transform_std140_0
{
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
};

struct Shutter_std140_0
{
    @align(16) before_0 : Transform_std140_0,
    @align(16) carried_0 : Transform_std140_0,
    @align(16) size_0 : vec4<f32>,
};

@binding(0) @group(2) var<uniform> shutter_0 : Shutter_std140_0;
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

fn prismMotion_0( pixel_0 : vec2<f32>,  size_1 : vec2<f32>,  axial_0 : f32,  isolation_0 : f32,  x_1 : vec4<f32>,  y_1 : vec4<f32>,  z_1 : vec4<f32>,  w_1 : vec4<f32>) -> vec4<f32>
{
    var _S3 : vec2<f32> = pixel_0 / size_1 * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f);
    var _S4 : vec4<f32> = x_1 * vec4<f32>(_S3.x) + y_1 * vec4<f32>(_S3.y) + z_1 * vec4<f32>(axial_0) + w_1;
    var _S5 : f32 = _S4.w;
    if((_S5 <= 9.99999997475242708e-07f))
    {
        return vec4<f32>(0.0f, 0.0f, axial_0, isolation_0);
    }
    return vec4<f32>(clamp((_S3 - _S4.xy / vec2<f32>(_S5)) * size_1 * vec2<f32>(0.5f, -0.5f), vec2<f32>(-65504.0f), vec2<f32>(65504.0f)), axial_0, isolation_0);
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

struct pixelOutput_0
{
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @location(0) ndc_2 : vec2<f32>,
};

@fragment
fn motion( _S6 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var _S7 : vec2<f32> = clip_2.xy;
    var _S8 : vec3<i32> = vec3<i32>(vec2<i32>(_S7), i32(0));
    var _S9 : f32 = (textureLoad((depths_0), ((_S8)).xy, ((_S8)).z)).x;
    var _S10 : f32 = saturate((textureLoad((image_0), ((_S8)).xy, ((_S8)).z)).w);
    if((shutter_0.size_0.z) != 0.0f)
    {
        if((shutter_0.size_0.w) == 0.0f)
        {
            var _S11 : pixelOutput_0 = pixelOutput_0( vec4<f32>(0.0f, 0.0f, _S9, 0.0f) );
            return _S11;
        }
        var _S12 : bool;
        if((_S10 > 0.5f))
        {
            _S12 = (_S9 > 0.0f);
        }
        else
        {
            _S12 = false;
        }
        if(_S12)
        {
            var _S13 : pixelOutput_0 = pixelOutput_0( prismMotion_0(_S7, shutter_0.size_0.xy, _S9, _S10, shutter_0.carried_0.x_0, shutter_0.carried_0.y_0, shutter_0.carried_0.z_0, shutter_0.carried_0.w_0) );
            return _S13;
        }
        if((shutter_0.size_0.z) == 1.0f)
        {
            var _S14 : pixelOutput_0 = pixelOutput_0( vec4<f32>(0.0f) );
            return _S14;
        }
        var _S15 : pixelOutput_0 = pixelOutput_0( prismMotion_0(_S7, shutter_0.size_0.xy, _S9, 0.0f, shutter_0.before_0.x_0, shutter_0.before_0.y_0, shutter_0.before_0.z_0, shutter_0.before_0.w_0) );
        return _S15;
    }
    var _S16 : Transform_std140_0 = frame_0.inverseCamera_0;
    var _S17 : vec4<f32> = Transform_apply_0(&(_S16), vec4<f32>(_S6.ndc_2, 0.5f, 1.0f));
    var _S18 : vec3<f32> = _S17.xyz / vec3<f32>(_S17.w) - frame_0.eye_0.xyz;
    var p_1 : vec3<f32> = frame_0.eye_0.xyz + _S18 / vec3<f32>(max(dot(_S18, vec3<f32>(frame_0.camera_0.x_0.w, frame_0.camera_0.y_0.w, frame_0.camera_0.z_0.w)), 9.9999997473787516e-06f)) / vec3<f32>(max(_S9, 0.00019999999494757503f));
    var p_2 : vec3<f32>;
    if((_S10 > 0.5f))
    {
        var _S19 : Transform_std140_0 = shutter_0.carried_0;
        var _S20 : vec4<f32> = Transform_apply_0(&(_S19), vec4<f32>(p_1, 1.0f));
        p_2 = _S20.xyz;
    }
    else
    {
        p_2 = p_1;
    }
    var _S21 : Transform_std140_0 = shutter_0.before_0;
    var _S22 : vec4<f32> = Transform_apply_0(&(_S21), vec4<f32>(p_2, 1.0f));
    var _S23 : f32 = _S22.w;
    if((_S23 < 0.019999999552965164f))
    {
        var _S24 : pixelOutput_0 = pixelOutput_0( vec4<f32>(0.0f, 0.0f, _S9, _S10) );
        return _S24;
    }
    var move_0 : vec2<f32> = (_S6.ndc_2 - _S22.xy / vec2<f32>(_S23)) * vec2<f32>(0.5f, -0.5f) * shutter_0.size_0.xy * vec2<f32>(shutter_0.size_0.w);
    var _S25 : pixelOutput_0 = pixelOutput_0( vec4<f32>(move_0 * vec2<f32>(min(1.0f, 56.0f / max(length(move_0), 9.9999997473787516e-05f))), _S9, _S10) );
    return _S25;
}
