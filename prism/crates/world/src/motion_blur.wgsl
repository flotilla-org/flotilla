@binding(1) @group(0) var moves_0 : texture_2d<f32>;

@binding(2) @group(0) var tiles_0 : texture_2d<f32>;

@binding(0) @group(0) var image_0 : texture_2d<f32>;

@binding(3) @group(0) var smooth_clamp_0 : sampler;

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

fn bounded_0( v_1 : vec2<f32>) -> vec2<f32>
{
    var n_0 : f32 = length(v_1);
    var _S3 : vec2<f32>;
    if((n_0 > 56.03125f))
    {
        _S3 = v_1 * vec2<f32>((56.0f / n_0));
    }
    else
    {
        _S3 = v_1;
    }
    return _S3;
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
fn longest( _S4 : pixelInput_0, @builtin(position) clip_2 : vec4<f32>) -> pixelOutput_0
{
    var w_0 : u32;
    var h_0 : u32;
    {var dim = textureDimensions((moves_0));((w_0)) = dim.x;((h_0)) = dim.y;};
    var _S5 : vec2<i32> = vec2<i32>(clip_2.xy) * vec2<i32>(i32(16));
    var best_0 : vec2<f32> = vec2<f32>(0.0f);
    var j_0 : i32 = i32(0);
    loop
    {
        if((j_0 < i32(8)))
        {
        }
        else
        {
            break;
        }
        var best_1 : vec2<f32> = best_0;
        var i_0 : i32 = i32(0);
        loop
        {
            if((i_0 < i32(8)))
            {
            }
            else
            {
                break;
            }
            var _S6 : vec2<i32> = vec2<i32>(i32(1));
            var _S7 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(min(_S5 + vec2<i32>(i_0, j_0) * vec2<i32>(i32(2)) + _S6, vec2<i32>(i32(w_0), i32(h_0)) - _S6)), u32(0)));
            var _S8 : vec2<f32> = bounded_0((textureLoad((moves_0), ((_S7)).xy, ((_S7)).z)).xy);
            if(((dot(_S8, _S8)) > (dot(best_1, best_1))))
            {
                best_1 = _S8;
            }
            i_0 = i_0 + i32(1);
        }
        var _S9 : i32 = j_0 + i32(1);
        best_0 = best_1;
        j_0 = _S9;
    }
    var _S10 : pixelOutput_0 = pixelOutput_0( vec4<f32>(best_0, 0.0f, 0.0f) );
    return _S10;
}

struct pixelOutput_1
{
    @location(0) output_1 : vec4<f32>,
};

struct pixelInput_1
{
    @location(0) ndc_3 : vec2<f32>,
};

@fragment
fn spread( _S11 : pixelInput_1, @builtin(position) clip_3 : vec4<f32>) -> pixelOutput_1
{
    var w_1 : u32;
    var h_1 : u32;
    {var dim = textureDimensions((tiles_0));((w_1)) = dim.x;((h_1)) = dim.y;};
    var best_2 : vec2<f32> = vec2<f32>(0.0f);
    var j_1 : i32 = i32(-3);
    loop
    {
        if((j_1 <= i32(3)))
        {
        }
        else
        {
            break;
        }
        var best_3 : vec2<f32> = best_2;
        var i_1 : i32 = i32(-3);
        loop
        {
            if((i_1 <= i32(3)))
            {
            }
            else
            {
                break;
            }
            var _S12 : vec2<i32> = vec2<i32>(clip_3.xy) + vec2<i32>(i_1, j_1);
            var _S13 : bool;
            if((any(((_S12 < vec2<i32>(i32(0)))))))
            {
                _S13 = true;
            }
            else
            {
                _S13 = ((_S12.x) >= i32(w_1));
            }
            var _S14 : bool;
            if(_S13)
            {
                _S14 = true;
            }
            else
            {
                _S14 = ((_S12.y) >= i32(h_1));
            }
            if(_S14)
            {
                i_1 = i_1 + i32(1);
                continue;
            }
            var _S15 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S12), u32(0)));
            var _S16 : vec2<f32> = (textureLoad((tiles_0), ((_S15)).xy, ((_S15)).z)).xy;
            var _S17 : vec2<f32> = vec2<f32>(f32(i_1), f32(j_1)) * vec2<f32>(16.0f);
            var _S18 : f32 = length(_S16);
            var _S19 : f32 = _S18 * 0.5f + 16.0f;
            var _S20 : f32 = abs(_S17.x * _S16.y - _S17.y * _S16.x) / max(_S18, 0.0010000000474974513f);
            var _S21 : bool;
            if(((dot(_S17, _S17)) < (_S19 * _S19)))
            {
                _S21 = (_S20 < 20.0f);
            }
            else
            {
                _S21 = false;
            }
            var _S22 : bool;
            if(_S21)
            {
                _S22 = ((dot(_S16, _S16)) > (dot(best_3, best_3)));
            }
            else
            {
                _S22 = false;
            }
            var best_4 : vec2<f32>;
            if(_S22)
            {
                best_4 = _S16;
            }
            else
            {
                best_4 = best_3;
            }
            best_3 = best_4;
            i_1 = i_1 + i32(1);
        }
        var _S23 : i32 = j_1 + i32(1);
        best_2 = best_3;
        j_1 = _S23;
    }
    var _S24 : pixelOutput_1 = pixelOutput_1( vec4<f32>(best_2, 0.0f, 0.0f) );
    return _S24;
}

