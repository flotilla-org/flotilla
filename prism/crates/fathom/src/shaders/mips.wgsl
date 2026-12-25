@binding(0) @group(0) var above_0 : texture_2d<f32>;

@binding(1) @group(0) var below_0 : texture_storage_2d<rgba16float, write>;

@compute
@workgroup_size(8, 8, 1)
fn halve(@builtin(global_invocation_id) id_0 : vec3<u32>)
{
    var _S1 : vec2<u32> = id_0.xy;
    var p_0 : vec3<i32> = vec3<i32>(vec2<i32>(_S1) * vec2<i32>(i32(2)), i32(0));
    var _S2 : vec3<i32> = p_0 + vec3<i32>(i32(1), i32(0), i32(0));
    var _S3 : vec3<i32> = p_0 + vec3<i32>(i32(0), i32(1), i32(0));
    var _S4 : vec3<i32> = p_0 + vec3<i32>(i32(1), i32(1), i32(0));
    textureStore((below_0), (_S1), (vec4<f32>(0.25f) * ((textureLoad((above_0), ((p_0)).xy, ((p_0)).z)) + (textureLoad((above_0), ((_S2)).xy, ((_S2)).z)) + (textureLoad((above_0), ((_S3)).xy, ((_S3)).z)) + (textureLoad((above_0), ((_S4)).xy, ((_S4)).z)))));
    return;
}
