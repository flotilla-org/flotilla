struct Body_std430_0
{
    @align(16) a_0 : vec4<f32>,
    @align(16) b_0 : vec4<f32>,
    @align(16) c_0 : vec4<f32>,
    @align(16) d_0 : vec4<f32>,
    @align(16) x_0 : vec4<f32>,
    @align(16) y_0 : vec4<f32>,
    @align(16) z_0 : vec4<f32>,
    @align(16) w_0 : vec4<f32>,
    @align(16) options_0 : vec4<f32>,
};

@binding(0) @group(0) var<storage, read> bodies_0 : array<Body_std430_0>;

struct Projected_0
{
    @builtin(position) p_0 : vec4<f32>,
    @interpolate(flat) @location(0) body_0 : u32,
};

struct vertexInput_0
{
    @location(0) point_0 : vec4<f32>,
};

@vertex
fn project( _S1 : vertexInput_0, @builtin(instance_index) id_0 : u32) -> Projected_0
{
    var result_0 : Projected_0;
    result_0.p_0 = bodies_0[id_0].a_0 * vec4<f32>(_S1.point_0.x) + bodies_0[id_0].b_0 * vec4<f32>(_S1.point_0.y) + bodies_0[id_0].c_0 * vec4<f32>(_S1.point_0.z) + bodies_0[id_0].d_0;
    result_0.body_0 = id_0;
    return result_0;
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
    @location(0) output_0 : vec4<f32>,
};

struct pixelInput_0
{
    @interpolate(flat) @location(0) body_1 : u32,
};

@fragment
fn subject( _S5 : pixelInput_0, @builtin(position) p_1 : vec4<f32>) -> pixelOutput_0
{
    var _S6 : pixelOutput_0 = pixelOutput_0( prismMotion_0(p_1.xy, bodies_0[_S5.body_1].options_0.xy, p_1.w, bodies_0[_S5.body_1].options_0.z, bodies_0[_S5.body_1].x_0, bodies_0[_S5.body_1].y_0, bodies_0[_S5.body_1].z_0, bodies_0[_S5.body_1].w_0) );
    return _S6;
}
