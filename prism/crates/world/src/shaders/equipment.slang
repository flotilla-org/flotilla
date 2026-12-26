// Rows of 12 float4s for legacy receivers, then local contact surfaces.
// equipmentFinish.w is the number of legacy rows, including the world.
[[vk::binding(5,0)]] StructuredBuffer<float4> contactWords;

float panelContact(float handle,float2 p) {
    uint base=uint(round(frame.equipmentFinish.w))*12u+uint(round(-handle))-1u;
    uint count=uint(contactWords[base].x);
    float shade=0.;
    for(uint i=0;i<count;i++) {
        let bounds=contactWords[base+1u+2u*i];
        let edge=max(abs(p-bounds.xy)-bounds.zw,0.);
        let height=contactWords[base+2u+2u*i].x;
        shade=max(shade,.61*exp2(-dot(edge,edge)/max(1.,height*height*.35)));
    }
    return 1.-shade;
}

// Approximate the loss of incident light near a raised control. Distances
// are measured on the panel, independent of the rendered camera and scale.
float deckContact(uint receiver,float2 p,float3 r) {
    float shade=0.;
    // Sweep over the grip profile in model.js, from the lower lip to the crown.
    let ray=r.xz/max(.25,r.y);
    let invLength=1./max(.0001,dot(ray,ray));
    [unroll] for(int i=0;i<5;i++) {
        let cap=contactWords[receiver*12u+uint(i)];
        let q=p-cap.xy;
        if(cap.z>0. && all(abs(q)<cap.zw+50.)) {
            let edge=max(abs(q)-cap.zw,0.);
            let h=clamp(-dot(q,ray)*invLength,4.25,10.35);
            let projected=max(abs(q+h*ray)-cap.zw,0.);
            shade=max(shade,.20*exp2(-dot(edge,edge)/8.)+.77*exp2(-dot(projected,projected)/6.));
        }
    }
    [unroll] for(int j=0;j<4;j++) {
        let dial=contactWords[receiver*12u+uint(5+j)];
        let d=max(0.,length(p-dial.xy)-dial.z);
        if(dial.w>0.) shade=max(shade,.35*exp2(-d*8./dial.w));
    }
    return 1.-shade;
}

float bankContact(uint receiver,float2 p) {
    float shade=0.;
    [unroll] for(int i=0;i<2;i++) {
        let grid=contactWords[receiver*12u+uint(9+i)];
        if(all(abs(grid.zw)>0.)) {
            let extent=i==0 ? contactWords[receiver*12u+uint(11)].xy : contactWords[receiver*12u+uint(11)].zw;
            let q=p-grid.xy;
            let nearest=clamp(round(q/grid.zw),0.,3.)*grid.zw;
            let edge=max(abs(q-nearest)-extent,0.);
            shade=max(shade,.47*exp2(-dot(edge,edge)/26.));
        }
    }
    return 1.-shade;
}

