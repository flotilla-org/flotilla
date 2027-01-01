//! Cross sections shared by the springs, wet contacts and road mesh.
use crate::Vertex;
use glam::Vec3;

pub(super) const HALF: usize = 64;
pub(super) const DX: f32 = 12. / HALF as f32;

const ROCK_START: f32 = 5.625;

pub struct TwinRoad {
    lanes: [[Section; 256]; 2],
    pub faders: Option<[f32; 2]>,
}

#[derive(Clone, Copy)]
struct Section {
    lift: f32,
    slope: f32,
    energy: f32,
    ridge: f32,
    rock_power: [f32; 3],
    bands: [f32; 3],
}

// Oblique folds cut by a second set of narrower ravines. Sample in
// metres along the course so the same landform survives bends and seeks.
#[inline(always)]
pub(super) fn outcrop(x: f32, z: f32) -> f32 {
    fn field(x: f32, z: f32) -> f32 {
        let (i, j) = (x.floor(), z.floor());
        let smooth = |u: f32| u * u * (3. - 2. * u);
        let (a, b) = (smooth(x - i), smooth(z - j));
        let corner = |dx: u32, dz: u32| {
            let h = (i as i32 as u32).wrapping_add(dx).wrapping_mul(0x9e3779b9)
                ^ (j as i32 as u32).wrapping_add(dz).wrapping_mul(0x85ebca6b);
            let h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
            let h = (h ^ (h >> 15)).wrapping_mul(0x846ca68b);
            h as f32 * (2. / 4294967296.) - 1.
        };
        let row = |dz| corner(0, dz) * (1. - a) + corner(1, dz) * a;
        row(0) * (1. - b) + row(1) * b
    }
    let fold = field(0.43 * x + 0.12 * z, 0.23 * z - 0.19 * x);
    let cut = field(0.69 * z - 0.34 * x + fold, 0.78 * x + 0.29 * z);
    let scree = field(1.63 * x + 0.58 * z, 1.45 * z - 0.81 * x);
    1.16 * fold + 0.74 * (0.36 - cut.abs()) + 0.20 * scree
}

// Keep the coordinate noise in independent runs for the two cliffs.
// They use the same sampler as a single contact at this station.
pub(super) fn outcrops(station: f32) -> [f32; 2 * HALF + 1] {
    let mut row = [0.; 2 * HALF + 1];
    const INNER: usize = (ROCK_START / DX) as usize + 1;
    for i in INNER..=HALF {
        let x = i as f32 * DX;
        row[HALF - i] = outcrop(-x, station);
        row[HALF + i] = outcrop(x, station);
    }
    row
}

impl TwinRoad {
    pub fn new(decks: [(&[f32; 256], &[[f32; 3]; 256]); 2]) -> Self {
        let lanes = decks.map(|(level, bands)| {
            std::array::from_fn(|i| {
                // Smooth the wheel path across about one axle spacing. Keep
                // the unfiltered transients in the shoulders and inlays.
                let mut body = Vec3::ZERO;
                let mut ridge = 0.;
                for j in 0..=12 {
                    let k = (i + j).saturating_sub(6).min(255);
                    ridge += level[k] * (7 - j.abs_diff(6)) as f32;
                    body += Vec3::from(bands[k]) * (7 - j.abs_diff(6)) as f32;
                }
                body /= 49.;
                Section {
                    lift: 0.4 * body.length().sqrt().min(1.),
                    slope: 0.12 * (body.x.sqrt() - body.z.sqrt()),
                    energy: level[i],
                    ridge: ridge / 49.,
                    rock_power: body.to_array().map(|b| b.clamp(0., 1.).sqrt()),
                    bands: bands[i],
                }
            })
        });
        Self {
            lanes,
            faders: None,
        }
    }

