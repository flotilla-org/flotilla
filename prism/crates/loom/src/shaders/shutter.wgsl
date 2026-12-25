@binding(0) @group(0) var image_0 : texture_2d<f32>;

struct vertexOutput_0
{
    @builtin(position) output_0 : vec4<f32>,
};

@vertex
fn whole(@builtin(vertex_index) v_0 : u32) -> vertexOutput_0
{
    var _S1 : vertexOutput_0 = vertexOutput_0( vec4<f32>(vec2<f32>(f32((((v_0 << (u32(1)))) & (u32(2)))), f32((v_0 & (u32(2))))) * vec2<f32>(2.0f) - vec2<f32>(1.0f), 0.5f, 1.0f) );
    return _S1;
}

struct pixelOutput_0
{
    @location(0) output_1 : vec4<f32>,
};

@fragment
fn carry(@builtin(position) clip_0 : vec4<f32>) -> pixelOutput_0
{
    var _S2 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(vec2<i32>(clip_0.xy)), u32(0)));
    var _S3 : pixelOutput_0 = pixelOutput_0( (textureLoad((image_0), ((_S2)).xy, ((_S2)).z)) );
    return _S3;
}
