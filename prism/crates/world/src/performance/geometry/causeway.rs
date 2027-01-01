//! A contact trace over the basin. The water solver, guideway and camera
//! consume the same projected points, independent of deck state.
use super::*;
use crate::{Camera, Pool, Probe};
use std::collections::VecDeque;

pub fn cameras() -> [Camera; 3] {
    [v(0., 7.2, -9.), v(7.3, 3.1, -4.), v(0., 12., -0.1)].map(|eye| Camera {
        eye,
        target: Vec3::ZERO,
        fov_y: 0.91,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Contact {
    Pulse {
        at: f32,
        section: usize,
    },
    Draw {
        at: f32,
        point: [f32; 2],
        begin: bool,
    },
    Lift {
        at: f32,
        point: [f32; 2],
        begin: bool,
    },
    Release,
}

#[derive(Default)]
pub struct Causeway {
    time: Option<f32>,
    start: f32,
    path: Vec<Vec3>,
    spacing: f32,
    raised: Vec<Vec3>,
    points: VecDeque<Vec3>,
    impacts: VecDeque<(f32, Vec3)>,
    pulses: [Option<f32>; 4],
    holding: Option<Vec3>,
    bridge: Option<Vec3>,
    lift: f32,
    impulses: Vec<Probe>,
}

fn quarter(count: usize, section: usize) -> usize {
    (count * (section * 2 + 1) + 4) / 8
}

impl Causeway {
    pub fn advance(&mut self, now: f32, contacts: &[Contact]) -> &[Probe] {
        if self.time.is_some_and(|t| now < t) {
            *self = Self::default();
        }
        let dt = (now - self.time.replace(now).unwrap_or(now)).clamp(0., 1.);
        let mut changed = self.path.is_empty();
        let mut extending = !changed;
        let mut edit_time = now;
        for &contact in contacts {
            let (at, [x, z], begin) = match contact {
                Contact::Pulse { .. } => continue,
                Contact::Release => {
                    self.holding = None;
                    continue;
                }
                Contact::Lift { at, point, begin } | Contact::Draw { at, point, begin } => {
                    (at, point, begin)
                }
            };
            let p = v(x, 0., z).clamp_length_max(4.55);
            if matches!(contact, Contact::Draw { .. }) {
                if begin {
                    self.points.clear();
                    self.start = at;
                    extending = false;
                    self.bridge = self.holding;
                }
                if let Some(&q) = self.points.back() {
                    if p.distance(q) < 0.055 {
                        continue;
                    }
                }
                if self.points.len() == 256 {
                    self.points.pop_front();
                }
                self.points.push_back(p);
                edit_time = at;
                changed = true;
            } else {
                if self.holding.is_some_and(|q| q.distance(p) < 0.08) {
                    continue;
                }
                if begin {
                    self.lift = self.lift.max(0.23);
                }
                self.bridge = Some(p);
                self.holding = Some(p);
            }
            if self.impacts.len() == 96 {
                self.impacts.pop_front();
            }
            self.impacts.push_back((at, p));
        }
        if changed {
            let old_span = self.span();
            self.resample();
            let span = self.span();
            if extending && span > 0. {
                // Preserve distance along the old road and direction of travel.
                let phase = (edit_time - self.start) * 5.2 / old_span.max(3.);
                let travelled = old_span * (1. - phase.cos());
                let angle = (1. - travelled / span)
                    .clamp(-1., 1.)
                    .acos()
                    .copysign(phase.sin());
                self.start = edit_time - angle * span.max(3.) / 5.2;
            }
        }
        // Sample the final path for this batch so a press can land on a
        // freshly drawn section. Impacts stay at the original water position.
        for c in contacts {
            if let Contact::Pulse { at, section } = *c {
                let Some(pulse) = self.pulses.get_mut(section) else {
                    continue;
                };
                *pulse = Some(at);
                let j = quarter(self.path.len() - 1, section);
                if self.impacts.len() == 96 {
                    self.impacts.pop_front();
                }
                self.impacts.push_back((at, self.path[j]));
            }
        }
        self.lift += (self.holding.is_some() as u8 as f32 - self.lift) * (1. - (-dt * 8.).exp());
        self.impacts.retain(|(t, _)| now - *t < 1.6);
        self.impulses.clear();
        self.impulses
            .extend(self.impacts.iter().map(|&(t, p)| Probe {
                sole: p.with_y(-0.15),
                velocity: -Vec3::Y * 5.,
                age: now - t,
            }));
        &self.impulses
    }

    fn span(&self) -> f32 {
        (self.spacing * self.path.len().saturating_sub(1) as f32 - 0.9).max(0.)
    }

    fn resample(&mut self) {
        let mut line = Vec::with_capacity(512);
        if self.points.is_empty() {
            for j in 0..=64 {
                let t = j as f32 / 64.;
                line.push(v(8. * t - 4., 0., 1.65 * (t * std::f32::consts::TAU).sin()));
            }
        } else {
            line.extend(self.points.iter().copied());
        }
        // Round the polyline before sampling it by distance. One long drag
        // segment must carry the same geometry as many short pointer events.
        for _ in 0..2 {
            let mut next = Vec::with_capacity(line.len() * 2);
            next.push(line[0]);
            for p in line.windows(2) {
                next.extend([p[0].lerp(p[1], 0.25), p[0].lerp(p[1], 0.75)]);
            }
            next.push(*line.last().unwrap());
            line = next;
        }
        let length: f32 = line.windows(2).map(|p| p[1].distance(p[0])).sum();
        let count = ((length / 0.105).ceil() as usize).clamp(1, 384);
        let mut path = Vec::with_capacity(count + 1);
        let mut cursor = 0;
        let mut start = 0.;
        for j in 0..=count {
            let d = length * j as f32 / count as f32;
            while cursor + 2 < line.len() && start + line[cursor].distance(line[cursor + 1]) < d {
                start += line[cursor].distance(line[cursor + 1]);
                cursor += 1;
            }
            let (a, b) = (line[cursor], line[cursor + 1]);
            path.push(a.lerp(b, ((d - start) / a.distance(b).max(0.00001)).clamp(0., 1.)));
        }
        self.spacing = length / count as f32;
        self.path = path;
    }

    pub fn draw(&mut self, mesh: &mut Mesh, pool: &Pool, now: f32) -> Option<Vec3> {
        self.raised.clone_from(&self.path);
        let path = &mut self.raised;
        if path.len() < 2 {
            return None;
        }
        let count = path.len() - 1;
        let step = self.spacing;
        let length = count as f32 * step;
        let key = self.bridge.map_or(count / 2, |target| {
            (0..=count)
                .min_by(|&a, &b| {
                    path[a]
                        .distance_squared(target)
                        .total_cmp(&path[b].distance_squared(target))
                })
                .unwrap()
        });

        // A finite impulse cannot leave the bridge latched on loss of focus.
        // Evaluate on the road clock, independently of presentation rate.
        let pulses = self.pulses.map(|at| {
            at.map_or(0., |at| {
                let u = ((now - at) / 0.8).clamp(0., 1.);
                (std::f32::consts::PI * u).sin().max(0.)
            })
        });
        let brass = Shading::Plain.finish(v(0.93, 0.42, 0.11), 0.21, 0.08);
        let ice = Shading::Plain.finish(CYAN, 0.16, 2.4);
        let amber = Shading::Plain.finish(v(1., 0.23, 0.04), 0.19, 2.3);
        let mut m = Model {
            mesh,
            origin: Vec3::ZERO,
            axes: Mat3::IDENTITY,
        };
        for (j, p) in path.iter_mut().enumerate() {
            let d = j.abs_diff(key) as f32 * step;
            let arch = (-((d - 0.35).max(0.) / 1.2).powi(2)).exp();
            let mut rise = arch * (0.14 + self.lift * 1.12);
            for (section, &pulse) in pulses.iter().enumerate() {
                if pulse > 0. {
                    let dist = j.abs_diff(quarter(count, section)) as f32 * step;
                    rise = rise.max(pulse * 1.26 * (-(dist / 1.2).powi(2)).exp());
                }
            }
            p.y = 0.24 + 0.12 * pool.height(p.x, p.z) + rise;
        }
        let mut previous = None;
        for j in 0..=count {
            let p = path[j];
            let tangent = path[(j + 1).min(count)] - path[j.saturating_sub(1)];
            let forward = tangent.try_normalize().unwrap_or(Vec3::Z);
            let right = Vec3::Y.cross(forward).try_normalize().unwrap_or(Vec3::X);
            m.axes = Mat3::from_cols(right, forward.cross(right), forward);
            m.origin = p;
            let d = j.abs_diff(key) as f32 * step;
            if j % 9 == 0 || j == key {
                let axes = m.axes;
                m.axes = Mat3::from_cols(right, Vec3::Y, right.cross(Vec3::Y));
                m.block(
                    v(0., -0.5 * p.y - 0.25, 0.),
                    v(0.19, p.y + 0.5, 0.15),
                    METAL,
                );
                m.block(v(0., -p.y + 0.025, 0.), v(0.38, 0.075, 0.28), brass);
                m.axes = axes;
            }
            let lit = pulses
                .iter()
                .enumerate()
                .any(|(i, &p)| p > 0. && quarter(count, i) == j);
            if j == key || (lit && d > 1.05 && length >= 4.2) {
                m.block(v(0., -0.04, 0.), v(1.05, 0.18, 1.04), brass);
                m.block(
                    v(0., 0.065, 0.),
                    v(0.94, 0.10, 0.94),
                    if lit { ice } else { CARBON },
                );
                for s in [-1., 1.] {
                    m.block(v(s * 0.4, 0.12, 0.), v(0.033, 0.023, 0.88), amber);
                }
            }
            if length < 0.1 {
                continue;
            }
            // Adjacent sections share a ring of vertices. Tangent-aligned
            // boxes left triangular holes on the outside of bends.
            let section = (p, m.axes);
            if let Some(prior) = previous {
                m.origin = Vec3::ZERO;
                m.axes = Mat3::IDENTITY;
                let mut rail = |x: f32, y: f32, width: f32, height: f32, finish: Finish| {
                    let profile = |(pos, axes): (Vec3, Mat3)| {
                        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
                            .map(|(u, w)| pos + axes * v(x + u * width, y + w * height, 0.))
                    };
                    let a = profile(prior);
                    let b = profile(section);
                    m.loft(a, b, [finish; 4]);
                    if j == 1 {
                        m.face([a[3], a[2], a[1], a[0]], finish);
                    }
                    if j == count {
                        m.face(b, finish);
                    }
                };
                rail(0., -0.08, 0.78, 0.15, CARBON);
                for side in [-1., 1.] {
                    rail(
                        side * 0.38,
                        0.,
                        0.055,
                        0.09,
                        if d < 0.58 { amber } else { ice },
                    );
                    rail(side * 0.34, -0.12, 0.10, 0.05, brass);
                }
                if (j - 1) % 4 < 2 {
                    rail(0., 0.003, 0.032, 0.014, WHITE);
                }
            }
            previous = Some(section);
        }
        if length < 0.9 {
            return None;
        }
        // Reuse the racing model in local units, then orient the entire car
        // (including the independent wheel assemblies) to the bridge grade.
        // A shuttle reverses at the ends. Leave half a body length
        // behind each bumper and slow down before changing direction.
        let span = (length - 0.9).max(0.);
        let phase = (now - self.start) * 5.2 / span.max(3.);
        let distance = 0.45 + 0.5 * span * (1. - phase.cos());
        let i = ((distance / step) as usize).min(count - 1);
        let p = path[i].lerp(path[i + 1], distance / step - i as f32);
        let f = (path[(i + 2).min(count)] - path[i.saturating_sub(1)])
            .try_normalize()
            .unwrap_or(Vec3::Z);
        let r = Vec3::Y.cross(f).try_normalize().unwrap_or(Vec3::X);
        let basis = Mat3::from_cols(r, f.cross(r), f);
        let scale = 0.22;
        let base = m.mesh.geometry.vertices.len();
        let mut car = crate::CoupePose::level(Vec3::ZERO, 0., 0.);
        car.spin = [distance / (scale * crate::tyre::RADIUS); 4];
        let from = m.mesh.rigid.len();
        crate::Coupe::Rose.append_in(m.mesh, &car, None, coupe::Space::Course);
        // The miniature follows a separate scaled keyboard path.
        m.mesh.bake_from(from);
        let elevation = 0.015
            + 0.11 * (1. - ((distance - key as f32 * step).abs() - 0.45).max(0.) / 0.3).max(0.);
        for vert in &mut m.mesh.geometry.vertices[base..] {
            let position =
                p + basis * (Vec3::from_slice(&vert.position) * scale + Vec3::Y * elevation);
            let normal = basis * Vec3::from_slice(&vert.normal);
            vert.position[..3].copy_from_slice(&position.to_array());
            vert.normal[..3].copy_from_slice(&normal.to_array());
        }
        Some(p + Vec3::Y * (elevation + 0.13))
    }
}

#[test]
fn extending_the_road_preserves_shuttle_position_and_direction() {
    let mut road = Causeway::default();
    let progress = |r: &Causeway, t: f32| {
        let phase = (t - r.start) * 5.2 / r.span().max(3.);
        (r.span() * (1. - phase.cos()) * 0.5, phase.sin().signum())
    };
    let draw = |at, x, begin| Contact::Draw {
        at,
        point: [x, 0.],
        begin,
    };
    road.advance(0., &[draw(0., -4., true), draw(0., -1., false)]);
    for (t, x) in [(0.7, 1.), (3.1, 4.)] {
        let before = progress(&road, t);
        road.advance(t, &[draw(t, x, false)]);
        let after = progress(&road, t);
        assert!((before.0 - after.0).abs() < 0.00001);
        assert_eq!(before.1, after.1);
    }
}
