// Two skew projections keep steep faces from stretching into vertical bands.
// Resolve each octave against the projected pixel size before perturbing the normal.
void mineralSurface(float3 p, float footprint, bool rock,
                    inout float3 paint, inout float3 n, inout float rough) {
    float2 a = float2(p.x + .37*p.y, p.z - .84*p.y);
    float2 b = float2(p.y - .27*p.x, p.x + .67*p.z);
    float strata = aggregateNoise(b*3.2) + .55*aggregateNoise(a*8.);
    float2 uv = a*float2(1.,1.23) + strata*.035;
    float2 cell = float2(aggregateNoise(uv*17.), aggregateNoise(b*23.));
    float2 grit = float2(aggregateNoise(uv*81.),aggregateNoise(b*103.));
    float2 dust = float2(aggregateNoise(a*326.),aggregateNoise(b*452.));
    cell *= 1.-smoothstep(.014,.065,footprint);
    grit *= 1.-smoothstep(.003,.014,footprint);
    dust *= 1.-smoothstep(.0007,.0035,footprint);
    float2 chips = .63*cell+.76*grit+.58*dust;
    float3 change = float3(chips.x, chips.y-chips.x*.4, chips.y);
    float bed = (p.y-.19*p.x+.13*p.z)*44.+strata*2.8+chips.y*.65;
    float seam = (1.-smoothstep(.02,.24,abs(sin(bed))))*(1.-smoothstep(.006,.04,footprint));
    if (rock) {
        change.y += .19*seam;
        paint *= 1.-.38*seam;
        paint += float3(.19,.16,.12)*smoothstep(.27,.55,strata+grit.y*.36)*saturate(n.y+.3);
    }
    n=normalize(n+(change-n*dot(n,change))*(rock ? .55 : .72));
    paint *= clamp(.82+.39*strata+.84*chips.x+.55*chips.y,.18,1.68);
    rough = clamp(rough+.23*chips.y,.52,.99);
}
