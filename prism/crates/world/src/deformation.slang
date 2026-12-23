// Resolve local deformation before applying the world-space offset.
// Keep the encoding in sync with deformation.rs and the profile with tyre.rs.
[ForceInline]
void deformPart(inout float4 p, inout float4 n, float3 axle, float x) {
    let loaded=p.w>=64.;
    p.w=select(loaded,p.w-64.,p.w);
    if((loaded | (p.w==22.)) & (p.y<-.27)) {
        let radial=p.xyz-axle*x;
        let radius=length(radial);
        let down=-radial.y/radius;
        let lift=max(.355*down-.342,0.);
        let flex=saturate((radius-.269)/.060);
        p.y+=lift*flex;
        p.xyz+=axle*(x*2.5*lift*flex);
        let tangent=float3(0.,1.,0.)+radial*(down/radius);
        if(lift>0.) n.xyz=normalize(n.xyz+tangent*(n.y*flex*.355/radius));
    }
}
