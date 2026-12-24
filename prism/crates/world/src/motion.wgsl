@binding(1) @group(0) var distances_0 : texture_2d<f32>;

struct Reproject_std140_0
{
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
    @align(16) options_0 : vec4<f32>,
};

@binding(0) @group(0) var<uniform> params_0 : Reproject_std140_0;
@binding(2) @group(0) var subjects_0 : texture_2d<f32>;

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

fn prismMotion_0( pixel_0 : vec2<f32>,  size_0 : vec2<f32>,  axial_0 : f32,  isolation_0 : f32,  x_1 : vec4<f32>,  y_1 : vec4<f32>,  z_1 : vec4<f32>,  w_1 : vec4<f32>) -> vec4<f32>
{
    var _S2 : vec2<f32> = pixel_0 / size_0 * vec2<f32>(2.0f, -2.0f) + vec2<f32>(-1.0f, 1.0f);
    var _S3 : vec4<f32> = x_1 * vec4<f32>(_S2.x) + y_1 * vec4<f32>(_S2.y) + z_1 * vec4<f32>(axial_0) + w_1;
    var _S4 : f32 = _S3.w;
    if((_S4 <= 9.99999997475242708e-07f))
    {
        return vec4<f32>(0.0f, 0.0f, axial_0, isolation_0);
    }
    return vec4<f32>(clamp((_S2 - _S3.xy / vec2<f32>(_S4)) * size_0 * vec2<f32>(0.5f, -0.5f), vec2<f32>(-65504.0f), vec2<f32>(65504.0f)), axial_0, isolation_0);
}

struct pixelOutput_0
{
    @location(0) output_1 : vec4<f32>,
};

@fragment
fn velocity(@builtin(position) p_0 : vec4<f32>) -> pixelOutput_0
{
    var _S5 : vec2<f32> = p_0.xy;
    var _S6 : vec3<i32> = vec3<i32>(vec2<i32>(_S5), i32(0));
    var _S7 : f32 = (textureLoad((distances_0), ((_S6)).xy, ((_S6)).z)).x;
    var _S8 : vec4<f32> = vec4<f32>(0.0f, 0.0f, _S7, 0.0f);
    if((params_0.options_0.w) == 0.0f)
    {
        var _S9 : pixelOutput_0 = pixelOutput_0( _S8 );
        return _S9;
    }
    var _S10 : bool;
    if((params_0.options_0.z) != 0.0f)
    {
        _S10 = (_S7 > 0.0f);
    }
    else
    {
        _S10 = false;
    }
    if(_S10)
    {
        var _S11 : vec4<f32> = (textureLoad((subjects_0), ((_S6)).xy, ((_S6)).z));
        var _S12 : f32 = _S11.z;
        if((_S12 > 0.0f))
        {
            _S10 = ((abs(i32((pack2x16float(vec2f((_S12),0.0)))) - i32((pack2x16float(vec2f((_S7),0.0)))))) <= i32(1));
        }
        else
        {
            _S10 = false;
        }
        if(_S10)
        {
            var _S13 : pixelOutput_0 = pixelOutput_0( vec4<f32>(_S11.xy, _S7, saturate(_S11.w)) );
            return _S13;
        }
    }
    var _S14 : pixelOutput_0 = pixelOutput_0( prismMotion_0(_S5, params_0.options_0.xy, _S7, 0.0f, params_0.x_0, params_0.y_0, params_0.z_0, params_0.w_0) );
    return _S14;
}
