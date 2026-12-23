//! Optional simulations, procedural models and scene recipes.
use super::*;
mod behaviours;
mod modules;
pub(crate) mod sheets;
use behaviours::Archive;
pub use behaviours::Drive;
pub use modules::Module;
mod publications;
pub use publications::Publications;
mod basin;
pub(crate) mod twin;
pub use twin::TwinRoad;
pub struct Ground<'a> {
    twin: Option<&'a TwinRoad>,
    single_bank: Option<&'a TwinRoad>,
    travel: f32,
    banks: Option<&'a wet::BankWaves>,
    // envelope [0..1] sampled from z=-12 through +39 m, spacing 0.2 m
    pub wave: &'a [f32; 256],
    bands: &'a [[f32; 3]; 256],
    basin: bool,
    sea: bool,
    launch: bool,
    pub(crate) course: Bend,
}
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub sole: Vec3,
    pub velocity: Vec3,
    pub age: f32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Impulse {
    pub x: f32,
    pub z: f32,
    pub age: f32,
    pub power: f32,
    /// Distance in course coordinates during the last 60 Hz tick.
    /// None retains the radial point-source model.
    pub sweep: Option<[f32; 2]>,
}
#[derive(Default, Debug, PartialEq)]
pub struct Fluid {
    pub strikes: Vec<[f32; 4]>,
    pub foam: Vec<[f32; 4]>,     // x,z,radius,coverage from archived contacts
    pub landings: Vec<[f32; 4]>, // x,z,seconds since re-entry, normal momentum
    spray: Vec<Spray>,
    pub drops: Vec<[f32; 4]>, // xyz,radius
    pub impulses: Vec<Impulse>,
}

#[cfg(feature = "bells")]
mod bells;
#[cfg(feature = "racing")]
pub(crate) mod dynamics;
#[cfg(feature = "racing")]
pub use geometry::causeway;
#[cfg(feature = "boats")]
pub use geometry::swell;
#[cfg(feature = "soundstage")]
mod soundstage;
pub(crate) const BANK: f32 = 5.1;
const SPEED: f32 = crate::rail::SWELL_SPEED;
mod wet;
pub use wet::{BankSource, BankWaves, BasinSurface, Pool, SwellFrame};
#[cfg(feature = "performance")]
impl Sun {
    pub fn performance(state: [f32; 8]) -> Self {
        let level = if state[4] < 0. {
            0.32
        } else {
            state[4].min(1.)
        };
        let elevation = 0.138 + 0.13 * level + 0.04 * state[5].clamp(0., 1.);
        Self {
            bend: Bend::default(),
            shaft: [0.; 4],
            time: state[0],
            speed: if state[6] == 6. { RACE.speed } else { 0. },
            direction: Vec3::new(-0.4, elevation, 1.).normalize(),
        }
    }
}
pub struct Input<'a> {
    pub ground: Ground<'a>,
    pub state: [f32; 8],
    /// Projected points in world XZ, independent of screen size.
    pub fingers: [Option<[f32; 2]>; 2],
}
/// A world-space subject published by the component that poses the mesh.
#[derive(Clone, Copy)]
pub struct VehiclePose {
    pub cabin: Vec3,
    pub axes: glam::Mat3,
}
#[cfg(feature = "racing")]
pub use dynamics::RaceFrame;

