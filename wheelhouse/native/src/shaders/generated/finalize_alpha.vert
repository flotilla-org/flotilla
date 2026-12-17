#version 330
#ifdef GL_ARB_shader_draw_parameters
#extension GL_ARB_shader_draw_parameters : enable
#endif

#ifdef GL_ARB_shader_draw_parameters
#define SPIRV_Cross_BaseVertex gl_BaseVertexARB
#else
uniform int SPIRV_Cross_BaseVertex;
#endif
out vec2 v0;

void main()
{
    uint _19 = uint(gl_VertexID - SPIRV_Cross_BaseVertex);
    float _103;
    if ((_19 >> uint(1)) != 0u)
    {
        _103 = 1.0;
    }
    else
    {
        _103 = 0.0;
    }
    float _104;
    if ((_19 & 1u) != 0u)
    {
        _104 = 0.0;
    }
    else
    {
        _104 = 1.0;
    }
    vec2 _119 = vec2(_103, _104);
    gl_Position = vec4((2.0 * _119.x) - 1.0, 1.0 - (2.0 * _119.y), 0.0, 1.0);
    v0 = _119;
}

