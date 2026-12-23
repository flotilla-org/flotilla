#include "../../src/shaders/lens.slang"

// The observer records the actual camera after rail aiming, including
// its inverse for picking. Its entire record must fit in the lens prefix.
[[vk::binding(0,1)]] RWStructuredBuffer<float4> observation;

[shader("compute")]
[numthreads(1,1,1)]
void observe() {
    observation[0] = frame.camera.x;
    observation[1] = frame.camera.y;
    observation[2] = frame.camera.z;
    observation[3] = frame.camera.w;
    observation[4] = frame.inverseCamera.x;
    observation[5] = frame.inverseCamera.y;
    observation[6] = frame.inverseCamera.z;
    observation[7] = frame.inverseCamera.w;
    observation[8] = frame.light.x;
    observation[9] = frame.light.y;
    observation[10] = frame.light.z;
    observation[11] = frame.light.w;
    observation[12] = frame.eye;
    observation[13] = frame.sun;
    observation[14] = frame.motion;
    observation[15] = frame.directLight;
    observation[16] = frame.groundLight;
    observation[17] = frame.skyLight;
    observation[18] = frame.rimLight;
}
