//! RGB coefficients per metre. The datum describes the depth at which
//! downwelling light is unattenuated, independently of rendered geometry.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediumProfile {
    attenuation: [f32; 4],
    extinction: [f32; 4],
    scattering: [f32; 4],
}

impl Default for MediumProfile {
    fn default() -> Self {
        Self {
            attenuation: [0.30, 0.054, 0.0256, 0.],
            extinction: [0.31, 0.064, 0.038, 0.],
            scattering: [0.010, 0.013, 0.016, 0.],
        }
    }
}

impl MediumProfile {
    /// The integrated diffuse field divides by extinction minus 0.9 times
    /// attenuation along upward rays. Keep that rate strictly positive.
    pub fn new(
        datum: f32,
        attenuation: [f32; 3],
        extinction: [f32; 3],
        scattering: [f32; 3],
    ) -> Option<Self> {
        if !datum.is_finite()
            || !(0..3).all(|i| {
                let (a, e, s) = (attenuation[i], extinction[i], scattering[i]);
                a.is_finite()
                    && e.is_finite()
                    && s.is_finite()
                    && a >= 0.
                    && s >= 0.
                    && e >= s
                    && e - 0.9 * a > f32::EPSILON
            })
        {
            return None;
        }
        let pad = |[r, g, b]: [f32; 3], w| [r, g, b, w];
        Some(Self {
            attenuation: pad(attenuation, datum),
            extinction: pad(extinction, 0.),
            scattering: pad(scattering, 0.),
        })
    }

    /// Three float4s for host uniforms. The first w holds the datum.
    pub fn rows(&self) -> [[f32; 4]; 3] {
        [self.attenuation, self.extinction, self.scattering]
    }
}