    pub(super) fn height(&self, x: f32, i: usize, t: f32, rock: impl FnOnce() -> f32) -> f32 {
        let lane = &self.lanes[usize::from(x > 0.)];
        let r = x.abs();
        let sample = |s: Section| {
            // The centre seam stays submerged. The two 3 m driving
            // surfaces can bank independently and meet fixed crash rails.
            let span = r.clamp(0.75, 3.75);
            let deck = -0.19 + s.lift + (span - 2.25) * s.slope;
            if r < 0.75 {
                -0.24 + (deck + 0.24) * (r / 0.75)
            } else if r < 4.5 {
                deck + (0.04 - deck) * ((r - 3.75) / 0.75).max(0.)
            } else {
                let d = r - 4.5;
                let ridge = (1. - (d - 3.).abs() / 3.).max(0.);
                let far = (1. - (d - 6.75).abs() / 2.75).max(0.);
                let base = 0.04 + d * 0.45 + (ridge + far * 1.35) * (0.7 + 4.8 * s.energy);
                if d <= 1.125 {
                    return base;
                }
                // Blend the raw attack into a longer contour beyond the rail.
                let blend = ((d - 1.125) / 1.5).min(1.);
                let blend = blend * blend * (3. - 2. * blend);
                let energy = s.energy + (s.ridge - s.energy) * 0.84;
                let spine = 0.04 + d * 0.45 + (ridge + far * 1.35) * (0.7 + 4.8 * energy);
                let mut relief = 0.;
                for (power, centre) in s.rock_power.into_iter().zip([2.625, 4.5, 6.375]) {
                    let distance = d - centre - 0.375 * power;
                    let face =
                        (1. - distance.abs() * if distance < 0. { 2.3 } else { 0.78 }).max(0.);
                    relief += face * (0.35 + 2.1 * power);
                }
                base + blend * (spine + relief - base)
            }
        };
        let a = sample(lane[i]);
        // Mesh rows commonly land exactly on a section. Contacts between
        // rows still sample both sides of the interval.
        let y = if t == 0. {
            a
        } else {
            a + (sample(lane[i + 1]) - a) * t
        };
        if r <= ROCK_START {
            return y;
        }
        let rock = rock();
        y + ((r - ROCK_START) * 0.5).min(1.) * (0.21 * y + 0.24) * rock
    }

    // Sample opposing horizons on the displaced mesh. Opposite slopes
    // cancel on a plane. Only a concave section shelters the rock from sky.
    fn shelter(bed: &[Vertex], i: usize, j: usize) -> f32 {
        const WIDTH: usize = 2 * HALF + 1;
        let y = |x: usize, z: usize| bed[z * WIDTH + x].position[1];
        let h = y(i, j);
        let mut across = 0_f32;
        let mut along = 0_f32;
        for k in [2, 6] {
            if i >= k && i + k < WIDTH {
                across = across.max((y(i + k, j) + y(i - k, j) - 2. * h) / (DX * k as f32));
            }
            if j >= k && j + k < 256 {
                along = along.max((y(i, j + k) + y(i, j - k) - 2. * h) / (0.2 * k as f32));
            }
        }
        1. - 1. / (1. + 0.45 * (across + along))
    }

    pub(super) fn shade_rock(bed: &mut [Vertex]) {
        // Beyond the final inlay the rock shader supplies roughness.
        // Use that channel for shelter without extending the vertex.
        for j in 0..256 {
            for k in 32..=HALF {
                for i in [HALF - k, HALF + k] {
                    bed[j * (2 * HALF + 1) + i].normal[3] = Self::shelter(bed, i, j);
                }
            }
        }
    }

    pub(super) fn inlay(&self, bed: &mut [Vertex]) {
        for (j, row) in bed
            .as_chunks_mut::<{ 2 * HALF + 1 }>()
            .0
            .iter_mut()
            .enumerate()
        {
            for (side, tint) in [Vec3::new(0.02, 0.72, 1.), Vec3::new(1., 0.05, 0.36)]
                .into_iter()
                .enumerate()
            {
                let bands = self.lanes[side][j].bands;
                for (lane, strength) in [2, 9, 11, 20, 30]
                    .into_iter()
                    .zip([bands[0], bands[1], bands[2], bands[0], bands[2]])
                {
                    let i = if side == 0 {
                        HALF - 2 * lane
                    } else {
                        HALF + 2 * lane
                    };
                    let v = &mut row[i];
                    let light = strength.clamp(0., 1.).sqrt();
                    v.color = (tint * (0.17 + 0.86 * light))
                        .extend(0.42 + 1.8 * light)
                        .to_array();
                    v.normal[3] = 0.28;
                    // Preserve the original inlay width on the finer mesh.
                    let center = v.color;
                    for k in [i - 1, i + 1] {
                        let neighbour = row[2 * k - i].color;
                        row[k].color = std::array::from_fn(|c| (center[c] + neighbour[c]) * 0.5);
                        row[k].normal[3] = 0.5;
                    }
                }
            }
        }
    }
}

