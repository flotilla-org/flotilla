//! Poses for the two duellists. Reads the duel and never writes to it.
use crate::{assets::Model, duel::*};
use glam::{vec3, EulerRot, Mat4, Quat, Vec2, Vec3};
use std::f32::consts::PI;

/// Metres from sole to crest.
pub const TALL: f32 = 2.05;
pub const BONES: usize = 15;
const HIPS: usize = 0;
const CHEST: usize = 1;
const HEAD: usize = 2;
/// Limb roots, right then left: arm, fore, hand and thigh, shin, foot.
const ARM: [usize; 2] = [3, 9];
const LEG: [usize; 2] = [6, 12];

/// Every value blends in a straight line, so poses can be mixed freely.
/// Axes are the figure's own: right, up, forward. Turns are pitch, yaw, roll.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    /// Shift of the hips from standing.
    pub hips: Vec3,
    pub turn: Vec3,
    pub chest: Vec3,
    pub head: Vec3,
    /// Direction of each upper arm and forearm.
    pub arm: [Vec3; 2],
    pub fore: [Vec3; 2],
    /// Ankles, and how far the toes point down.
    pub foot: [Vec3; 2],
    pub toe: [f32; 2],
    /// Tumble of the whole figure about its middle.
    pub spin: Vec3,
}
impl Pose {
    fn stand() -> Self {
        Self {
            hips: vec3(0., -0.07, 0.),
            turn: Vec3::ZERO,
            chest: vec3(0.08, 0., 0.),
            head: vec3(-0.04, 0., 0.),
            arm: [vec3(0.42, -0.9, 0.05), vec3(-0.42, -0.9, 0.05)],
            fore: [vec3(0.28, -0.72, 0.62), vec3(-0.28, -0.72, 0.62)],
            foot: [vec3(0.2, 0.12, -0.06), vec3(-0.2, 0.12, 0.08)],
            toe: [0.; 2],
            spin: Vec3::ZERO,
        }
    }
    pub fn mix(&mut self, to: &Self, k: f32) {
        let v = |a: &mut Vec3, b: Vec3| *a += (b - *a) * k;
        v(&mut self.hips, to.hips);
        v(&mut self.turn, to.turn);
        v(&mut self.chest, to.chest);
        v(&mut self.head, to.head);
        v(&mut self.spin, to.spin);
        for i in 0..2 {
            v(&mut self.arm[i], to.arm[i]);
            v(&mut self.fore[i], to.fore[i]);
            v(&mut self.foot[i], to.foot[i]);
            self.toe[i] += (to.toe[i] - self.toe[i]) * k;
        }
    }
}

/// One duellist between ticks. This is only for show.
#[derive(Clone, Copy, Debug)]
pub struct Body {
    pub pose: Pose,
    stride: f32,
    round: u32,
}
impl Default for Body {
    fn default() -> Self {
        Self {
            pose: Pose::stand(),
            stride: 0.,
            round: 0,
        }
    }
}

