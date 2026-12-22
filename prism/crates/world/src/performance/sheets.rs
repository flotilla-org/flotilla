//! A connected liquid fan between the swept contact and the detached mist.
#[cfg(feature = "racing")]
use super::{Mesh, SurfaceFrame};
#[cfg(feature = "racing")]
use crate::{Ground, Pool, Probe};
#[cfg(any(feature = "racing", feature = "boats"))]
use glam::Vec3;
#[cfg(feature = "boats")]
mod hulls;
#[cfg(feature = "boats")]
#[derive(Default, Clone)]
pub(crate) struct Jets(pub [Option<(usize, f32)>; 8]);
#[cfg(feature = "boats")]
pub(crate) use hulls::hulls;

#[cfg(any(feature = "racing", feature = "boats"))]
use crate::{Edge, Sheet};

#[cfg(feature = "racing")]
const TICKS: u64 = 12;
#[cfg(feature = "racing")]
const WHEELS: usize = 8;

#[cfg(feature = "racing")]
fn edge(
    p: Probe,
    side: f32,
    birth: u64,
    age: f32,
    speed: f32,
    ground: &Ground,
    pool: &Pool,
) -> Option<Edge> {
    let velocity = p.velocity.with_y(0.);
    let power = (velocity.length() * 0.1).min(1.4) * (-p.sole.y / 0.12).min(1.);
    if power <= 0. {
        return None;
    }
    let across = Vec3::Y.cross(velocity).try_normalize()? * side;
    let source = p.sole.with_y(0.) - Vec3::Z * (age * speed) + across * 0.115;
    // The edge is heavier than the detached droplets. Use their linear
    // drag solution with a longer response time.
    let phase = (birth % 4096) as f32 * 1.73 + p.sole.x * 4. + side;
    let (a, b) = phase.sin_cos();
    let launch =
        (across * (4.12 + 0.81 * a) + Vec3::Y * (3.28 + 0.74 * b)) * power + velocity / 12.;
    let drag = 3.1;
    let terminal = -Vec3::Y * (9.81 / drag);
    let mut lip =
        source + (launch - terminal) * ((1. - (-drag * age).exp()) / drag) + terminal * age;
    let foot = source + across * (age * 1.36 * power) + velocity * (age * 0.046);
    let root = foot.with_y(pool.height(foot.x, foot.z) - 0.009);
    // The water rushing past the contact can already stand well above
    // the mean plane. Lift the base of the jet with the local bow wave.
    lip.y += root.y.max(0.) * (1. - age * 4.).max(0.);
    if lip.y < root.y
        || lip.y < 0.
        || lip.y <= ground.height(lip.x, lip.z)
        || ground.height(root.x, root.z) >= 0.
    {
        return None;
    }
    let fade = (1. - age * (60. / TICKS as f32)).max(0.);
    Some(Edge {
        root_age: root.extend(age).to_array(),
        lip_density: lip.extend(power * fade.sqrt()).to_array(),
    })
}

#[cfg(feature = "racing")]
pub(super) fn build(frame: &SurfaceFrame, mesh: &mut Mesh) {
    let (history, tick, ground, pool) = (frame.history, frame.tick, frame.ground, frame.pool);
    let out = &mut mesh.sheets;
    let mut older: [Option<Edge>; WHEELS * 2] = [None; WHEELS * 2];
    let mut last: [Option<usize>; WHEELS * 2] = [None; WHEELS * 2];
    for (birth, contacts, records) in history.iter().rev().take(TICKS as usize + 1).rev() {
        let age = (tick - birth) as f32 / 60.;
        let Some(wheels) = records
            .notes(frame.scope)
            .get::<super::dynamics::Tyres>()
            .and_then(|start| contacts.get(start.0..start.0 + WHEELS))
        else {
            older.fill(None);
            last.fill(None);
            continue;
        };
        for (i, &p) in wheels.iter().enumerate() {
            for (index, side) in [-1., 1.].into_iter().enumerate() {
                let k = 2 * i + index;
                let prev = older[k];
                older[k] = edge(p, side, *birth, age, frame.speed, ground, pool);
                join(out, &mut last[k], prev, older[k]);
            }
        }
    }
}

#[cfg(feature = "racing")]
#[test]
fn wet_intervals_end_at_dry_gaps_and_replay_after_hidden_ticks() {
    use crate::{Input, World, RACE};
    let mut live = World::default();
    let mut seek = World::default();
    let wet = [0.; 256];
    let dry = [1.; 256];
    let extra = [Probe {
        sole: Vec3::new(0., 0.8, 1.),
        velocity: Vec3::ZERO,
        age: 0.,
    }];
    for tick in 0..=34 {
        let input = Input {
            ground: Ground::road(if tick == 8 || tick > 17 { &dry } else { &wet }),
            state: [tick as f32 / 60., 0., 0., 0., 0., 0., 6., 0.],
            fingers: [None; 2],
        };
        let contacts = if tick % 2 == 0 { &extra[..] } else { &[] };
        live.extract_with(&RACE, &input, contacts, &[]);
        let sheets = &live.output.mesh.sheets;
        assert!(sheets.len() <= WHEELS * 2 * TICKS as usize);
        if tick == 14 {
            assert!(sheets.len() > 32);
            let pool = live.pool.as_ref().unwrap();
            for sheet in sheets {
                for edge in sheet.edges {
                    let [x, y, z, t] = edge.root_age;
                    assert_ne!(tick - (t * 60.).round() as usize, 8);
                    assert!((y - pool.height(x, z) + 0.009).abs() < 1e-5);
                    if edge.lip_density[3] > 0. {
                        assert_eq!(
                            sheets
                                .iter()
                                .flat_map(|s| s.edges)
                                .filter(|e| *e == edge)
                                .count(),
                            2
                        );
                    }
                }
            }
            seek.extract(&RACE, &input);
            assert_eq!(*sheets, seek.output.mesh.sheets);
        } else {
            seek.advance_hidden(&RACE, &input, &[], &[], false);
        }
        if tick >= 30 {
            assert!(sheets.is_empty());
        }
    }
}

