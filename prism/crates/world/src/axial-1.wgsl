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
@binding(0) @group(1) var samples_0 : texture_depth_2d;

struct vertexOutput_0
{
    @builtin(position) output_0 : vec4<f32>,
};

@vertex
fn cover(@builtin(vertex_index) id_0 : u32) -> vertexOutput_0
{
    var _S1 : vertexOutput_0 = vertexOutput_0( vec4<f32>(vec2<f32>(f32((((id_0 << (u32(1)))) & (u32(2)))), f32((id_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f), 0.5f, 1.0f) );
    return _S1;
}

fn Transform_apply_0( this_0 : ptr<function, Transform_std140_0>,  p_0 : vec4<f32>) -> vec4<f32>
{
    return (*this_0).x_0 * vec4<f32>(p_0.x) + (*this_0).y_0 * vec4<f32>(p_0.y) + (*this_0).z_0 * vec4<f32>(p_0.z) + (*this_0).w_0 * vec4<f32>(p_0.w);
}

fn distances_0( pixel_0 : vec4<f32>,  clearDepth_0 : f32) -> vec2<f32>
{
    var _S2 : vec2<f32> = pixel_0.xy;
    var _S3 : vec2<f32> = _S2 * frame_0.motion_0.zw * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f);
    var nearest_0 : f32 = 0.0f;
    var i_0 : i32 = i32(0);
    var sum_0 : f32 = 0.0f;
    loop
    {
        if((i_0 < i32(1)))
        {
        }
        else
        {
            break;
        }
        var _S4 : vec3<i32> = vec3<i32>(vec2<i32>(_S2), i32(0));
        var z_1 : f32 = (textureLoad((samples_0), ((_S4)).xy, ((_S4)).z));
        var inverse_0 : f32;
        if(z_1 == clearDepth_0)
        {
            inverse_0 = 0.0f;
        }
        else
        {
            var _S5 : Transform_std140_0 = frame_0.inverseCamera_0;
            var _S6 : vec4<f32> = Transform_apply_0(&(_S5), vec4<f32>(_S3, z_1, 1.0f));
            inverse_0 = max(0.0f, _S6.w);
        }
        var _S7 : f32 = max(nearest_0, inverse_0);
        var sum_1 : f32 = sum_0 + inverse_0;
        var _S8 : i32 = i_0 + i32(1);
        nearest_0 = _S7;
        i_0 = _S8;
        sum_0 = sum_1;
    }
    return vec2<f32>(nearest_0, sum_0);
}

struct pixelOutput_0
{
    @location(0) output_1 : vec2<f32>,
};

@fragment
fn forwardZ(@builtin(position) p_1 : vec4<f32>) -> pixelOutput_0
{
    var _S9 : pixelOutput_0 = pixelOutput_0( distances_0(p_1, 1.0f) );
    return _S9;
}

struct pixelOutput_1
{
    @location(0) output_2 : vec2<f32>,
};

@fragment
fn reverseZ(@builtin(position) p_2 : vec4<f32>) -> pixelOutput_1
{
    var _S10 : pixelOutput_1 = pixelOutput_1( distances_0(p_2, 0.0f) );
    return _S10;
}