/// The pose an act asks for, and how fast to get there.
fn wanted(d: &Duel, i: usize, stride: f32) -> (Pose, f32) {
    let me = &d.who[i];
    let foe = &d.who[1 - i];
    let time = d.time() + i as f32 * 1.7;
    let mut p = Pose::stand();
    let breath = (time * 2.1).sin();
    p.hips.y += breath * 0.008;
    p.chest.x += breath * 0.018;
    let run = Vec2::new(
        me.run.dot(Vec2::new(me.face.y, -me.face.x)),
        me.run.dot(me.face),
    );
    let pace = (run.length() / WALK).min(1.3);
    if pace > 0.02 {
        let dir = run.normalize();
        for k in 0..2 {
            let (s, c) = (stride + k as f32 * PI).sin_cos();
            let reach = s * 0.36 * pace;
            p.foot[k].x += dir.x * reach;
            p.foot[k].z = p.foot[k].z * (1. - pace.min(1.)) + dir.y * reach;
            p.foot[k].y += c.max(0.) * 0.2 * pace;
            p.toe[k] = -s * 0.5 * pace * dir.y;
            p.arm[k].z -= s * 0.5 * pace * dir.y;
            p.fore[k].z -= s * 0.35 * pace * dir.y;
        }
        p.hips.y += (stride * 2.).cos() * 0.025 * pace;
        p.chest.x += 0.16 * pace * dir.y;
        p.chest.z -= 0.12 * pace * dir.x;
        p.turn.y = stride.sin() * 0.14 * pace;
        p.chest.y = -stride.sin() * 0.24 * pace;
    }
    let mut fast = 0.16;
    match me.act {
        Act::Count { t, .. } => {
            // Spear up and back, shaking harder as the charge grows.
            let since = TALLY
                .iter()
                .rev()
                .find(|x| t >= x.1)
                .map_or(99, |x| t - x.1);
            let kick = (1. - since as f32 / 16.).max(0.);
            let load = (t as f32 / TALLY[4].1 as f32).min(1.);
            let shake = (d.tick as f32 * 1.9).sin() * 0.05 * load;
            p.hips += vec3(0.03, -0.08 - 0.08 * load - 0.05 * kick, -0.08 - 0.06 * load);
            p.turn.y += 0.45;
            p.chest += vec3(-0.12 - 0.12 * load, 0.25, 0.);
            p.head = vec3(0.05, -0.6, 0.);
            p.arm[0] = vec3(0.55, 0.75 + shake, -0.35);
            p.fore[0] = vec3(0.1, 1., -0.05 - shake);
            p.arm[1] = vec3(-0.35, 0.05 + shake, 0.9);
            p.fore[1] = vec3(-0.05, 0.25, 0.95);
            fast = 0.24;
        }
        Act::Loose { t } => {
            let k = 1. - t as f32 / LOOSE as f32;
            p.hips += vec3(-0.02, -0.14, 0.22) * k;
            p.turn.y = -0.55 * k;
            p.chest = vec3(0.45, -0.45, 0.) * k;
            p.head = vec3(-0.3, 0.7, 0.) * k;
            p.arm[0] = vec3(0.1, 0.05, 1.);
            p.fore[0] = vec3(-0.05, -0.05, 1.);
            p.arm[1] = p.arm[1].lerp(vec3(-0.6, -0.4, -0.6), k);
            p.foot[0] = p.foot[0].lerp(vec3(0.18, 0.2, -0.45), k);
            p.foot[1] = p.foot[1].lerp(vec3(-0.18, 0.12, 0.4), k);
            fast = 0.45;
        }
        Act::Whistle { t, .. } => {
            let blow = if t < 8 { -0.22 } else { 0.18 };
            p.hips += vec3(0., -0.1, -0.02);
            p.chest = vec3(blow, 0., 0.);
            p.head = vec3(-blow * 0.8, 0., 0.);
            p.arm[1] = vec3(-0.5, -0.38, 0.75);
            p.fore[1] = vec3(0.62, 0.66, 0.28);
            p.arm[0] = vec3(0.85, 0.1, 0.35);
            p.fore[0] = vec3(0.45, 0.8, 0.35);
            p.foot = [vec3(0.27, 0.12, -0.1), vec3(-0.27, 0.12, 0.1)];
            fast = 0.3;
        }
        Act::Cast { t } if t < CAST_WINDUP => {
            p.hips += vec3(0.05, -0.1, -0.16);
            p.turn.y = 0.7;
            p.chest = vec3(-0.22, 0.5, 0.1);
            p.head = vec3(0., -0.9, 0.);
            p.arm[0] = vec3(0.5, 0.45, -0.75);
            p.fore[0] = vec3(0.1, 0.85, -0.2);
            p.arm[1] = vec3(-0.2, 0.1, 0.95);
            p.fore[1] = vec3(-0.05, 0.2, 0.95);
            p.foot = [vec3(0.26, 0.12, -0.38), vec3(-0.18, 0.2, 0.36)];
            fast = 0.2;
        }
        Act::Cast { t } => {
            let k = 1. - ((t - CAST_WINDUP) as f32 / (CAST_END - CAST_WINDUP) as f32).min(1.);
            p.hips += vec3(-0.02, -0.16, 0.24) * k;
            p.turn.y = -0.6 * k;
            p.chest = vec3(0.5, -0.5, 0.) * k;
            p.head = vec3(-0.35, 0.8, 0.) * k;
            p.arm[0] = p.arm[0].lerp(vec3(-0.25, -0.3, 0.9), k);
            p.fore[0] = p.fore[0].lerp(vec3(-0.5, -0.65, 0.5), k);
            p.arm[1] = p.arm[1].lerp(vec3(-0.6, -0.4, -0.6), k);
            p.foot[0] = p.foot[0].lerp(vec3(0.18, 0.2, -0.5), k);
            p.foot[1] = p.foot[1].lerp(vec3(-0.18, 0.12, 0.42), k);
            p.toe[0] = 0.7 * k;
            fast = 0.38;
        }
        Act::Dodge { t, dir } => {
            let k = t as f32 / DODGE as f32;
            let side = dir.dot(Vec2::new(me.face.y, -me.face.x));
            let on = dir.dot(me.face);
            let air = (k * PI).sin();
            p.hips.y += 0.62 * air - 0.12;
            p.turn = vec3(0.5 * on, 0., -0.5 * side) * air;
            p.chest = vec3(0.35, 0., -0.3 * side);
            p.arm = [vec3(0.85, 0.1, -0.3), vec3(-0.85, 0.1, -0.3)];
            p.fore = [vec3(0.6, 0.5, 0.2), vec3(-0.6, 0.5, 0.2)];
            p.foot = [
                vec3(0.22 - side * 0.3, 0.12 + 0.75 * air, 0.15 - on * 0.3),
                vec3(-0.22 - side * 0.3, 0.12 + 0.55 * air, -0.1 - on * 0.4),
            ];
            p.toe = [0.5 * air, 0.7 * air];
            fast = 0.34;
        }
        Act::Fall { t, whistled } => {
            // On the back, looking up at the floor that went.
            let w = t as f32 * 0.13;
            let k = (t as f32 / 50.).min(1.);
            p.spin = vec3(
                -1.15 * k,
                (time * 1.3).sin() * 0.25,
                (time * 0.9).sin() * 0.2,
            );
            p.hips = Vec3::ZERO;
            p.chest = vec3(-0.3, 0., 0.);
            p.head = vec3(0.5, 0., 0.);
            p.arm = [
                vec3(0.9, 0.35 + 0.3 * w.sin(), 0.35),
                vec3(-0.9, 0.35 - 0.3 * w.cos(), 0.35),
            ];
            p.fore = [
                vec3(0.55, 0.4 + 0.5 * (w * 1.3).cos(), 0.7),
                vec3(-0.55, 0.4 + 0.5 * w.sin(), 0.7),
            ];
            p.foot = [
                vec3(0.26, 0.4 + 0.12 * w.sin(), 0.42 + 0.14 * w.cos()),
                vec3(-0.26, 0.3 - 0.12 * w.sin(), 0.3 - 0.16 * w.cos()),
            ];
            p.toe = [0.6; 2];
            if whistled.is_some() {
                p.arm[1] = vec3(-0.5, -0.38, 0.75);
                p.fore[1] = vec3(0.62, 0.66, 0.28);
            }
            fast = 0.14;
        }
        Act::Rise { t, .. } => {
            let k = t as f32 / 84.;
            // Reach out of the shaft, then spot the landing before the feet unfold.
            let tuck = (PI * k).sin() * ((0.92 - k) / 0.18).clamp(0., 1.);
            let open = ((k - 0.52) / 0.38).clamp(0., 1.);
            p.hips.y = -0.09 + 0.08 * tuck;
            p.turn.y = 0.68 * tuck;
            p.chest = vec3(-0.26 + 0.54 * open, -0.25 * tuck, -0.15 * tuck);
            p.head = vec3(-0.22 + 0.44 * open, -0.43 * tuck, 0.);
            p.arm[0] = vec3(0.46 + 0.42 * open, 0.9 - 1.1 * open, -0.24);
            p.fore[0] = vec3(0.18, 0.98, 0.3 * open);
            p.arm[1] = vec3(-0.9, 0.38 - 0.58 * open, 0.35);
            p.fore[1] = vec3(-0.48, 0.8 - 1.25 * open, 0.52);
            p.foot[0] += vec3(0., 0.21, -0.25) * tuck;
            p.foot[1] += vec3(0., 0.46, 0.26) * tuck;
            p.toe = [0.84 * tuck, 0.25 * tuck];
            fast = 0.3;
        }
        Act::Free if me.guard > 0 => {
            // The save grants a short guard. Sink over the leading knee, then push off.
            let sink = (me.guard as f32 / 32.).min(1.);
            p.hips += vec3(-0.08, -0.29, 0.04) * sink;
            p.chest += vec3(0.58, -0.24, 0.14) * sink;
            p.head += vec3(-0.52, 0.24, 0.) * sink;
            p.arm[0] = p.arm[0].lerp(vec3(0.8, -0.44, -0.45), sink);
            p.fore[0] = p.fore[0].lerp(vec3(0.24, 0.78, 0.55), sink);
            p.arm[1] = p.arm[1].lerp(vec3(-0.52, -0.84, 0.25), sink);
            p.fore[1] = p.fore[1].lerp(vec3(-0.1, -0.95, 0.15), sink);
            fast = 0.38;
        }
        Act::Down if me.y < -1. => {
            p.spin = vec3(-1.6, time * 1.1, time * 0.8);
            p.foot = [vec3(0.2, 0.7, 0.4), vec3(-0.2, 0.55, 0.3)];
        }
        Act::Down => {
            // Struck. Folded on the backs of the pigs.
            p.hips = vec3(0.05, -0.74, -0.3);
            p.turn = vec3(-1.05, 0.3, 0.2);
            p.chest = vec3(-0.2, 0., 0.2);
            p.head = vec3(-0.4, 0.5, 0.);
            p.arm = [vec3(0.9, -0.25, -0.2), vec3(-0.9, -0.15, 0.1)];
            p.fore = [vec3(0.9, -0.2, 0.3), vec3(-0.8, 0.1, 0.5)];
            p.foot = [vec3(0.3, 0.12, 0.45), vec3(-0.25, 0.1, 0.6)];
            fast = 0.12;
        }
        Act::Free => {
            let won = match d.phase {
                Phase::Point {
                    loser: Some(loser),
                    t,
                    why,
                }
                | Phase::Over { loser, t, why }
                    if loser != i =>
                {
                    Some((t, why))
                }
                _ => None,
            };
            if let Some((t, why)) = won {
                // Follow the loser down, gather over the right boot, then stamp once.
                let ramp = |start: f32, span: f32| ((t as f32 - start) / span).clamp(0., 1.);
                let look = if matches!(why, Verdict::Fell(..)) {
                    0.52
                } else {
                    0.16
                };
                let lift = ramp(14., 24.) - ramp(38., 9.);
                let impact = ramp(44., 5.) - ramp(49., 16.);
                let salute = ramp(30., 16.);
                let rest = ramp(104., 48.);
                let reach = salute - 0.6 * rest;
                p.hips += vec3(0.13 * lift, -0.1 * (1. - salute) - 0.235 * impact, 0.);
                p.chest += vec3(
                    0.24 - 0.54 * salute + 0.18 * rest,
                    0.36 - 0.65 * salute,
                    -0.18 * lift,
                );
                p.head = vec3(
                    look * (1. - salute) - 0.17 * reach + 0.22 * rest,
                    -p.chest.y,
                    0.,
                );
                p.arm[0] = vec3(0.65 - 0.36 * reach, -0.65 + 1.6 * reach, 0.18);
                p.fore[0] = vec3(0.1, 0.94, 0.48 - 0.36 * reach);
                p.arm[1] = vec3(
                    -0.46 - 0.48 * reach,
                    -0.66 + 0.84 * reach,
                    0.46 - 0.63 * reach,
                );
                p.fore[1] = vec3(0.52 - 0.74 * reach, 0.62 - 1.2 * rest, 0.45);
                p.foot[1] += vec3(-0.1 * ramp(18., 20.), 0.31 * lift, 0.16 * lift);
                p.toe[1] = 0.48 * lift;
                fast = 0.29;
            } else if matches!(foe.act, Act::Count { .. }) && matches!(d.phase, Phase::Fight(_)) {
                // Being counted. Low, and wary of the ground.
                p.hips.y -= 0.09;
                p.chest.x += 0.16;
                p.arm = [vec3(0.7, -0.6, 0.2), vec3(-0.7, -0.6, 0.2)];
                p.head.x = 0.12;
            }
        }
    }
    (p, fast)
}

