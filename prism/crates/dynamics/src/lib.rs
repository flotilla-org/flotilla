//! Fixed-step rigid bodies. All points and loads use metres, seconds and kilograms.
use box3d_rust::{body::*, hull::make_box_hull, shape::create_hull_shape, types::*, world::World};
use glam::{Quat, Vec3};
use std::sync::atomic::{AtomicUsize, Ordering};

// Box3D 0.5 initializes every standalone World with world_id = 0.
// Keep an independent identity across moves and simulation replacement.
static NEXT_OWNER: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Body {
    owner: usize,
    id: box3d_rust::id::BodyId,
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub position: Vec3,
    pub orientation: Quat,
}

pub struct Simulation {
    owner: usize,
    world: World,
    dt: f32,
}

fn pack(p: Vec3) -> box3d_rust::Vec3 {
    box3d_rust::Vec3 {
        x: p.x,
        y: p.y,
        z: p.z,
    }
}
fn unpack(p: box3d_rust::Vec3) -> Vec3 {
    Vec3::new(p.x, p.y, p.z)
}

impl Simulation {
    pub fn new(hz: u32, gravity: Vec3) -> Self {
        assert!(hz > 0 && gravity.is_finite());
        let mut d = default_world_def();
        d.gravity = pack(gravity);
        Self {
            owner: NEXT_OWNER
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("simulation identity exhausted"),
            world: World::new(&d),
            dt: 1. / hz as f32,
        }
    }

    /// Always awake while sampling externally imposed loads.
    pub fn cuboid(&mut self, position: Vec3, size: Vec3, mass: f32) -> Body {
        assert!(
            position.is_finite()
                && size.is_finite()
                && size.min_element() > 0.
                && mass.is_finite()
                && mass > 0.
        );
        let mut d = default_body_def();
        d.position = pack(position);
        d.type_ = BodyType::Dynamic;
        d.enable_sleep = false;
        let b = create_body(&mut self.world, &d);
        let mut shape = default_shape_def();
        shape.density = mass / (size.x * size.y * size.z);
        let h = size * 0.5;
        create_hull_shape(
            &mut self.world,
            b,
            &shape,
            &make_box_hull(h.x, h.y, h.z).base,
        );
        Body {
            owner: self.owner,
            id: b,
        }
    }

    pub fn owns(&self, body: Body) -> bool {
        body.owner == self.owner
    }

    fn checked(&self, body: Body) -> box3d_rust::id::BodyId {
        assert!(self.owns(body), "body belongs to another simulation");
        body.id
    }

    pub fn pose(&self, b: Body) -> Pose {
        let t = body_get_transform(&self.world, self.checked(b));
        Pose {
            position: unpack(t.p),
            orientation: Quat::from_xyzw(t.q.v.x, t.q.v.y, t.q.v.z, t.q.s),
        }
    }

    /// World position and velocity at a local attachment, including rotation.
    pub fn point(&self, b: Body, local: Vec3) -> (Vec3, Vec3) {
        let p = body_get_world_point(&self.world, self.checked(b), pack(local));
        (
            unpack(p),
            unpack(body_get_world_point_velocity(
                &self.world,
                self.checked(b),
                p,
            )),
        )
    }

    pub fn impulse(&mut self, b: Body, world: Vec3, j: Vec3) {
        let id = self.checked(b);
        body_apply_linear_impulse(&mut self.world, id, pack(j), pack(world), true)
    }

    /// Accumulate a force at a world-space point for the next step only.
    /// Other components still observe the same pose and velocity until step().
    pub fn force(&mut self, b: Body, world: Vec3, f: Vec3) {
        let id = self.checked(b);
        body_apply_force(&mut self.world, id, pack(f), pack(world), true)
    }

    pub fn step(&mut self) {
        self.world.step(self.dt, 1);
    }
    /// Visit touching shape pairs after a step. Impulses are summed over
    /// manifold points, in N·s, and may be zero even with points present.
    /// Sample once per simulation step if accumulating over time.
    pub fn contacts(&self, body: Body) -> impl Iterator<Item = Contact> + '_ {
        use box3d_rust::shape::shape_get_body;
        let id = self.checked(body);
        let capacity = body_get_contact_capacity(&self.world, id) as usize;
        body_get_contact_data(&self.world, id, capacity)
            .into_iter()
            .map(move |pair| {
                let a = shape_get_body(&self.world, pair.shape_id_a);
                let other = if a == id {
                    shape_get_body(&self.world, pair.shape_id_b)
                } else {
                    a
                };
                let mut normal_impulse = 0.;
                let mut impulse = Vec3::ZERO;
                for m in pair.manifolds {
                    let j: f32 = m.points[..m.point_count as usize]
                        .iter()
                        .map(|p| p.total_normal_impulse)
                        .sum();
                    normal_impulse += j;
                    impulse += unpack(m.normal) * j + unpack(m.friction_impulse);
                }
                Contact {
                    other: Body {
                        owner: self.owner,
                        id: other,
                    },
                    normal_impulse,
                    impulse: if a == id { -impulse } else { impulse },
                }
            })
    }
}

/// Pair response over the last fixed step. This does not
/// imply a new impact or identify a geometric anchor for placement.
#[derive(Clone, Copy)]
pub struct Contact {
    pub other: Body,
    /// Scalar compression, summed before projection.
    pub normal_impulse: f32,
    /// World-space impulse applied to the queried body, including friction.
    pub impulse: Vec3,
}
