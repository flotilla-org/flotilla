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
struct Surface_0
{
     clip_0 : vec4<f32>,
     point_0 : vec4<f32>,
     normal_0 : vec4<f32>,
     paint_0 : vec4<f32>,
     station_0 : vec2<f32>,
     transfer_0 : vec4<f32>,
};

fn ghostColor_0( s_0 : Surface_0) -> vec4<f32>
{
    var _S1 : vec3<f32> = normalize(s_0.normal_0.xyz);
    return vec4<f32>(s_0.paint_0.xyz * vec3<f32>((0.40000000596046448f + 0.64999997615814209f * saturate(dot(_S1, frame_0.sun_0.xyz)) + pow(1.0f - saturate(abs(dot(_S1, normalize(frame_0.eye_0.xyz - s_0.point_0.xyz)))), 2.0f) * 1.2999999523162842f + s_0.paint_0.w)), 0.0f);
}

struct Covered_0
{
    @location(0) color_0 : vec4<f32>,
    @builtin(sample_mask) mask_0 : u32,
};

struct pixelInput_0
{
    @location(0) point_1 : vec4<f32>,
    @location(1) normal_1 : vec4<f32>,
    @location(2) paint_1 : vec4<f32>,
    @location(3) station_1 : vec2<f32>,
    @location(4) transfer_1 : vec4<f32>,
};

@fragment
fn guide( _S2 : pixelInput_0, @builtin(position) clip_1 : vec4<f32>) -> Covered_0
{
    var _S3 : Surface_0 = Surface_0( clip_1, _S2.point_1, _S2.normal_1, _S2.paint_1, _S2.station_1, _S2.transfer_1 );
    var result_0 : Covered_0;
    var _S4 : f32 = _S2.point_1.w - 15.0f;
    var _S5 : f32 = _S2.normal_1.w;
    var samples_0 : f32;
    if((_S5 < 0.0f))
    {
        var cell_0 : vec2<u32> = (vec2<u32>(clip_1.xy) & (vec2<u32>(u32(1))));
        var _S6 : u32 = cell_0.y;
        samples_0 = floor(-1.0f - _S5 + (f32((((cell_0.x) ^ (_S6))) * u32(2) + _S6) + 0.5f) * 0.25f);
    }
    else
    {
        samples_0 = _S4;
    }
    var _S7 : u32;
    if((samples_0 < 0.5f))
    {
        _S7 = u32(0);
    }
    else
    {
        if((samples_0 < 1.5f))
        {
            _S7 = u32(1);
        }
        else
        {
            if((samples_0 < 2.5f))
            {
                _S7 = u32(9);
            }
            else
            {
                if((samples_0 < 3.5f))
                {
                    _S7 = u32(13);
                }
                else
                {
                    _S7 = u32(15);
                }
            }
        }
    }
    result_0.mask_0 = _S7;
    result_0.color_0 = ghostColor_0(_S3);
    return result_0;
}
