@binding(0) @group(1) var<storage, read_write> observation_0 : array<vec4<f32>>;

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
@compute
@workgroup_size(1, 1, 1)
fn observe()
{
    observation_0[i32(0)] = frame_0.camera_0.x_0;
    observation_0[i32(1)] = frame_0.camera_0.y_0;
    observation_0[i32(2)] = frame_0.camera_0.z_0;
    observation_0[i32(3)] = frame_0.camera_0.w_0;
    observation_0[i32(4)] = frame_0.inverseCamera_0.x_0;
    observation_0[i32(5)] = frame_0.inverseCamera_0.y_0;
    observation_0[i32(6)] = frame_0.inverseCamera_0.z_0;
    observation_0[i32(7)] = frame_0.inverseCamera_0.w_0;
    observation_0[i32(8)] = frame_0.light_0.x_0;
    observation_0[i32(9)] = frame_0.light_0.y_0;
    observation_0[i32(10)] = frame_0.light_0.z_0;
    observation_0[i32(11)] = frame_0.light_0.w_0;
    observation_0[i32(12)] = frame_0.eye_0;
    observation_0[i32(13)] = frame_0.sun_0;
    observation_0[i32(14)] = frame_0.motion_0;
    observation_0[i32(15)] = frame_0.directLight_0;
    observation_0[i32(16)] = frame_0.groundLight_0;
    observation_0[i32(17)] = frame_0.skyLight_0;
    observation_0[i32(18)] = frame_0.rimLight_0;
    return;
}