#[derive(Default)]
pub struct Output {
    /// Private component state lives until a seek, gap or change of recipe.
    pub memory: Publications,
    /// Current tick only. Suitable for camera targets and telemetry.
    pub published: Publications,
    /// Records associated with the contacts, retained over the wake horizon.
    pub annotations: Publications,
    pub mesh: Mesh,
    pub contacts: Vec<Probe>,
}
pub type Component = fn(&Input, &mut Output);
pub type Receiver = fn(&Pool, &mut Mesh);
pub(crate) type History = std::collections::VecDeque<(u64, Vec<Probe>, Archive)>;
/// An observation of the solved surface. Effects can append geometry without
/// feeding back into the solver or advancing time for another camera.
pub struct SurfaceFrame<'a> {
    pub ground: &'a Ground<'a>,
    pub pool: &'a Pool,
    pub tick: u64,
    pub speed: f32,
    history: &'a History,
    scope: Option<prism_core::instances::InstanceId>,
}
impl SurfaceFrame<'_> {
    pub fn annotated(&self) -> impl DoubleEndedIterator<Item = (u64, &[Probe], &Publications)> {
        self.history
            .iter()
            .map(|(tick, points, records)| (*tick, points.as_slice(), records.notes(self.scope)))
    }
    pub fn contacts(&self) -> impl DoubleEndedIterator<Item = (u64, &[Probe])> {
        self.history
            .iter()
            .map(|(tick, points, _)| (*tick, points.as_slice()))
    }
}
pub type SurfaceEffect = fn(&SurfaceFrame<'_>, &mut Mesh);
pub struct Recipe {
    pub mirror_bank: bool,
    pub horizon: u64,
    pub basin: bool,
    pub speed: f32,
    pub modules: &'static [&'static Module],
}

pub fn touch(i: &Input, o: &mut Output) {
    for [x, z] in i.fingers.into_iter().flatten() {
        o.contacts.push(Probe {
            sole: Vec3::new(x, -0.12, z),
            velocity: -Vec3::Y * 14.,
            age: 0.,
        });
    }
}
pub static TOUCH: Module = Module {
    produce: Some(touch),
    ..Module::new("touch")
};
#[cfg(feature = "racing")]
pub static COUPES: Module = Module {
    produce: Some(dynamics::run),
    geometry: Some(dynamics::draw),
    effect: Some(sheets::build),
    ..Module::new("racing.coupes")
};
#[cfg(feature = "racing")]
pub static TRACKSIDE: Module = Module {
    geometry: Some(geometry::track),
    ..Module::new("racing.trackside")
};
#[cfg(feature = "racing")]
pub static RACE: Recipe = Recipe {
    speed: crate::rail::WAKE_SPEED,
    mirror_bank: true,
    horizon: 36,
    basin: false,
    modules: &[&TOUCH, &COUPES, &TRACKSIDE],
};
// Contacts stay in desk coordinates while the music flows past them.
pub static OPEN_LAUNCH: Recipe = Recipe {
    basin: false,
    ..STUDIO_POOL
};
pub static STUDIO_POOL: Recipe = Recipe {
    speed: 0.,
    horizon: 96,
    mirror_bank: false,
    basin: true,
    modules: &[],
};
#[cfg(feature = "soundstage")]
pub static STRIKES: Module = Module {
    produce: Some(soundstage::strike),
    geometry: Some(|i, _, m| soundstage::waveform(i, m)),
    ..Module::new("soundstage.strikes")
};
#[cfg(feature = "soundstage")]
pub static SOUNDSTAGE: Recipe = Recipe {
    speed: 0.,
    horizon: 96,
    mirror_bank: false,
    basin: true,
    modules: &[&STRIKES, &TOUCH],
};
#[cfg(feature = "bells")]
pub static CHIMES: Module = Module {
    produce: Some(bells::play),
    receive: Some(bells::crown),
    ..Module::new("bells.chimes")
};
#[cfg(feature = "bells")]
pub static BELLS: Recipe = Recipe {
    speed: 0.,
    horizon: 96,
    mirror_bank: false,
    basin: true,
    modules: &[&CHIMES, &TOUCH],
};

#[derive(Default)]
pub struct World {
    /// Authored mounts survive extraction and swaps of the presentation mesh.
    /// The host drives these on the source clock before calling extract.
    pub mounts: Assemblies,
    /// Persistent host lighting. Module-local lights append during extraction.
    pub emitters: Emitters,
    pub output: Output,
    pub fluid: Fluid,
    pub pool: Option<Pool>,
    history: History,
    scratch: Vec<Probe>,
    selection: modules::Selection,
    cast: behaviours::Cast,
    archive: Archive,
    recipe: Option<&'static Recipe>,
}
enum Extraction {
    History,
    Pool,
    Mesh,
}