impl Body {
    pub fn tick(&mut self, d: &Duel, i: usize) {
        let me = &d.who[i];
        if self.round != d.round {
            // A new round is a cut, not a movement.
            *self = Self {
                round: d.round,
                ..Self::default()
            };
        }
        self.stride += me.run.length() * DT_STRIDE;
        if me.run.length() < 0.2 {
            // Settle with both feet down.
            self.stride += (self.stride / PI).round() * PI * 0.06 - self.stride * 0.06;
        }
        let (to, fast) = wanted(d, i, self.stride);
        self.pose.mix(&to, fast);
    }
}
const DT_STRIDE: f32 = 4.3 / HZ as f32;

fn euler(v: Vec3) -> Quat {
    Quat::from_euler(EulerRot::YXZ, v.y, v.x, v.z)
}
fn arc(from: Vec3, to: Vec3) -> Quat {
    Quat::from_rotation_arc(from.normalize_or(Vec3::NEG_Y), to.normalize_or(Vec3::NEG_Y))
}

/// Skin matrices for the figure, then one for the thing in its right hand.
pub fn frame(
    rest: &Model,
    pose: &Pose,
    at: Vec3,
    face: Vec2,
    point: Option<Vec3>,
) -> [Mat4; BONES + 1] {
    let j = |b: usize| rest.bones[b].1 * TALL;
    let mut turn = [Quat::IDENTITY; BONES];
    let mut spot = [Vec3::ZERO; BONES];
    turn[HIPS] = euler(pose.turn);
    spot[HIPS] = j(HIPS) + pose.hips;
    turn[CHEST] = turn[HIPS] * euler(pose.chest);
    spot[CHEST] = spot[HIPS] + turn[HIPS] * (j(CHEST) - j(HIPS));
    turn[HEAD] = turn[CHEST] * euler(pose.head);
    spot[HEAD] = spot[CHEST] + turn[CHEST] * (j(HEAD) - j(CHEST));
    for s in 0..2 {
        let [a, f, h] = [0, 1, 2].map(|k| ARM[s] + k);
        turn[a] = turn[CHEST] * arc(j(f) - j(a), pose.arm[s]);
        spot[a] = spot[CHEST] + turn[CHEST] * (j(a) - j(CHEST));
        turn[f] = turn[CHEST] * arc(j(h) - j(f), pose.fore[s]);
        spot[f] = spot[a] + turn[a] * (j(f) - j(a));
        turn[h] = turn[f];
        spot[h] = spot[f] + turn[f] * (j(h) - j(f));

        // Two bones reach for the ankle, with the knee forward.
        let [t, n, a] = [0, 1, 2].map(|k| LEG[s] + k);
        spot[t] = spot[HIPS] + turn[HIPS] * (j(t) - j(HIPS));
        let (up, low) = (j(n).distance(j(t)), j(a).distance(j(n)));
        let way = pose.foot[s] - spot[t];
        let far = way.length().clamp(0.2, (up + low) * 0.998);
        let way = way.normalize_or(Vec3::NEG_Y);
        let side = if s == 0 { 0.25 } else { -0.25 };
        let pole = turn[HIPS] * vec3(side, 0.05, 1.);
        let bend = (pole - way * pole.dot(way)).normalize_or(Vec3::Z);
        let along = (up * up - low * low + far * far) / (2. * far);
        let knee = way * along + bend * (up * up - along * along).max(0.).sqrt();
        turn[t] = arc(j(n) - j(t), knee);
        spot[n] = spot[t] + knee;
        turn[n] = arc(j(a) - j(n), way * far - knee);
        spot[a] = spot[t] + way * far;
        turn[a] = Quat::from_rotation_x(pose.toe[s]);
    }
    let middle = Vec3::Y * 0.5 * TALL;
    let world = Mat4::from_rotation_translation(Quat::from_rotation_y(face.x.atan2(face.y)), at)
        * Mat4::from_translation(middle)
        * Mat4::from_quat(euler(pose.spin))
        * Mat4::from_translation(-middle);
    std::array::from_fn(|b| {
        if b < BONES {
            world
                * Mat4::from_rotation_translation(turn[b], spot[b])
                * Mat4::from_translation(-j(b))
                * Mat4::from_scale(Vec3::splat(TALL))
        } else {
            let h = ARM[0] + 2;
            let palm = world.transform_point3(spot[h] + turn[h] * vec3(0.02, -0.09, 0.));
            let along = match point {
                Some(p) => (p - palm).normalize_or(Vec3::Y),
                // Carried across the forearm, point up and forward.
                None => world
                    .transform_vector3(turn[h] * vec3(-0.1, 0.35, 1.))
                    .normalize(),
            };
            Mat4::from_scale_rotation_translation(
                Vec3::splat(SPEAR),
                Quat::from_rotation_arc(Vec3::Z, along),
                palm + along * 0.12 * SPEAR,
            )
        }
    })
}
pub const SPEAR: f32 = 1.75;