// Some parts pack local millimetres or UVs in paint. Return the decoded
// linear diffuse response and reflection blur for world-space lighting.
float3 equipment(Surface s,float3 r,float shadow,out float4 response,float pixelHeight) {
    response=float4(0.,0.,0.,.12);
    let tag=s.point.w;
    let light=.8+.2*shadow;
    if(tag>MatPlate-.5) {
        let p=s.paint.xyz;
        let finishId=s.paint.w;
        let receiver=uint(round(s.station.x));
        float occlusion=1.;
        if(finishId < -.5) occlusion=panelContact(finishId,p.xz);
        else if(finishId < .5) occlusion=deckContact(receiver,p.xz,r);
        else if(finishId < 1.5) occlusion=bankContact(receiver,p.xz);
        if(finishId>1.5) {
            let up=saturate(s.normal.y);
            let diffuse=finishId>3.5 ? float3(.36,.40,.44) :
                finishId>2.5 ? float3(.021,.022,.024) : float3(.15,.15,.163);
            response=float4(diffuse*occlusion,.13);
            let soft=fittedPanel(p,r,PANELS[0],.54,frame.equipmentFinish.z);
            return light*occlusion*(.28+.72*up)*(diffuse+.14*soft);
        }
        let grain=float(cellHash(int2(int(floor(p.z*4.)),0))>>8)/16777216.;
        // Fade subpixel brushing at distance, including the wide stage camera.
        let detail=smoothstep(.08,.35,s.clip.w*.001/pixelHeight);
        let weights=frame.equipmentFinish.xy;
        let strength=max(weights.x,weights.y);
        let paint=finishId>.5 ? float3(.042,.046,.049) : float3(.021,.024,.027);
        var layer=float4(paint,.5);
        if(strength>0.) layer=surface(p,paint,float2(strength,weights.y));
        let blur=lerp(.84*s.normal.w+.055*(grain-.5)*detail,layer.a,weights.x);
        response=float4(layer.rgb*occlusion,max(.035,blur*.2));
        let key=fittedPanel(p,r,PANELS[0],blur,frame.equipmentFinish.z);
        let rim=fittedPanel(p,r,PANELS[1],blur,frame.equipmentFinish.z);
        let strip=fittedPanel(p,r,PANELS[2],blur,frame.equipmentFinish.z);
        let fill=fittedPanel(p,r,PANELS[3],blur,frame.equipmentFinish.z);
        if(strength>0.) {
            let softbox=finishId>.5 ? float3(.155,.14,.12)*key+float3(.48,.54,.61)*rim+.48*strip+.09*fill :
                float3(.26,.24,.21)*key+float3(.88,.99,1.15)*rim+.91*strip+.11*fill;
            return light*occlusion*(layer.rgb+softbox*lerp(float3(1.),float3(.37,.27,.18),weights.x)
                *lerp(float3(1.),float3(.12,.75,1.),weights.y));
        }
        if(finishId>.5) {
            return light*occlusion*(float3(.042,.046,.049)+float3(.155,.14,.12)*key
                +float3(.48,.54,.61)*rim+.48*strip+.09*fill);
        }
        return light*occlusion*(float3(.021,.024,.027)+float3(.26,.24,.21)*key
            +float3(.88,.99,1.15)*rim+.91*strip+.11*fill);
    }
    if(tag>MatPad-.5 || (tag>MatCue-.5 && tag<MatCue+.5)) {
        // Fit a broad emitting area below a pigmented scattering cap.
        // Keep the bounce on the unlit cap separate from LED power.
        let uv=abs(s.paint.xy*2.-1.);
        let scatter=1.-diffuserEdge(uv,.60,1.);
        let up=saturate(s.normal.y);
        if(tag>MatPad-.5) {
            let core=exp(-2.*dot(uv,uv));
            let silicone=float3(.137,.152,.205)*(.95+.05*shadow)*(.48+.52*up);
            response=float4(.137,.152,.205,.14);
            return silicone+float3(.054,.075,.28)*s.paint.w*(.5+.21*scatter+.29*core);
        }
        let amber=float3(.44,.22,.1)*(.95+.05*shadow)*(.48+.52*up);
        response=float4(.44,.22,.1,.16);
        return amber+float3(.55,.16,.070)*s.paint.w*(.52+.48*scatter);
    }
    if(tag>MatLamp-.5) {
        response=float4(s.paint.rgb*.57+.045,.12);
        return light*(s.paint.rgb*.57+.045)+float3(.85,.46,.052)*s.paint.w;
    }
    let metal=saturate(tag-MatPanel);
    if(tag>MatAlloy) {
        // The fluted sides see the lights reflected off the horizontal plate.
        let p=float3(s.paint.x, r.y<0. ? 2.*88.9-s.paint.y : s.paint.y, s.paint.z);
        let ray=float3(r.x,abs(r.y),r.z);
        let key=fittedPanel(p,ray,PANELS[0],.24,frame.equipmentFinish.z);
        let rim=fittedPanel(p,ray,PANELS[1],.22,frame.equipmentFinish.z);
        let strip=fittedPanel(p,ray,PANELS[2],.19,frame.equipmentFinish.z);
        let fill=fittedPanel(p,ray,PANELS[3],.26,frame.equipmentFinish.z);
        let bounce=lerp(.34,1.,smoothstep(-.12,.12,r.y));
        let radiance=float3(1.8,1.64,1.36)*key+float3(2.3,2.7,3.1)*rim+1.65*strip+.8*fill;
        response=float4(.060,.061,.063,.045);
        return light*float3(.571,.584,.597)*(.105+bounce*radiance);
    }
    let key=pow(saturate(dot(r,normalize(float3(-.6,.8,-.3)))),10.);
    let rim=pow(saturate(dot(r,normalize(float3(.65,.5,.9)))),18.);
    let fill=pow(saturate(dot(r,normalize(float3(.6,.6,-.9)))),14.);
    let strip=pow(abs(dot(r,normalize(float3(.87,.0,.5)))),10./s.normal.w);
    let env=.105+key+1.4*rim+.6*fill+1.8*strip;
    // Indexed finishes share the contact buffer's local address space.
    float4 pigment=s.paint;
    if(all(pigment.rgb < -.5)) {
        uint word=uint(round(frame.equipmentFinish.w))*12u+uint(round(pigment.w));
        pigment=contactWords[word];
    }
    let material=metallicWorkflow(pigment.rgb,metal);
    let diffuse=material.diffuse*(.32+.62*saturate(s.normal.y));
    response=float4(material.diffuse,max(.04,s.normal.w*.23));
    return light*(diffuse+material.f0*env)+pigment.rgb*pigment.w;
}