impl World {
    /// Call once per input observation. Re-drawing a tick replaces its probes.
    /// Rewinds require replay from up to 95 ticks earlier to restore the wake.
    pub fn extract(&mut self, recipe: &'static Recipe, input: &Input) -> &Mesh {
        self.extract_with(recipe, input, &[], &[])
    }
    pub fn extract_with(
        &mut self,
        recipe: &'static Recipe,
        input: &Input,
        contacts: &[Probe],
        // Time-stamped impulses are replayed by their source, unlike the
        // continuous contact samples held by the solver between ticks.
        impulses: &[Probe],
    ) -> &Mesh {
        self.update(recipe, input, contacts, impulses, Extraction::Mesh);
        &self.output.mesh
    }

    /// Catch up on contact history without tessellating the water. A receiver
    /// may still need the current height field before the next observation.
    pub fn advance_hidden(
        &mut self,
        recipe: &'static Recipe,
        input: &Input,
        contacts: &[Probe],
        impulses: &[Probe],
        sample_water: bool,
    ) {
        self.update(
            recipe,
            input,
            contacts,
            impulses,
            if sample_water {
                Extraction::Pool
            } else {
                Extraction::History
            },
        );
    }

    fn update(
        &mut self,
        recipe: &'static Recipe,
        input: &Input,
        contacts: &[Probe],
        impulses: &[Probe],
        extraction: Extraction,
    ) {
        let tick = (input.state[0] * 60.).round() as u64;
        let h = &mut self.history;
        if self.recipe.is_none_or(|r| !std::ptr::eq(r, recipe))
            || h.back()
                .is_some_and(|(t, ..)| *t > tick || tick - *t >= recipe.horizon)
        {
            h.clear();
            self.output.memory.reset();
            self.cast.reset();
        }
        self.recipe = Some(recipe);
        // A single waveform drives both cliffs. Keep the original centre
        // lane, water depth and vehicle controls independent of twin mode.
        let single_bank = if recipe.mirror_bank && input.ground.twin.is_none() {
            Some(TwinRoad::new([(input.ground.wave, input.ground.bands); 2]))
        } else {
            None
        };
        let input = &Input {
            ground: Ground {
                single_bank: single_bank.as_ref(),
                travel: recipe.speed * input.state[0],
                ..input.ground
            },
            ..*input
        };
        let basin;
        let ground = if recipe.basin {
            basin = Ground::basin();
            &basin
        } else {
            &input.ground
        };
        let out = &mut self.output;
        if matches!(extraction, Extraction::Mesh) {
            out.mesh.assemblies.snapshot_from(&self.mounts);
        } else {
            out.mesh.assemblies.clear();
        }
        out.mesh.resident = None;
        out.mesh.palette.clear();
        out.mesh.posed = 0..0;
        out.mesh.guide_indices = 0;
        out.mesh.posed_vertices = 0..0;
        out.mesh.placements.clear();
        out.mesh.panel_contacts = PanelContacts::default();
        out.mesh.alternate_stations = false;
        out.mesh.discs.samples.clear();
        out.mesh.discs.proxy = 0..0;
        out.mesh.gravel.anchors.clear();
        out.mesh.vertices.clear();
        out.mesh.indices.clear();
        out.mesh.water_indices = 0..0;
        out.mesh.glazing.clear();
        out.mesh.rigid.clear();
        out.mesh.trackside.clear();
        out.mesh.spray.clear();
        out.mesh.sheets.clear();
        out.published.reset();
        out.mesh.sky = crate::Sky::Clear;
        out.mesh.road_vehicles.clear();
        out.mesh.pairs.clear();
        out.mesh.study = None;
        out.mesh.lights.clear();
        if matches!(extraction, Extraction::Mesh) {
            out.mesh.lights.extend(self.emitters.iter().copied());
        }
        out.mesh.rings = Default::default();
        out.contacts.clear();
        out.contacts.extend_from_slice(contacts);
        let modules = self.selection.for_recipe(recipe);
        for component in modules.iter().filter_map(|m| m.produce) {
            component(input, out);
        }
        self.cast.produce(recipe, input, out, &mut self.archive);
        // Resolve penetration at impact, before archiving. Sampling the
        // *new* terrain at the old point can erase a previously wet strike.
        for p in &mut out.contacts {
            p.sole.y = p.sole.y.max(ground.height(p.sole.x, p.sole.z));
        }
        // Hold the last observation over missed ticks. Never apply a new
        // control value retroactively to contacts already in the water.
        let retire = |history: &mut History, step: u64| {
            if history
                .front()
                .is_some_and(|(t, ..)| step - *t >= recipe.horizon)
            {
                history.pop_front().unwrap()
            } else {
                Default::default()
            }
        };
        let (_, mut current, mut recycled) = if h.back().is_some_and(|(last, ..)| *last == tick) {
            h.pop_back().unwrap()
        } else {
            if let Some(&(last, ..)) = h.back() {
                for step in last + 1..tick {
                    let (_, mut points, mut records) = retire(h, step);
                    let (_, held, annotations) = h.back().unwrap();
                    points.clone_from(held);
                    records.hold(annotations);
                    h.push_back((step, points, records));
                }
            }
            retire(h, tick)
        };
        // The number of wet contacts changes with the waterline. On first
        // use inherit the producer's capacity so the ring need not regrow
        // every slot as additional panels touch the surface.
        if current.capacity() == 0 {
            current.reserve(out.contacts.capacity().min(2 * out.contacts.len()));
        }
        current.clone_from(&out.contacts);
        std::mem::swap(&mut recycled, &mut self.archive);
        std::mem::swap(&mut recycled.root, &mut out.annotations);
        out.annotations.reset();
        h.push_back((tick, current, recycled));
        while h.len() > recipe.horizon as usize {
            h.pop_front();
        }
        if matches!(extraction, Extraction::History) {
            self.pool = None;
            return;
        }
        self.scratch.clear();
        for (t, points, _) in h.iter() {
            let age = (tick - *t) as f32 / 60.;
            self.scratch.extend(points.iter().map(|p| Probe {
                age,
                sole: p.sole - Vec3::Z * (recipe.speed * age),
                ..*p
            }));
        }
        self.scratch.extend_from_slice(impulses);
        self.fluid.solve(ground, &self.scratch, tick);
        if matches!(extraction, Extraction::Pool) {
            self.pool = Some(self.fluid.pool(ground));
            return;
        }
        for build in modules.iter().filter_map(|m| m.geometry) {
            build(input, &out.published, &mut out.mesh);
        }
        self.cast.geometry(recipe, input, &mut out.mesh);
        let pool = self.fluid.surfaces(ground, &mut out.mesh);
        for receiver in modules.iter().filter_map(|m| m.receive) {
            receiver(&pool, &mut out.mesh);
        }
        self.cast.receive(recipe, &pool, &mut out.mesh);
        let frame = SurfaceFrame {
            scope: None,
            ground,
            pool: &pool,
            tick,
            speed: recipe.speed,
            history: h,
        };
        for effect in modules.iter().filter_map(|m| m.effect) {
            effect(&frame, &mut out.mesh);
        }
        self.cast.effects(recipe, &frame, &mut out.mesh);
        self.pool = Some(pool);
        spray(&mut out.mesh, &self.fluid.drops);
        out.mesh.spray.extend_from_slice(&self.fluid.spray);
    }
}
/// Low rear lens from the spray study. Preserve horizontal coverage when
/// the scene is placed in a taller panel or sent to a portrait display.
pub fn low_chase(
    [width, height]: [u32; 2],
    course: Bend,
    vehicles: [Option<VehiclePose>; 2],
) -> Camera {
    let aspect = width.max(1) as f32 / height.max(1) as f32;
    let mut lens = course.camera(Camera {
        eye: Vec3::new(0.1, 0.85, -7.6),
        target: Vec3::new(0., 0.43, 0.),
        fov_y: if aspect >= 1.6 {
            0.85
        } else {
            2. * (0.425_f32.tan() * 1.6 / aspect).atan()
        },
    });
    // Keep the inspection composition until a car approaches the edge.
    // Pan only as far as necessary. A seek gets the same angle immediately.
    let aim = lens.target - lens.eye;
    let forward = aim.normalize();
    let right = Vec3::Y.cross(forward).normalize();
    let mut leftmost = 0_f32;
    let mut rightmost = 0_f32;
    for car in vehicles.into_iter().flatten() {
        for x in [-1.1, 1.1] {
            for y in [-1.05, 0.65] {
                for z in [-2.15, 2.1] {
                    let p = car.cabin - lens.eye + car.axes * Vec3::new(x, y, z);
                    let angle = p.dot(right).atan2(p.dot(forward));
                    leftmost = leftmost.min(angle);
                    rightmost = rightmost.max(angle);
                }
            }
        }
    }
    let limit = (0.96 * aspect * (lens.fov_y * 0.5).tan()).atan();
    let half = limit.max(0.5 * (rightmost - leftmost));
    let pan = (rightmost - half).max(0.) + (leftmost + half).min(0.);
    if pan != 0. {
        lens.target = lens.eye + glam::Mat3::from_rotation_y(pan) * aim;
    }
    if half > limit {
        lens.fov_y = 2. * (half.tan() / (aspect * 0.96)).atan();
    }
    lens
}