#[cfg(any(feature = "racing", feature = "boats"))]
fn join(out: &mut Vec<Sheet>, last: &mut Option<usize>, prev: Option<Edge>, next: Option<Edge>) {
    let previous_sheet = last.take();
    let (Some(mut a), Some(mut b)) = (prev, next) else {
        return;
    };
    let delta = Vec3::from_slice(&a.root_age) - Vec3::from_slice(&b.root_age);
    if delta.length_squared() >= 0.8 * 0.8 {
        return;
    }
    // Taper both ends. Restore the internal edge only when its
    // neighbour exists, so a dry gap never cuts a vertical wall.
    if let Some(j) = previous_sheet {
        out[j].edges[1] = a;
    } else {
        a.lip_density[3] = 0.;
    }
    b.lip_density[3] = 0.;
    *last = Some(out.len());
    out.push(Sheet { edges: [a, b] });
}

#[cfg(all(test, feature = "racing"))]
#[test]
fn repeated_coupes_keep_independent_drives_and_contact_history() {
    use crate::{Input, RaceFrame, World, COUPES, RACE};
    let mut together = World::default();
    together.select(&RACE, &[]).unwrap();
    let a = together.mount_behaviour(&RACE, "red", &COUPES).unwrap();
    let b = together.mount_behaviour(&RACE, "blue", &COUPES).unwrap();
    assert!(together.mount_behaviour(&RACE, "blue", &COUPES).is_err());
    let mut solos = [World::default(), World::default()];
    let mut separated = 0;
    let mut wet = 0;
    for n in (0..20).chain([20, 20, 24, 26, 7, 8, 65, 66]) {
        let state = [n as f32 / 60., 0., 0., 0., 0., 0., 6., 0.];
        let input = |lead: f32| {
            let mut state = state;
            state[3] = lead;
            Input {
                ground: Ground::road(&[0.; 256]),
                fingers: [None; 2],
                state,
            }
        };
        let lead = (n as f32 * 0.3).cos();
        together.drive(a).unwrap().channels[2] = Some(lead);
        together.drive(b).unwrap().channels[2] = Some(-lead);
        let hidden = n % 3 == 1;
        let advance = |world: &mut World, value| {
            if hidden {
                world.advance_hidden(&RACE, &input(value), &[], &[], false);
            } else {
                world.extract(&RACE, &input(value));
            }
        };
        advance(&mut together, 0.);
        assert!(together.output.race().is_none());
        assert_eq!(together.output.contacts.len(), 16);
        if hidden {
            assert!(together.output.mesh.vertices.is_empty());
            assert!(together.output.mesh.rigid.is_empty());
            assert!(together.output.mesh.indices.is_empty());
        }
        let mut gaps = [0.; 2];
        for (side, (id, value)) in [(a, lead), (b, -lead)].into_iter().enumerate() {
            let solo = &mut solos[side];
            advance(solo, value);
            let data = together.observations(id).unwrap();
            gaps[side] = data.get::<RaceFrame>().unwrap().gap;
            assert_eq!(gaps[side], solo.output.race().unwrap().gap);
            let cabins = |cars: [Option<crate::VehiclePose>; 2]| cars.map(|c| c.unwrap().cabin);
            assert_eq!(cabins(data.cars()), cabins(solo.output.cars()));
            for (actual, expected) in together.output.contacts[side * 8..][..8]
                .iter()
                .zip(&solo.output.contacts)
            {
                assert_eq!(actual.sole, expected.sole);
                assert_eq!(actual.velocity, expected.velocity);
            }
        }
        separated += usize::from((gaps[0] - gaps[1]).abs() > 0.1);
        if !hidden {
            // Heights can differ in the shared pool. Horizontal tread positions
            // and ages must match both independent producers, in order.
            let edges = |w: &World| {
                w.output
                    .mesh
                    .sheets
                    .iter()
                    .flat_map(|s| s.edges)
                    .map(|e| {
                        let [x, _, z, age] = e.root_age;
                        [x, z, age]
                    })
                    .collect::<Vec<_>>()
            };
            let actual = edges(&together);
            wet += actual.len();
            assert_eq!(actual, solos.iter().flat_map(edges).collect::<Vec<_>>());
        }
    }
    assert!(separated > 10 && wet > 100);
    assert!(together.unmount_behaviour(a));
    let new = together.mount_behaviour(&RACE, "red", &COUPES).unwrap();
    assert_ne!(new, a);
    assert!(together.drive(a).is_none() && together.observations(a).is_none());
    assert_eq!(together.behaviour("blue"), Some(b));
    assert!(together
        .observations(new)
        .unwrap()
        .get::<RaceFrame>()
        .is_none());
    eprintln!("{separated} separated observations, {wet} independently matched sheet edges");
}