struct pixelOutput_2
{
    @location(0) output_2 : vec4<f32>,
};

struct pixelInput_2
{
    @location(0) ndc_4 : vec2<f32>,
};

@fragment
fn gather( _S25 : pixelInput_2, @builtin(position) clip_4 : vec4<f32>) -> pixelOutput_2
{
    var w0_0 : u32;
    var h0_0 : u32;
    {var dim = textureDimensions((image_0));((w0_0)) = dim.x;((h0_0)) = dim.y;};
    var _S26 : vec2<f32> = vec2<f32>(f32(w0_0), f32(h0_0));
    var _S27 : vec2<f32> = clip_4.xy;
    var _S28 : vec2<i32> = vec2<i32>(_S27);
    var _S29 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S28), u32(0)));
    var _S30 : vec4<f32> = (textureLoad((image_0), ((_S29)).xy, ((_S29)).z));
    var _S31 : vec4<f32> = (textureLoad((moves_0), ((_S29)).xy, ((_S29)).z));
    var _S32 : vec2<i32> = _S28 / vec2<i32>(i32(16));
    var _S33 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(_S32), u32(0)));
    var _S34 : vec2<f32> = (textureLoad((tiles_0), ((_S33)).xy, ((_S33)).z)).xy;
    if(((dot(_S34, _S34)) < 0.69999998807907104f))
    {
        var _S35 : pixelOutput_2 = pixelOutput_2( _S30 );
        return _S35;
    }
    var _S36 : f32 = fract(52.982917785644531f * fract(dot(_S27, vec2<f32>(0.067110560834407806f, 0.0058371499180793762f)))) - 0.5f;
    var _S37 : vec2<f32> = bounded_0(_S31.xy);
    var _S38 : f32 = length(_S37);
    var _S39 : vec3<f32> = _S30.xyz;
    var pass_0 : i32 = i32(0);
    var sum_0 : vec3<f32> = _S39;
    var weight_0 : f32 = 1.0f;
    loop
    {
        if((pass_0 < i32(2)))
        {
        }
        else
        {
            break;
        }
        var _S40 : vec2<f32>;
        if(pass_0 == i32(0))
        {
            _S40 = _S37;
        }
        else
        {
            _S40 = _S34;
        }
        var _S41 : f32 = length(_S40);
        if((_S41 < 0.5f))
        {
            pass_0 = pass_0 + i32(1);
            continue;
        }
        var i_2 : i32 = i32(0);
        var sum_1 : vec3<f32> = sum_0;
        var weight_1 : f32 = weight_0;
        loop
        {
            if((i_2 < i32(9)))
            {
            }
            else
            {
                break;
            }
            var _S42 : f32 = (f32(i_2) + 0.5f + _S36) / 9.0f - 0.5f;
            var _S43 : vec2<f32> = _S27 + _S40 * vec2<f32>(_S42);
            var _S44 : vec3<i32> = vec3<i32>(vec3<u32>(vec2<u32>(clamp(vec2<i32>(_S43), vec2<i32>(i32(0)), vec2<i32>(_S26) - vec2<i32>(i32(1)))), u32(0)));
            var _S45 : vec4<f32> = (textureLoad((moves_0), ((_S44)).xy, ((_S44)).z));
            var _S46 : f32 = _S45.z;
            var _S47 : f32 = _S31.z;
            var _S48 : f32 = _S31.w;
            var _S49 : f32 = _S45.w;
            var w_2 : f32 = saturate(1.2000000476837158f + mix(_S38, length(bounded_0(_S45.xy)), saturate(0.5f + (_S46 - _S47) / max(max(_S46, _S47) * 0.079999998211860657f, 9.9999997473787516e-05f))) * 0.5f - _S41 * abs(_S42)) * (1.0f - saturate(_S48 - _S49) * 0.95999997854232788f) * (1.0f - saturate(_S49 - _S48));
            var sum_2 : vec3<f32> = sum_1 + (textureSampleLevel((image_0), (smooth_clamp_0), (_S43 / _S26), (0.0f))).xyz * vec3<f32>(w_2);
            var weight_2 : f32 = weight_1 + w_2;
            i_2 = i_2 + i32(1);
            sum_1 = sum_2;
            weight_1 = weight_2;
        }
        sum_0 = sum_1;
        weight_0 = weight_1;
        pass_0 = pass_0 + i32(1);
    }
    var _S50 : pixelOutput_2 = pixelOutput_2( vec4<f32>(sum_0 / vec3<f32>(weight_0), _S30.w) );
    return _S50;
}
