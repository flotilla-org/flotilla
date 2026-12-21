//! Vehicle paint shared by the player, standalone viewer and inspection cameras.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Livery(pub(crate) [[f32; 4]; 2]);

impl std::str::FromStr for Livery {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        fn panel(s: &str) -> Result<[f32; 4], &'static str> {
            if s == "stock" {
                return Ok([0.; 4]);
            }
            let (rgb, finish) = s.split_once('/').ok_or("expected RRGGBB/finish")?;
            let rgb = rgb.strip_prefix('#').unwrap_or(rgb);
            if rgb.len() != 6 || !rgb.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("expected six sRGB digits");
            }
            let [_, r, g, b] = u32::from_str_radix(rgb, 16).unwrap().to_be_bytes();
            let linear = |byte: u8| {
                let x = byte as f32 / 255.;
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            let code = match finish {
                "gloss" => 1.,
                "matte" => 2.,
                "alloy" => 3.,
                "wood" => 4.,
                "pearl" => 5.,
                _ => return Err("expected gloss, matte, alloy, wood or pearl"),
            };
            Ok([linear(r), linear(g), linear(b), code])
        }
        let (a, b) = s
            .split_once(',')
            .ok_or("expected two comma-separated finishes")?;
        Ok(Self([panel(a.trim())?, panel(b.trim())?]))
    }
}

impl Livery {
    pub(crate) fn configured() -> Self {
        let Ok(s) = std::env::var("ORBIT_LIVERY") else {
            return Self::default();
        };
        s.parse().unwrap_or_else(|err| {
            eprintln!("ORBIT_LIVERY: {err}, using stock paint");
            Self::default()
        })
    }
}

#[test]
fn independent_paints() {
    let p = "stock,#ff8000/matte".parse::<Livery>().unwrap();
    assert_eq!(p.0[0], [0.; 4]);
    assert!((p.0[1][1] - 0.21586).abs() < 0.00001);
    assert_eq!(p.0[1][3], 2.);
    for bad in ["", "stock,stock,stock", "stock,aa/wood", "00ffff/wat,stock"] {
        assert!(bad.parse::<Livery>().is_err());
    }
}

/// Linear exposure and saturation applied before display mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Grade {
    #[default]
    Stock,
    Slate,
    Sepia,
    Silver,
}

impl Grade {
    pub(crate) fn configured() -> Self {
        match std::env::var("ORBIT_GRADE").as_deref() {
            Ok("slate") => Self::Slate,
            Ok("sepia") => Self::Sepia,
            Ok("silver") => Self::Silver,
            Err(_) | Ok("stock") => Self::Stock,
            _ => {
                eprintln!("Unknown ORBIT_GRADE, using stock");
                Self::Stock
            }
        }
    }

    pub fn uniform(self) -> [f32; 4] {
        match self {
            Self::Stock => [1.; 4],
            Self::Slate => [0.52, 0.66, 0.71, 0.38],
            Self::Sepia => [0.93, 0.77, 0.53, 0.46],
            Self::Silver => [0.72, 0.72, 0.72, 0.],
        }
    }
}

/// Linear pigment plus independently blendable roughness, metal, lacquer,
/// wood grain, pearl and metallic flake weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Panel {
    pub rgb: [f32; 3],
    pub surface: [f32; 4],
    pub detail: [f32; 2],
}

impl Panel {
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0., 1.);
        fn blend<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
            std::array::from_fn(|i| (1. - t) * a[i] + t * b[i])
        }
        Self {
            rgb: blend(self.rgb, other.rgb, t),
            surface: blend(self.surface, other.surface, t),
            detail: blend(self.detail, other.detail, t),
        }
    }
}

impl Livery {
    pub fn panels(self) -> [Option<Panel>; 2] {
        self.0.map(|[r, g, b, code]| {
            let (surface, detail) = match code as u8 {
                1 => ([0.32, 0.62, 1., 0.], [0., 1.]),
                2 => ([0.79, 0.02, 0., 0.], [0., 0.]),
                3 => ([0.19, 0.96, 0., 0.], [0., 0.]),
                4 => ([0.43, 0.02, 1., 1.], [0., 0.]),
                5 => ([0.27, 0.02, 1., 0.], [1., 0.]),
                _ => return None,
            };
            Some(Panel {
                rgb: [r, g, b],
                surface,
                detail,
            })
        })
    }
}