pub fn viewpoint(index: u8, state: [f32; 8]) -> Camera {
    #[cfg(feature = "boats")]
    if state[6] == 15. {
        return swell::camera(index);
    }
    #[cfg(feature = "soundstage")]
    if state[6] == 8. {
        return soundstage::lens(index);
    }
    #[cfg(feature = "racing")]
    if state[6] == 6. && index == 0 {
        return dynamics::chase(state[0], state[3]);
    } else if state[6] == 6. && index == 1 {
        // Ride inside the gantry braces, with room for a full lead change.
        return Camera {
            eye: Vec3::new(4.33, 3.62, -0.26),
            target: Vec3::new(1.38, 0.45, 0.),
            fov_y: 1.44,
        };
    }
    let _ = state;
    camera(index)
}

#[cfg(all(test, feature = "performance"))]
mod tests {
    use super::*;
    fn advance(w: &mut World, r: &'static Recipe, t: u64, lead: f32, wave: f32) {
        w.extract(
            r,
            &Input {
                ground: Ground::road(&[wave; 256]),
                state: [t as f32 / 60., 0., 0., lead, 0., 0., 0., 0.],
                fingers: [None, None],
            },
        );
    }
    #[test]
    fn low_chase_projects_the_same_wet_contacts_at_every_aspect() {
        for size in [[1600, 1000], [1160, 576], [540, 960]] {
            let aspect = size[0] as f32 / size[1] as f32;
            for second in 0..60 {
                let bend = Bend::circuit(second as f32, 1.);
                let camera = low_chase(size, bend, [None; 2]);
                for x in [-2.7, 0., 2.7] {
                    let point = Vec3::new(x, 0., -2.);
                    let world = bend.route.unwrap().point(point);
                    let ndc = camera.matrix(aspect).project_point3(world);
                    assert!(ndc.x.abs() < 1. && ndc.y.abs() < 1.);
                    let uv = [0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y];
                    let [u, v] = camera.course_hit(aspect, uv, bend).unwrap();
                    assert!((u - x).hypot(v + 2.) < 0.002);
                }
            }
        }
    }
    #[test]
    fn rewind_across_lead_change_matches_geometry_and_wake() {
        let mut w = World::default();
        for t in 204..240 {
            advance(&mut w, &RACE, t, -1., 0.);
        }
        let z = w.fluid.impulses.last().unwrap().z;
        advance(&mut w, &RACE, 240, 1., 1.);
        assert_eq!(w.fluid.impulses.len(), 35 * 8);
        assert!(!w.fluid.drops.is_empty());
        assert!(!w.output.mesh.spray.is_empty());
        assert!((w.fluid.impulses.last().unwrap().z - z + RACE.speed / 60.).abs() < 0.0001);
        let mut replay = World::default();
        advance(&mut replay, &RACE, 999, 0., 0.);
        for t in 205..240 {
            advance(&mut replay, &RACE, t, -1., 0.);
        }
        for _ in 0..2 {
            advance(&mut replay, &RACE, 240, 1., 1.);
        }
        assert_eq!(w.fluid, replay.fluid);
        assert!(w.output.mesh == replay.output.mesh);
        advance(&mut replay, &RACE, 300, 1., 1.);
        assert_eq!(replay.fluid, Fluid::default());
        assert!(replay.output.mesh.spray.is_empty());
    }
    #[test]
    fn other_actor_reuses_field_without_car_contacts() {
        let mut w = World::default();
        advance(&mut w, &RACE, 4, 0., 0.);
        advance(&mut w, &BELLS, 5, 0., 0.);
        assert!(w.fluid.impulses.iter().all(|p| p.age == 0.));
        for t in 6..40 {
            advance(&mut w, &BELLS, t, 0., 0.);
        }
        assert_eq!(w.output.contacts.len(), 12);
        assert!(!w.fluid.drops.is_empty());
        assert!(w.output.mesh.spray.is_empty());
    }
    #[test]
    fn solved_surface_moves_a_separate_receiver() {
        let mut changed = World::default();
        advance(&mut changed, &BELLS, 1, 0., 0.);
        advance(&mut changed, &BELLS, 7, 0., 0.);
        let ground = Ground::road(&[0.; 256]);
        let crown = |fluid: &Fluid| {
            let mut mesh = Mesh::default();
            let pool = fluid.surfaces(&ground, &mut mesh);
            for v in mesh.vertices.iter().filter(|v| v.position[3] == 1.) {
                let [x, y, z, _] = v.position;
                assert!((y - pool.height(x, z)).abs() < 0.0001);
            }
            let mut receiver = Mesh::default();
            bells::crown(&pool, &mut receiver);
            receiver
        };
        assert!(crown(&changed.fluid) != crown(&Fluid::default()));
    }
    #[test]
    fn one_pool_point_roundtrips_through_each_lens() {
        let p = Vec3::new(1., 0., -1.);
        for k in 0..3 {
            let c = camera(k);
            let q = c.matrix(1.7).project_point3(p);
            let [x, z] = c
                .water_hit(1.7, [0.5 + q.x * 0.5, 0.5 - q.y * 0.5])
                .unwrap();
            assert!((x - p.x).abs() + (z - p.z).abs() < 0.003);
        }
    }
}

