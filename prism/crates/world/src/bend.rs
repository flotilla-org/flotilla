//! The horizon arc and fixed route share the same course-space inputs.
use glam::Vec3;

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Bend {
    pub(crate) route: Option<crate::route::Route>,
    curvature: f32,
    start: f32,
}

const SWELL_START: f32 = 3.5;

impl Bend {
    pub fn at(seconds: f32) -> Self {
        Self {
            route: None,
            curvature: 0.032 * (0.38 * seconds + 0.7).sin(),
            start: SWELL_START,
        }
    }

    pub fn race(seconds: f32, transition: f32) -> Self {
        let t = transition.clamp(0., 1.);
        // Leave the car envelope on the tangent at maximum lead
        // and ease the bend in as the launch lens becomes the chase lens.
        Self {
            route: None,
            curvature: 0.035 * (0.84 * seconds + 0.7).sin() * t * t * (3. - 2. * t),
            start: 5.,
        }
    }

    pub fn circuit(seconds: f32, transition: f32) -> Self {
        let t = transition.clamp(0., 1.);
        Self {
            route: Some(crate::route::Route::new(seconds, t * t * (3. - 2. * t))),
            ..Self::default()
        }
    }

    pub fn camera(self, mut camera: crate::Camera) -> crate::Camera {
        if let Some(route) = self.route {
            camera.eye = route.point(camera.eye);
            camera.target = route.point(camera.target);
        }
        camera
    }

    pub(crate) fn is_straight(self) -> bool {
        self.route.is_none() && self.curvature == 0.
    }

    pub(crate) fn uniform(self) -> [f32; 4] {
        [
            self.curvature,
            self.start,
            if self.route.is_some() { -1. } else { 39. },
            12.,
        ]
    }

    /// Local cross-section of a light fixed to a station. Match place() in
    /// world.slang, including its interpolated route tangent on Circuit.
    #[cfg(feature = "racing")]
    pub(crate) fn station(self, z: f32) -> (Vec3, Vec3) {
        if let Some(route) = self.route {
            let u = z.floor();
            let a = route.yaw(u);
            let b = route.yaw(u + 1.);
            let right = |yaw: f32| Vec3::new(yaw.cos(), 0., -yaw.sin());
            let center = route.point(Vec3::Z * z);
            return (center, right(a).lerp(right(b), z - u).normalize());
        }
        let k = self.curvature;
        if k == 0. || z <= self.start {
            return (Vec3::Z * z, Vec3::X);
        }
        let (s, c) = (k * (z - self.start)).sin_cos();
        (
            Vec3::new(s * s / (k * (1. + c)), 0., self.start + s / k),
            Vec3::new(c, 0., -s),
        )
    }

    pub(crate) fn inverse(self, p: Vec3) -> Vec3 {
        if let Some(route) = self.route {
            return route.inverse(p);
        }
        let k = self.curvature;
        if k == 0. || p.z <= self.start {
            return p;
        }
        let z = p.z - self.start;
        let a = 1. - k * p.x;
        let b = k * z;
        let x = (2. * p.x - k * (p.x * p.x + z * z)) / (1. + a.hypot(b));
        Vec3::new(x, p.y, self.start + b.atan2(a) / k)
    }
}

#[cfg(feature = "performance")]
#[test]
fn screen_pick_recovers_cue_distance_through_both_turns() {
    for (camera, start, max) in [
        (crate::swell::camera(0), SWELL_START, 0.032),
        (
            crate::viewpoint(0, [0., 0., 0., 0., 0., 0., 6., 0.]),
            Bend::race(0., 1.).start,
            0.035,
        ),
    ] {
        for k in [-max, -0.000001_f32, 0., 0.000001, max] {
            let bend = Bend {
                route: None,
                curvature: k,
                start,
            };
            for x in [-3., 0., 3.] {
                for z in [0., start, 10., 21., 34.] {
                    let d = (z - start).max(0.);
                    let (s, c) = (k * d).sin_cos();
                    let p = if k == 0. || d == 0. {
                        Vec3::new(x, 0., z)
                    } else {
                        Vec3::new(c * x + s * s / (k * (1. + c)), 0., start + s / k - x * s)
                    };
                    let q = camera.matrix(2.).project_point3(p);
                    let [px, pz] = camera
                        .course_hit(2., [0.5 + 0.5 * q.x, 0.5 - 0.5 * q.y], bend)
                        .unwrap();
                    assert!(
                        (px - x).abs() < 0.005 && (pz - z).abs() < 0.01,
                        "{k} {x} {z} => {px} {pz}"
                    );
                }
            }
        }
    }
}

#[cfg(feature = "performance")]
#[test]
fn full_lead_and_reversal_keep_cars_and_contacts_on_the_tangent() {
    let mut out = crate::Output::default();
    for tick in 0..480 {
        let time = tick as f32 / 60.;
        let lead = if (tick / 60) % 2 == 0 { -1. } else { 1. };
        out.mesh.geometry.vertices.clear();
        out.mesh.geometry.indices.clear();
        out.contacts.clear();
        let input = crate::Input {
            ground: crate::Ground::road(&[0.5; 256]),
            fingers: [None; 2],
            state: [time, 0., 0., lead, 0., 0., 6., 0.],
        };
        crate::COUPES.produce.unwrap()(&input, &mut out);
        crate::COUPES.geometry.unwrap()(&input, &out.published, &mut out.mesh);
        crate::TRACKSIDE.geometry.unwrap()(&input, &out.published, &mut out.mesh);
        let start = Bend::race(time, 1.).start;
        assert_eq!(out.contacts.len(), 8);
        assert!(out.contacts.iter().all(|tyre| tyre.sole.z < start));
        assert!(out
            .mesh
            .geometry
            .vertices
            .iter()
            .filter(|v| v.position[3] != 5.)
            .all(|v| v.position[2] < start));
        assert!(out
            .mesh
            .geometry
            .vertices
            .iter()
            .any(|v| v.position[2] > start));
    }
}