#[cfg(feature = "racing")]
#[test]
fn one_dry_lane_lifts_its_own_car_and_suppresses_only_its_wake() {
    use crate::{Ground, Input, World, RACE};

    let silent = (&[0.; 256], &[[0.; 3]; 256]);
    let bass = (&[1.; 256], &[[1., 0., 0.]; 256]);
    let sample = |right| {
        let twin = TwinRoad::new([silent, right]);
        let mut world = World::default();
        world.extract(
            &RACE,
            &Input {
                ground: Ground::road(silent.0).with_twin(Some(&twin)),
                state: [0.; 8],
                fingers: [None; 2],
            },
        );
        world
    };
    let wet = sample(silent);
    let split = sample(bass);
    let car = |world: &World, i: usize| world.output.cars()[i].unwrap().cabin;
    assert_eq!(car(&wet, 0), car(&split, 0));
    assert!(car(&split, 1).y > car(&wet, 1).y + 0.25);
    assert_eq!(wet.output.contacts.len(), 8);
    for probe in &split.output.contacts {
        assert_eq!(probe.sole.y > 0., probe.sole.x > 0.);
    }
    assert_eq!(wet.fluid.impulses.len(), 8);
    assert_eq!(split.fluid.impulses.len(), 4);
}

#[test]
fn equal_peak_different_spectra_sculpt_only_their_own_bank() {
    let lo = (&[0.8; 256], &[[1., 0., 0.]; 256]);
    let hi = (&[0.8; 256], &[[0., 0., 1.]; 256]);
    let a = TwinRoad::new([lo, lo]);
    let b = TwinRoad::new([lo, hi]);
    let delta =
        |x| a.height(x, 23, 0.5, || outcrop(x, 0.)) - b.height(x, 23, 0.5, || outcrop(x, 0.));
    for i in -(HALF as i32)..=30 {
        let x = i as f32 * DX;
        if x <= 0. || x >= 4.5 {
            assert_eq!(delta(x), 0.);
        }
    }
    assert!(delta(7.5) > 1.5);
    assert!(delta(11.25) < -1.5);
}

#[cfg(feature = "racing")]
#[test]
fn folded_terrain_moves_with_the_road_and_leaves_the_running_surface_alone() {
    use crate::{Ground, Input, World, RACE};
    let lane = (&[0.6; 256], &[[0.2; 3]; 256]);
    let twin = TwinRoad::new([lane, lane]);
    let mut world = World::default();
    let mut section = |time: f32, z: f32| {
        world.extract(
            &RACE,
            &Input {
                ground: Ground::road(lane.0).with_twin(Some(&twin)),
                state: [time, 0., 0., 0., 0., 0., 6., 0.],
                fingers: [None; 2],
            },
        );
        world
            .output
            .mesh
            .geometry
            .vertices
            .iter()
            .filter(|v| v.position[3] == -4. && (v.position[2] - z).abs() < 0.001)
            .copied()
            .collect::<Vec<_>>()
    };
    let before = section(0., 11.);
    let after = section(0.5, 0.);
    let shifted = section(0.5, 11.);
    assert_eq!(before.len(), 2 * HALF + 1);
    assert_eq!(before.len(), after.len());
    let mut changed = 0;
    for ((a, b), c) in before.iter().zip(after).zip(shifted) {
        assert!((a.position[1] - b.position[1]).abs() < 1e-4);
        assert!((a.normal[3] - b.normal[3]).abs() < 1e-4);
        if a.position[0].abs() <= 5.625 {
            assert_eq!(a.position[1], c.position[1]);
        } else if (a.position[1] - c.position[1]).abs() > 0.1 {
            changed += 1;
        }
    }
    assert!(changed > 30);
    assert_eq!(before, section(0., 11.));
}

#[cfg(feature = "racing")]
#[test]
fn single_road_adds_cliffs_without_creating_a_second_lane_or_faders() {
    use crate::{Ground, Input, World, RACE};
    let level = [0.4; 256];
    let mut world = World::default();
    let mut view = |bands: &[[f32; 3]; 256]| {
        world.extract(
            &RACE,
            &Input {
                ground: Ground::spectrum(&level, bands),
                state: [0.; 8],
                fingers: [None; 2],
            },
        );
        assert!(world.output.race().as_ref().unwrap().faders.is_none());
        let mesh = &world.output.mesh;
        assert!(!mesh.geometry.vertices.iter().any(|v| v.position[3] == 1.25));
        let row = mesh
            .geometry
            .vertices
            .iter()
            .filter(|v| v.position[3] == -4. && v.position[2].abs() < 0.001)
            .map(|v| v.position[1])
            .collect::<Vec<_>>();
        assert_eq!(row.len(), 2 * HALF + 1);
        row
    };
    let low = view(&[[1., 0., 0.]; 256]);
    let high = view(&[[0., 0., 1.]; 256]);
    for i in 0..=2 * HALF {
        let x = DX * (i as f32 - HALF as f32);
        if x.abs() <= 5.625 {
            assert_eq!(low[i], Ground::road(&level).height(x, 0.));
            assert_eq!(low[i], high[i]);
        } else if x.abs() == 7.5 {
            assert!(low[i] > high[i] + 1.);
        }
    }
}
