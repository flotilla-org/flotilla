// Linear reflectance before lighting. The dielectric end has 4% normal
// incidence reflectance. A pure conductor has no diffuse contribution.
struct Reflectance { float3 f0; float3 diffuse; }
Reflectance metallicWorkflow(float3 base,float metal) {
    return Reflectance(lerp(float3(.04),base,metal),base*(1.-metal));
}

// Split the Fresnel term into integrated scale and grazing bias. The
// arguments are GGX table amplitudes in Studio and (1, Schlick) for a ray.
float3 fresnelResponse(Reflectance material,float2 weights) {
    return material.f0*weights.x+(1.-material.f0)*weights.y;
}

float3 reflectedRay(Reflectance material,float cosine) {
    return fresnelResponse(material,float2(1.,pow(1.-cosine,5.)));
}

// Limit the extra lobe width due to normal variation within one pixel.
float normalVariance(float3 n,float scale,float limit) {
    let dx=ddx(n);
    let dy=ddy(n);
    return min(limit,scale*(dot(dx,dx)+dot(dy,dy)));
}

// Unsigned distances measured in half extents from the centre of an emitting cap.
float diffuserEdge(float2 uv,float inner,float outer) {
    return smoothstep(inner,outer,max(uv.x,uv.y));
}

// Key, rim, strip and fill in Studio millimetres.
struct Panel { float3 centre; float2 size; float3 studio; float3 club; }
static const Panel PANELS[4] = {
    Panel(float3(-280,480,130),float2(360,240),3.2*float3(1,.91,.76),.52*float3(.28,.32,1)),
    Panel(float3(230,290,-330),float2(460,45),3.7*float3(.74,.86,1),3.8*float3(1,.025,.13)),
    Panel(float3(-320,220,-170),float2(320,24),float3(1.8),3.6*float3(.012,.62,1)),
    Panel(float3(180,290,320),float2(400,220),float3(.85,.92,1),.55*float3(.39,.18,1))};

// Build the same light plane for LTC integration and reflected ray hits.
// Prism's equipment coordinates reverse Z before shading.
struct LightPlane { float3 centre; float3 axis; float3 right; float3 up; }
LightPlane panelPlane(Panel light,float zSign) {
    let centre=light.centre*float3(1.,1.,zSign);
    let axis=normalize(centre-float3(0.,99.,8.*zSign));
    let right=normalize(cross(float3(0.,1.,0.),axis));
    return LightPlane(centre,axis,right,cross(axis,right));
}

// The panel spectra are linear. LTC integrates absolute radiance, while
// the world fit already includes the neutral panel's power and solid angle.
float3 panelFlux(Panel light,float club) {
    return lerp(light.studio,light.club,club);
}

float3 panelRadiance(Panel light,float club) {
    return panelFlux(light,club)*318309.886/(light.size.x*light.size.y);
}

float3 fittedPanel(float3 p,float3 r,Panel light,float blur,float club) {
    let plane=panelPlane(light,-1.);
    let t=dot(plane.centre-p,plane.axis)/max(.01,dot(r,plane.axis));
    let q=p+r*t-plane.centre;
    let d=abs(float2(dot(q,plane.right),dot(q,plane.up)))-.5*light.size;
    let width=max(1.,blur*t);
    let weight=1.-smoothstep(-width,width,d);
    let footprint=weight.x*weight.y*saturate(t*.01);
    if(club==0.) return float3(footprint);
    return footprint*(panelFlux(light,club)/light.studio);
}
