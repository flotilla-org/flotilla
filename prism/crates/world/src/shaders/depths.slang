// RGB attenuation per metre and the unattenuated height in metres.
float3 downwelling(float y, float4 profile) {
    return exp(min(y-profile.w,0.)*profile.xyz);
}
// Angular shape of the diffuse field, before attenuation by depth.
float3 submergedField(float3 ray) {
    float up=.5+.5*ray.y;
    return lerp(float3(.010,.062,.115),float3(.30,.86,1.05),up*up*up);
}