/// The returning boot reaches the ground on point tick 47. Keep this in
/// presentation time so skipping or replaying a point needs no event log.
pub fn stamp(d: &Duel) -> Option<(usize, u32)> {
    let (winner, age) = match d.phase {
        Phase::Point {
            loser: Some(i), t, ..
        }
        | Phase::Over { loser: i, t, .. } => (1 - i, t.checked_sub(47)?),
        _ => return None,
    };
    let me = &d.who[winner];
    (age < 2 * HZ && matches!(me.act, Act::Free)).then_some((winner, age))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{assets, tape};

    /// Every frame of the sample match keeps finite joints and planted, level feet.
    #[test]
    fn stamp_has_one_onset_and_no_draw_or_restart_echo() {
        let mut d = Duel::new(4);
        let why = Verdict::Fell(Cause::Walked, "NO WHISTLE");
        for loser in [Some(1), Some(0), None] {
            let mut hits = vec![];
            for t in 0..300 {
                d.phase = Phase::Point { t, loser, why };
                if let Some((at, 0)) = stamp(&d) {
                    hits.push((t, at));
                }
            }
            let expected: Vec<_> = loser.map(|i| (47, 1 - i)).into_iter().collect();
            assert_eq!(hits, expected);
            assert!(stamp(&d).is_none());
            d.phase = Phase::Ready(0);
            assert!(stamp(&d).is_none());
        }
    }

    #[test]
    fn bodies_hold_together_through_a_match() {
        let models = assets::duellists();
        let tape = tape::Tape::parse(include_str!("../takes/close.txt")).unwrap();
        let mut d = Duel::new(tape.seed);
        let mut bodies = [Body::default(); 2];
        for k in &tape.keys {
            d.step(*k);
            for i in 0..2 {
                bodies[i].tick(&d, i);
                let me = &d.who[i];
                let m = frame(&models[i], &bodies[i].pose, me.pos(), me.face, None);
                let head = m[HEAD].transform_point3(models[i].bones[HEAD].1);
                assert!(head.is_finite(), "tick {}", d.tick);
                assert!(
                    head.distance(me.pos()) < TALL * 1.3,
                    "tick {} {head}",
                    d.tick
                );
                if me.act == Act::Free && me.run.length() < 0.05 {
                    for f in LEG {
                        let y = m[f + 2].transform_point3(models[i].bones[f + 2].1).y;
                        assert!((y - me.y) < 0.9, "tick {} foot {y}", d.tick);
                    }
                }
            }
        }
    }
}
