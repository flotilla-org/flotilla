#version 330

struct _Array_std140_vector_float_4_4
{
    vec4 data[4];
};

struct _Array_std140_vector_float_4_3
{
    vec4 data[3];
};

layout(std140) uniform RectUniforms_std140
{
    vec2 viewport_size;
    float opacity;
    float sample_is_surface;
    _Array_std140_vector_float_4_4 texture_sample_channel_map;
    vec2 texture_size;
    vec2 xform_scale;
    _Array_std140_vector_float_4_3 xform;
    float surface_flip_y;
} u;

uniform sampler2D SPIRV_Cross_Combinedt_colors_color;

#ifdef GL_ARB_shader_draw_parameters
#define SPIRV_Cross_BaseVertex gl_BaseVertexARB
#else
uniform int SPIRV_Cross_BaseVertex;
#endif
flat in float v7;
in vec2 v0;
flat in float v6;
flat in float v5;
flat in vec2 v4;
in vec2 v1;
in float v3;
in vec4 v2;
layout(location = 0) out vec4 entryPointParam_fs_main;

void main()
{
    vec4 albedo = vec4(1.0);
    if (v7 < 1.0)
    {
        vec4 _sampled = texture(SPIRV_Cross_Combinedt_colors_color, v0);
        vec4 raw = (((u.texture_sample_channel_map.data[0] * _sampled.x) + (u.texture_sample_channel_map.data[1] * _sampled.y)) + (u.texture_sample_channel_map.data[2] * _sampled.z)) + (u.texture_sample_channel_map.data[3] * _sampled.w);
        if (u.sample_is_surface > 0.5)
        {
            albedo = raw;
            if (raw.w > 9.9999997473787516355514526367188e-05)
            {
                vec4 _392 = albedo;
                vec3 _397 = _392.xyz / vec3(_392.w);
                vec4 _690 = _392;
                _690.x = _397.x;
                _690.y = _397.y;
                _690.z = _397.z;
                albedo = _690;
            }
        }
        else
        {
            float _603 = raw.x;
            float _611;
            if (_603 < 0.0404482372105121612548828125)
            {
                _611 = _603 * 0.077399380505084991455078125;
            }
            else
            {
                _611 = pow((_603 + 0.054999999701976776123046875) * 0.947867333889007568359375, 2.400000095367431640625);
            }
            float _605 = raw.y;
            float _623;
            if (_605 < 0.0404482372105121612548828125)
            {
                _623 = _605 * 0.077399380505084991455078125;
            }
            else
            {
                _623 = pow((_605 + 0.054999999701976776123046875) * 0.947867333889007568359375, 2.400000095367431640625);
            }
            float _607 = raw.z;
            float _635;
            if (_607 < 0.0404482372105121612548828125)
            {
                _635 = _607 * 0.077399380505084991455078125;
            }
            else
            {
                _635 = pow((_607 + 0.054999999701976776123046875) * 0.947867333889007568359375, 2.400000095367431640625);
            }
            albedo = vec4(_611, _623, _635, raw.w);
        }
    }
    float _451 = 2.0 * v6;
    float _452 = isnan(0.001000000047497451305389404296875) ? _451 : (isnan(_451) ? 0.001000000047497451305389404296875 : max(_451, 0.001000000047497451305389404296875));
    float border_t;
    if (v5 > 0.0)
    {
        float _472 = v3 - v5;
        float _473 = isnan(0.0) ? _472 : (isnan(_472) ? 0.0 : max(_472, 0.0));
        vec2 _652 = (abs(v1) - ((v4 - vec2(2.0 * v6)) - vec2(v5))) + vec2(_473);
        bvec2 _717 = isnan(_652);
        bvec2 _718 = isnan(vec2(0.0));
        vec2 _719 = max(_652, vec2(0.0));
        vec2 _720 = vec2(_717.x ? vec2(0.0).x : _719.x, _717.y ? vec2(0.0).y : _719.y);
        border_t = smoothstep(0.0, _452, length(vec2(_718.x ? _652.x : _720.x, _718.y ? _652.y : _720.y)) - _473);
    }
    else
    {
        border_t = 1.0;
    }
    if (border_t < 0.001000000047497451305389404296875)
    {
        discard;
    }
    bool _312;
    if (v3 > 0.0)
    {
        _312 = true;
    }
    else
    {
        _312 = v6 > 0.75;
    }
    float corner_t;
    if (_312)
    {
        vec2 _661 = (abs(v1) - (v4 - vec2(2.0 * v6))) + vec2(v3);
        bvec2 _722 = isnan(_661);
        bvec2 _723 = isnan(vec2(0.0));
        vec2 _724 = max(_661, vec2(0.0));
        vec2 _725 = vec2(_722.x ? vec2(0.0).x : _724.x, _722.y ? vec2(0.0).y : _724.y);
        corner_t = 1.0 - smoothstep(0.0, _452, length(vec2(_723.x ? _661.x : _725.x, _723.y ? _661.y : _725.y)) - v3);
    }
    else
    {
        corner_t = 1.0;
    }
    vec4 result = albedo * v2;
    if (v7 > 0.0)
    {
        _312 = v7 < 1.0;
    }
    else
    {
        _312 = false;
    }
    if (_312)
    {
        vec3 _548 = mix(albedo.xyz, v2.xyz, vec3(v7));
        vec4 _695 = result;
        _695.x = _548.x;
        _695.y = _548.y;
        _695.z = _548.z;
        result = _695;
    }
    vec4 _701 = result;
    _701.w = _701.w * ((u.opacity * corner_t) * border_t);
    result = _701;
    entryPointParam_fs_main = _701;
}