pub fn spray(mesh: &mut Mesh, drops: &[[f32; 4]]) {
    use glam::vec3 as v;
    // A smooth icosahedron keeps a rounded outline even near the chase lens.
    const A: f32 = 0.5257311;
    const B: f32 = 0.8506508;
    const NORMALS: [Vec3; 12] = [
        v(-A, B, 0.),
        v(A, B, 0.),
        v(-A, -B, 0.),
        v(A, -B, 0.),
        v(0., -A, B),
        v(0., A, B),
        v(0., -A, -B),
        v(0., A, -B),
        v(B, 0., -A),
        v(B, 0., A),
        v(-B, 0., -A),
        v(-B, 0., A),
    ];
    const FACES: [u32; 60] = [
        0, 11, 5, 0, 5, 1, 0, 1, 7, 0, 7, 10, 0, 10, 11, 1, 5, 9, 5, 11, 4, 11, 10, 2, 10, 7, 6, 7,
        1, 8, 3, 9, 4, 3, 4, 2, 3, 2, 6, 3, 6, 8, 3, 8, 9, 4, 9, 5, 2, 4, 11, 6, 2, 10, 8, 6, 7, 9,
        8, 1,
    ];
    mesh.vertices.reserve(drops.len() * NORMALS.len());
    mesh.indices.reserve(drops.len() * FACES.len());
    for &[x, y, z, r] in drops {
        let i = mesh.vertices.len() as u32;
        let tint = if x < 0. { CYAN } else { PINK };
        let color = Vec3::ONE.lerp(tint, 0.25);
        for n in NORMALS {
            mesh.vertex(v(x, y, z) + n * (0.41 * r), n, color, 0.13, 0.16, 2.);
        }
        mesh.indices.extend(FACES.map(|index| i + index));
    }
}
