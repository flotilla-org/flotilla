//! Draws one [Ride] from any lens. Holds no state that changes the ride.
use crate::{
    blur::{Blur, Source},
    course::{Course, Works, LAMP_STEP, SUN_YAW, WALL},
    land::{self, hash, kind, Land, Plant, Shape},
    ride::{Pose, Ride},
    rider::{Rider, CAPSULES},
    surface,
};
use glam::{vec3, Mat3, Mat4, Vec3};
use prism_world::{
    gpu::{self, Slot, Stage},
    Camera, ClipRange, Composition, HdrOptics, HdrSettings, Layer, LayerLayouts, Lens, LightColors,
    Mesh, Renderer, RendererOptions, ShadowVolume, Sun, Vertex, ViewRole,
};
use std::ops::Range;
use wgpu::*;

const LAMPS: usize = 12;
const STREAKS: usize = 6144;
const TRACK: usize = 360 * 4;
const NEAR: f32 = 0.07;
const FAR: f32 = 2600.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Behind the rider, through the bend.
    Chase,
    /// A hand above the road beside the heel.
    Contact,
    /// Tripods along the route, panning.
    Trackside,
}

impl View {
    pub const ALL: [View; 3] = [View::Chase, View::Contact, View::Trackside];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "chase" => Some(Self::Chase),
            "contact" | "close" => Some(Self::Contact),
            "trackside" | "wide" => Some(Self::Trackside),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Chase => "chase",
            Self::Contact => "contact",
            Self::Trackside => "trackside",
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Block {
    sky: [f32; 4],
    sunlight: [f32; 4],
    rider: [f32; 4],
    travel: [f32; 4],
    place: [f32; 4],
    lamps: [[f32; 8]; LAMPS],
    body: [[f32; 8]; CAPSULES],
    lit: [[f32; 4]; 16],
    before: [[f32; 4]; 4],
    depth: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Streak {
    at: [f32; 4],
    velocity: [f32; 4],
    colour: [f32; 4],
}

struct Model {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
}

impl Model {
    fn new(d: &Device, label: &str, s: &Shape) -> Self {
        Self {
            vertices: gpu::filled(
                d,
                label,
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&s.vertices),
            ),
            indices: gpu::filled(
                d,
                label,
                BufferUsages::INDEX,
                bytemuck::cast_slice(&s.indices),
            ),
            count: s.indices.len() as u32,
        }
    }

    fn bind(&self, pass: &mut RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
    }
}

const CORNERS: VertexBufferLayout<'static> = VertexBufferLayout {
    array_stride: size_of::<Vertex>() as u64,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4],
};

/// Everything solid or glowing. One layer, so one bind group and one order.
struct Pass {
    reversed: bool,
    groups: [BindGroup; 3],
    solid: [RenderPipeline; 2],
    tree: [RenderPipeline; 2],
    tuft: RenderPipeline,
    frond: RenderPipeline,
    heavens: RenderPipeline,
    track: RenderPipeline,
    earth: Model,
    road: Model,
    built: Model,
    rider: Model,
    /// Near and far. Cutout shadows use these same models.
    larch: [Model; 2],
    slim: Option<Model>,
    marks: Buffer,
    marks_count: u32,
    // Chosen for each lens.
    tiles: Vec<Range<u32>>,
    near: Range<u32>,
    far: [Range<u32>; 2],
    cast: Range<u32>,
    far_cast: Range<u32>,
    grass: Range<u32>,
    ferns: Range<u32>,
}

impl Pass {
    fn opaque(&self, pass: &mut RenderPass<'_>, cast: usize) {
        pass.set_pipeline(&self.solid[cast]);
        for m in [&self.built, &self.rider] {
            m.bind(pass);
            // Instance one marks the rider's pixels.
            let id = u32::from(std::ptr::eq(m, &self.rider));
            pass.draw_indexed(0..m.count, 0, id..id + 1);
        }
        if cast == 0 {
            self.road.bind(pass);
            pass.draw_indexed(0..self.road.count, 0, 0..1);
            self.earth.bind(pass);
            for r in &self.tiles {
                pass.draw_indexed(r.clone(), 0, 0..1);
            }
        }
        pass.set_pipeline(&self.tree[cast]);
        if cast == 1 {
            let caster = self.slim.as_ref().unwrap_or(&self.larch[0]);
            caster.bind(pass);
            pass.draw_indexed(0..caster.count, 0, self.cast.clone());
            if !self.far_cast.is_empty() {
                self.larch[1].bind(pass);
                pass.draw_indexed(0..self.larch[1].count, 0, self.far_cast.clone());
            }
        } else {
            self.larch[0].bind(pass);
            pass.draw_indexed(0..self.larch[0].count, 0, self.near.clone());
            self.larch[1].bind(pass);
            for r in &self.far {
                pass.draw_indexed(0..self.larch[1].count, 0, r.clone());
            }
        }
    }
}

impl Layer for Pass {
    fn fills_sky(&self) -> bool {
        true
    }

    fn shadow(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        pass.set_bind_group(0, lens.frame, &[]);
        pass.set_bind_group(1, &self.groups[0], &[]);
        self.opaque(pass, 1);
    }

    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        assert_eq!(
            self.reversed, lens.reversed,
            "Lampway pipeline and lens disagree"
        );
        pass.set_bind_group(0, lens.lit, &[]);
        pass.set_bind_group(1, &self.groups[0], &[]);
        self.opaque(pass, 0);
        pass.set_bind_group(1, &self.groups[1], &[]);
        pass.set_pipeline(&self.tuft);
        pass.draw(0..63, self.grass.clone());
        pass.set_bind_group(1, &self.groups[2], &[]);
        pass.set_pipeline(&self.frond);
        pass.draw(0..12, self.ferns.clone());
        pass.set_pipeline(&self.heavens);
        pass.draw(0..3, 0..1);
        if self.marks_count > 0 {
            pass.set_pipeline(&self.track);
            pass.set_vertex_buffer(0, self.marks.slice(..));
            pass.draw(0..self.marks_count, 0..1);
        }
    }
}

pub struct Desk<'a> {
    pub renderer: &'a mut Renderer,
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub target: &'a TextureView,
    pub size: [u32; 2],
}

pub struct Scene {
    pub land: Land,
    pub rider: Rider,
    /// Seconds the shutter is open. Shorter in slow motion.
    pub shutter: f32,
    /// Parts to leave out when timing: trees, casters, verge, blur, optics.
    pub without: Vec<String>,
    shadow: LarchShadow,
    pass: Pass,
    blur: Blur,
    optics: HdrOptics,
    settings: HdrSettings,
    uniform: Buffer,
    sparks: Buffer,
    block: Block,
    empty: Mesh,
    stations: Vec<f32>,
    pose: Option<Pose>,
    was: Option<Pose>,
    root: [Mat4; 2],
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// The first and one past the last plant between two stations.
fn between(plants: &[Plant], from: f32, to: f32) -> Range<u32> {
    let find = |s: f32| plants.partition_point(|p| p.look[3] < s) as u32;
    find(from)..find(to).max(find(from))
}

#[derive(Clone, Copy)]
pub enum Motion {
    Original,
    Field,
    Fused,
}

impl std::str::FromStr for Motion {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "original" => Ok(Self::Original),
            "field" => Ok(Self::Field),
            "fused" => Ok(Self::Fused),
            _ => Err("motion=original|field|fused"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LarchShadow {
    Slim,
    Cutout,
    /// Keep the same boughs throughout the light volume.
    Stable,
}

impl std::str::FromStr for LarchShadow {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "slim" => Ok(Self::Slim),
            "cutout" => Ok(Self::Cutout),
            "stable" => Ok(Self::Stable),
            _ => Err("larch=slim|cutout|stable"),
        }
    }
}

const NEAR_LARCH_END: f32 = 95.;

fn shadow_volume(course: &Course, s: f32) -> ShadowVolume {
    ShadowVolume {
        center: course.point(s + 21., 0., 1.),
        half: vec3(30., 11., 130.),
    }
}

impl LarchShadow {
    fn casters(self, trees: &[Plant], s: f32, volume: ShadowVolume) -> (Range<u32>, Range<u32>) {
        match self {
            Self::Slim => (between(trees, s - 25., s + 170.), 0..0),
            Self::Cutout => {
                let split = s + NEAR_LARCH_END;
                (
                    between(trees, s - 25., split),
                    between(trees, split, s + 170.),
                )
            }
            Self::Stable => {
                // A bend can bring trees beyond the station cutoff into the light.
                // Enclose the map in a sphere, allowing a texel for center snapping.
                // Keep one contiguous draw and let clipping reject the gaps.
                let radius = volume.half.length() + 0.03;
                let overlaps = |tree: &Plant| {
                    Vec3::from_slice(&tree.at).distance_squared(volume.center)
                        <= (radius + 10. * tree.at[3]).powi(2)
                };
                let Some(first) = trees.iter().position(overlaps) else {
                    return (0..0, 0..0);
                };
                let last = trees.iter().rposition(overlaps).unwrap();
                (first as u32..last as u32 + 1, 0..0)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct SurfaceOptions {
    pub masonry: Vec3,
    pub larch: LarchShadow,
}

impl Default for SurfaceOptions {
    fn default() -> Self {
        Self {
            masonry: Vec3::ONE,
            larch: LarchShadow::Slim,
        }
    }
}

impl SurfaceOptions {
    pub fn parse(masonry: &str, larch: &str) -> Result<Self, &'static str> {
        Ok(Self {
            masonry: match masonry {
                "plain" => Vec3::ONE,
                "terracotta" => glam::vec3(1.55, 0.58, 0.32),
                _ => return Err("masonry=plain|terracotta"),
            },
            larch: larch.parse()?,
        })
    }
}

impl Scene {
    /// End a multi-lens run after submission, before the next preparation.
    /// Pass the surviving internal size. Returns the number of effect
    /// scratch slots released, excluding World targets and host outputs.
    pub fn retain_observer(&mut self, renderer: &mut Renderer, extent: [u32; 2]) -> usize {
        renderer.retain_observer(extent);
        self.blur.retain_extent(extent) + self.optics.retain_extent(extent)
    }

    pub fn set_motion(&mut self, device: &Device, mode: Motion) {
        self.blur.source = match mode {
            Motion::Original => Source::Original,
            Motion::Fused => Source::Fused,
            Motion::Field if matches!(self.blur.source, Source::Separate(_)) => return,
            Motion::Field => {
                Source::Separate(Box::new(prism_world::motion::MotionField::new(device)))
            }
        };
    }

    pub fn depth(value: &str) -> Result<prism_world::DepthPolicy, &'static str> {
        match value {
            "forward" => Ok(prism_world::DepthPolicy::Forward),
            "reverse" => Ok(prism_world::DepthPolicy::Primary),
            _ => Err("depth=forward|reverse"),
        }
    }

    // Build only one set of pipelines. The trial observer uses the same projection convention.
    pub fn setup(
        d: &Device,
        q: &Queue,
        course: &Course,
        format: TextureFormat,
        depth: prism_world::DepthPolicy,
    ) -> (Renderer, Self) {
        Self::setup_surfaces(d, q, course, format, depth, SurfaceOptions::default())
    }

    /// Choose independent material inputs before uploading geometry and creating pipelines.
    pub fn setup_surfaces(
        d: &Device,
        q: &Queue,
        course: &Course,
        format: TextureFormat,
        depth: prism_world::DepthPolicy,
        surfaces: SurfaceOptions,
    ) -> (Renderer, Self) {
        let options = RendererOptions {
            depth,
            ..Self::options()
        };
        let renderer = Renderer::with_options(d, format, options);
        (
            renderer,
            Self::with_depth(d, q, course, depth.reversed(ViewRole::Primary), surfaces),
        )
    }

    pub fn options() -> RendererOptions {
        RendererOptions {
            dither: true,
            host_halo: true,
            defer_effects: true,
            shadow_size: Some(2560),
            light_colors: LightColors::default(),
            ..Default::default()
        }
    }

    pub fn new(d: &Device, q: &Queue, course: &Course) -> Self {
        Self::with_depth(d, q, course, false, SurfaceOptions::default())
    }

    fn with_depth(
        d: &Device,
        q: &Queue,
        course: &Course,
        reversed: bool,
        surfaces: SurfaceOptions,
    ) -> Self {
        let shadow = surfaces.larch;
        let land = Land::with_tint(course, surfaces.masonry);
        let wall_uv = gpu::filled(
            d,
            "Wall coordinates",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&land.wall_uv),
        );
        let lens = LayerLayouts::new(d);
        let uniform = gpu::buffer(
            d,
            "Lampway",
            size_of::<Block>() as u64,
            BufferUsages::UNIFORM,
        );
        let layout = gpu::layout(
            d,
            "Lampway",
            ShaderStages::VERTEX_FRAGMENT,
            &[
                (0, Slot::Uniform),
                (1, Slot::Read),
                (2, Slot::Read),
                (3, Slot::Images),
                (4, Slot::Filter),
                (5, Slot::Read),
            ],
        );
        let trees = gpu::filled(
            d,
            "Larches",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&land.trees),
        );
        let grass = gpu::filled(
            d,
            "Verge",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&land.grass),
        );
        let streaks = gpu::buffer(
            d,
            "Sparks",
            (STREAKS * size_of::<Streak>()) as u64,
            BufferUsages::STORAGE,
        );
        let ferns = gpu::filled(
            d,
            "Bracken",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&land.ferns),
        );
        let pictures = surface::load(d, q);
        let grain = surface::sampler(d);
        let groups = [&trees, &grass, &ferns].map(|plants| {
            gpu::group(
                d,
                &layout,
                &[
                    (0, uniform.as_entire_binding()),
                    (1, plants.as_entire_binding()),
                    (2, streaks.as_entire_binding()),
                    (3, gpu::view(&pictures)),
                    (4, BindingResource::Sampler(&grain)),
                    (5, wall_uv.as_entire_binding()),
                ],
            )
        });
        let module = gpu::module(d, "Lampway", include_str!("shaders/scene.wgsl"));
        let cast = Stage::Sun(gpu::SUN_BIAS);
        let draw = |vs, fs, stage: Stage, vertices| {
            let first = if stage == cast {
                &lens.frame
            } else {
                &lens.lit
            };
            gpu::draw_with_lens_depth(
                d,
                &module,
                vs,
                fs,
                stage,
                vertices,
                &[Some(first), Some(&layout)],
                gpu::Raster::default(),
                reversed,
            )
        };
        let rider = Model {
            vertices: gpu::buffer(
                d,
                "Rider",
                (8192 * size_of::<Vertex>()) as u64,
                BufferUsages::VERTEX,
            ),
            indices: gpu::buffer(d, "Rider", 65536 * 4, BufferUsages::INDEX),
            count: 0,
        };
        let pass = Pass {
            reversed,
            solid: [
                draw("solid", Some("shade"), Stage::World, Some(CORNERS)),
                draw("solid_cast", None, cast, Some(CORNERS)),
            ],
            tree: [
                draw("tree", Some("needles"), Stage::World, Some(CORNERS)),
                match shadow {
                    LarchShadow::Slim => draw("tree_cast", None, cast, Some(CORNERS)),
                    LarchShadow::Cutout | LarchShadow::Stable => gpu::sun_cutout(
                        d,
                        &module,
                        "branch_cast",
                        "branch_cover",
                        Some(CORNERS),
                        &[Some(&lens.frame), Some(&layout)],
                        gpu::SUN_BIAS,
                    ),
                },
            ],
            tuft: draw("tuft", Some("blade"), Stage::World, None),
            frond: draw("frond", Some("frond_shade"), Stage::World, None),
            heavens: draw("cover", Some("heavens"), Stage::Glaze, None),
            track: draw("track", Some("track_shade"), Stage::Glaze, Some(CORNERS)),
            earth: Model::new(d, "Hillside", &land.earth),
            road: Model::new(d, "Road", &land.road),
            built: Model::new(d, "Masonry", &land.built),
            larch: [land::larch(46, false), land::larch(16, false)]
                .map(|s| Model::new(d, "Larch", &s)),
            slim: (shadow == LarchShadow::Slim)
                .then(|| Model::new(d, "Slim larch", &land::larch(30, true))),
            marks: gpu::buffer(
                d,
                "Marks",
                (TRACK * 3 * size_of::<Vertex>()) as u64,
                BufferUsages::VERTEX,
            ),
            marks_count: 0,
            rider,
            tiles: Vec::new(),
            near: 0..0,
            far: [0..0, 0..0],
            cast: 0..0,
            far_cast: 0..0,
            grass: 0..0,
            ferns: 0..0,
            groups,
        };
        let settings = HdrSettings::new(d);
        let blur = Blur::new(d, &layout, &pass.groups[0], &module);
        Self {
            blur,
            optics: HdrOptics::new(d, &settings),
            settings,
            shadow,
            pass,
            uniform,
            sparks: streaks,
            block: bytemuck::Zeroable::zeroed(),
            empty: Mesh::default(),
            stations: course.lamps.iter().map(|l| l.s).collect(),
            rider: Rider::default(),
            shutter: 1. / 110.,
            without: Vec::new(),
            pose: None,
            was: None,
            root: [Mat4::IDENTITY; 2],
            land,
        }
    }

    /// Elevation slope of the sun and how far dusk has come. The light goes
    /// as the road does, so every run sees the sun set from the viaduct.
    fn hour(course: &Course, s: f32) -> (f32, f32) {
        let bridge = course.first(Works::Viaduct);
        let set = course.first(Works::Terrace) + 40.;
        let high = 0.118 - 0.040 * smooth(0., bridge, s);
        let slope = high + (-0.030 - high) * smooth(bridge - 10., set, s).powf(1.4);
        (slope, smooth(bridge + 60., set + 260., s))
    }

    /// Upload one instant of a ride. `u` goes from the last tick to this one.
    pub fn prepare(&mut self, desk: &mut Desk<'_>, e: &mut CommandEncoder, ride: &Ride, u: f32) {
        let course = &*ride.course;
        let p = ride.before.blend(&ride.now, u);
        let back = self.shutter * crate::ride::HZ as f32;
        let was = ride.before.blend(&ride.now, u - back);
        let q = desk.queue;

        // Rigid movement of the rider while the shutter was open.
        for (root, p) in self.root.iter_mut().zip([&was, &p]) {
            self.rider.pose(p, &course.at(p.s));
            let lean = Mat3::from_axis_angle(self.rider.axes.z_axis, -p.lean * 0.4);
            *root = Mat4::from_mat3(lean * self.rider.axes);
            root.w_axis = (p.position + Vec3::Y * p.bob).extend(1.);
        }
        let shape = &self.rider.shape;
        assert!(shape.vertices.len() <= 8192 && shape.indices.len() <= 65536);
        q.write_buffer(
            &self.pass.rider.vertices,
            0,
            bytemuck::cast_slice(&shape.vertices),
        );
        q.write_buffer(
            &self.pass.rider.indices,
            0,
            bytemuck::cast_slice(&shape.indices),
        );
        self.pass.rider.count = shape.indices.len() as u32;

        let (slope, dusk) = Self::hour(course, p.s);
        let sunset = vec3(SUN_YAW.sin(), 0., SUN_YAW.cos());
        let up = smooth(-0.022, 0.004, slope);
        let red = smooth(0.09, 0.0, slope);
        let light = vec3(15.5, 8.6, 4.1).lerp(vec3(12., 4.6, 1.35), red);
        let sun = (sunset + Vec3::Y * slope.max(0.035)).normalize();
        let fire = |n: f32| {
            1. + 0.05 * (p.seconds * 13. + n * 2.7).sin() + 0.035 * (p.seconds * 31. + n).sin()
        };
        let mut lit = [[0.; 4]; 16];
        for (i, at) in ride.lit.iter().enumerate() {
            if *at >= 0. && p.seconds >= *at {
                let age = p.seconds - at;
                // It flares, sinks, then burns.
                let burn = smooth(0., 0.05, age) * (1. + 1.7 * (-age * 5.5).exp()) * fire(i as f32);
                lit[i / 4][i % 4] = burn;
            }
        }
        let amber = vec3(1., 0.50, 0.185);
        let mut lamps = [[0.; 8]; LAMPS];
        let mut put = |i: usize, at: Vec3, reach: f32, c: Vec3| {
            lamps[i] = [
                at.x,
                at.y,
                at.z,
                reach,
                c.x,
                c.y,
                c.z,
                f32::from(u8::from(c.max_element() > 0.)),
            ];
        };
        // The sled's own light, the pole, and whatever the runners strike.
        let r = &self.rider;
        let ahead = r.axes.z_axis;
        put(
            0,
            r.lantern + ahead * 0.35,
            17.,
            amber * (7.5 + 5. * dusk) * fire(3.),
        );
        put(1, r.ember, 9., amber * 5. * fire(9.));
        let slip = p.slip.max(p.brake * 0.5)
            * f32::from(u8::from(p.air < 0.02))
            * (p.velocity.length() / 18.).min(1.3);
        // The outer heel, passing through the middle when the sled is straight.
        let heel = r.heels[0].lerp(r.heels[1], (0.5 - p.drift * 5.).clamp(0., 1.));
        put(
            2,
            heel + Vec3::Y * 0.16,
            7.,
            vec3(1., 0.42, 0.10) * 9. * slip * fire(p.seconds * 7.),
        );
        // Then the lamps nearest the rider, those ahead first.
        let nearest = self
            .stations
            .partition_point(|s| *s < p.s - LAMP_STEP * 3.4);
        for (slot, i) in (nearest..ride.lit.len()).take(LAMPS - 3).enumerate() {
            put(
                slot + 3,
                course.lamps[i].head,
                27.,
                amber * 27. * lit[i / 4][i % 4],
            );
        }
        self.block = Block {
            sky: [slope, dusk, p.seconds, self.land.fog_top],
            sunlight: [light.x, light.y, light.z, up],
            rider: p
                .position
                .extend(self.land.horizon(p.position + Vec3::Y))
                .to_array(),
            travel: p.velocity.extend(self.shutter).to_array(),
            place: [self.land.lake, p.s, SUN_YAW, 0.030],
            lamps,
            body: self.rider.capsules,
            lit,
            before: [[0.; 4]; 4],
            depth: if self.pass.reversed {
                [0., 0.00004, 0., 0.]
            } else {
                [1., -0.00004, 0., 0.]
            },
        };

        let sparks = Self::sparks(ride, &p, course, dusk, light * up);
        self.blur.counts = [1400, sparks.len() as u32];
        if !sparks.is_empty() {
            let data = bytemuck::cast_slice(&sparks);
            q.write_buffer(&self.sparks, 0, data);
        }
        self.marks(q, ride, &p);
        // Low sun needs little height and a lot of depth.
        let volume = shadow_volume(course, p.s);
        (self.pass.cast, self.pass.far_cast) = if self.leaves("casters") {
            (0..0, 0..0)
        } else {
            self.shadow.casters(&self.land.trees, p.s, volume)
        };

        self.settings
            .update(q, 0.62 + 0.55 * dusk, 0.085 + 0.045 * dusk, 0.55);
        desk.renderer.clip[0] = ClipRange::new(NEAR, FAR);
        desk.renderer.prepare_with_shadow(
            desk.device,
            q,
            e,
            &self.empty,
            Sun {
                bend: Default::default(),
                shaft: [0.; 4],
                direction: sun,
                time: p.seconds,
                speed: 0.,
            },
            Some(volume),
        );
        self.pose = Some(p);
        self.was = Some(was);
    }

    /// Where each burst's pieces have got to. Closed form, so slow motion and
    /// a second camera see the same ones.
    fn sparks(ride: &Ride, p: &Pose, course: &Course, dusk: f32, sun: Vec3) -> Vec<Streak> {
        let mut out = Vec::new();
        for b in ride.bursts.iter().rev() {
            let age = p.seconds - b.seconds;
            if age < 0. {
                continue;
            }
            let key = b.seed;
            let count = if b.sparks {
                (b.power * 15.).ceil() as u32
            } else {
                (b.power * 4.).ceil() as u32 + 1
            };
            for i in 0..count.min(24) {
                if out.len() == STREAKS {
                    return out;
                }
                let h = |k: u32| hash(key.wrapping_mul(31) ^ (i * 16 + k));
                let spray = vec3(h(1) - 0.5, h(2), h(3) - 0.5);
                let live = if b.sparks {
                    0.16 + 0.75 * h(4) * h(4)
                } else {
                    0.25 + 0.4 * h(4)
                };
                if age > live {
                    continue;
                }
                let fade = 1. - age / live;
                let mut v = b.velocity
                    + if b.sparks {
                        spray * vec3(3.4, 3.6, 3.4)
                    } else {
                        spray * vec3(1.6, 2.2, 1.6)
                    };
                let mut at = b.position + v * age - Vec3::Y * 4.905 * age * age;
                v.y -= 9.81 * age;
                // One bounce off the road, near enough flat over a metre or two.
                let road =
                    b.position.y - course.at(p.s).grade * (at - b.position).with_y(0.).length();
                if at.y < road + 0.01 {
                    at.y = road + 0.01 + (road - at.y) * 0.4;
                    v.y = -v.y * 0.4;
                }
                let (size, colour) = if b.sparks {
                    let hot = vec3(1., 0.16 + 0.50 * fade * fade, 0.03 + 0.28 * fade.powi(4))
                        * 70.
                        * fade
                        * (0.4 + h(5));
                    (0.0055 + 0.004 * h(6), hot.extend(0.))
                } else {
                    // Water, lit by the sky and by the sun when there is one.
                    let c = (vec3(0.34, 0.38, 0.48) * (1. - 0.6 * dusk) + sun * 0.05)
                        * b.power.min(1.)
                        * fade;
                    (
                        0.05 + 0.16 * age,
                        (c * 0.30).extend(0.16 * fade * b.power.min(1.)),
                    )
                };
                out.push(Streak {
                    at: at.extend(size).to_array(),
                    velocity: v.extend(0.).to_array(),
                    colour: colour.to_array(),
                });
            }
        }
        out
    }

    /// Two ribbons on the road behind the runners.
    fn marks(&mut self, q: &Queue, ride: &Ride, p: &Pose) {
        let traces = &ride.traces;
        let mut out: Vec<Vertex> = Vec::new();
        let count = traces.len();
        for (i, pair) in traces.windows(2).enumerate() {
            let age = |j: usize| (count - 1 - j) as f32 * 3. / 120.;
            for heel in 0..2 {
                let corner = |j: usize, e: f32| {
                    let t = &pair[j];
                    let wide = 0.030 + 0.034 * t.slip;
                    let at = t.at[heel] + t.side * e * wide + Vec3::Y * 0.014;
                    Vertex {
                        position: at.extend(kind::ROAD).to_array(),
                        normal: [0., 1., 0., -1.],
                        color: [e, t.slip, age(i + j), f32::from(u8::from(t.down))],
                    }
                };
                let [a, b, c, d] = [corner(0, -1.), corner(0, 1.), corner(1, 1.), corner(1, -1.)];
                out.extend([a, b, c, a, c, d]);
            }
        }
        let _ = p;
        out.truncate(TRACK * 3);
        self.pass.marks_count = out.len() as u32;
        if !out.is_empty() {
            q.write_buffer(&self.pass.marks, 0, bytemuck::cast_slice(&out));
        }
    }

    fn lens(view: View, course: &Course, p: &Pose, rider: &Rider) -> (Camera, f32) {
        match view {
            View::Chase => (
                Camera {
                    eye: p.eye,
                    target: p.aim,
                    fov_y: p.fov,
                },
                p.roll,
            ),
            View::Contact => {
                // Low and outside, so a slide comes towards the lens.
                let f = course.at(p.s - 1.9);
                let side = -0.62;
                let eye = f.position + f.right * (p.d + side) + f.up * 0.34;
                let heel = (rider.heels[0] + rider.heels[1]) * 0.5;
                Camera {
                    eye,
                    target: heel + f.forward * 2.2 + Vec3::Y * 0.42,
                    fov_y: 1.12,
                }
                .pair(p.roll * 0.6)
            }
            View::Trackside => {
                const EVERY: f32 = 74.;
                let i = ((p.s + 26.) / EVERY).floor();
                let s = i * EVERY + 12.;
                let f = course.at(s);
                let roofed = course.works(s) == Works::Gallery;
                let outside = if f.curvature.abs() > 0.004 {
                    -f.curvature.signum()
                } else {
                    -1.
                };
                let (d, h) = if roofed {
                    (-WALL + 0.35, 1.0)
                } else {
                    (outside * (WALL + 1.1), 1.75 + 1.5 * hash(i as u32 + 5))
                };
                let eye = f.position + f.right * d + Vec3::Y * h;
                let target = p.position + Vec3::Y * 0.85;
                let away = (target - eye).length();
                Camera {
                    eye,
                    target,
                    fov_y: (2. * (2.5 / away.max(2.)).atan()).clamp(0.17, 1.0),
                }
                .pair(0.)
            }
        }
    }

    /// Draw the prepared instant. Submit before drawing another lens.
    pub fn draw(
        &mut self,
        desk: &mut Desk<'_>,
        e: &mut CommandEncoder,
        course: &Course,
        view: View,
    ) -> bool {
        let (Some(p), Some(was)) = (self.pose, self.was) else {
            return false;
        };
        let (camera, roll) = Self::lens(view, course, &p, &self.rider);
        // The tripod may have changed while the shutter was open.
        let (mut old, mut old_roll) = Self::lens(view, course, &was, &self.rider);
        if view == View::Contact {
            old.eye = camera.eye + (was.position - p.position);
            old.target = camera.target + (was.position - p.position);
        }
        self.blur.cut = (old.eye - camera.eye).length() > 2.5;
        if self.blur.cut {
            (old, old_roll) = (camera, roll);
        }
        let aspect = desk.size[0] as f32 / desk.size[1] as f32;
        let range = ClipRange::new(NEAR, FAR).unwrap();
        let before = range.matrix(old, aspect, old_roll, self.pass.reversed);
        desk.renderer.roll[0] = roll;
        self.block.before = before.to_cols_array_2d();
        desk.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&self.block));
        self.blur.before = before;
        self.blur.carried = self.root[0] * self.root[1].inverse();

        self.choose(camera, aspect, p.s);
        let [blur, optics] = ["blur", "optics"].map(|n| !self.leaves(n));
        let mut layers: Vec<&mut dyn Layer> = vec![&mut self.pass];
        if blur {
            layers.push(&mut self.blur);
        }
        if optics {
            layers.push(&mut self.optics);
        }
        desk.renderer.compose_layered(
            desk.device,
            desk.queue,
            e,
            desk.target,
            desk.size,
            None,
            Composition::Single {
                camera,
                original: false,
            },
            ViewRole::Primary,
            &mut layers,
        )
    }

    /// Leave out hillside behind the lens and planting far along the road.
    fn choose(&mut self, camera: Camera, aspect: f32, s: f32) {
        let ahead = (camera.target - camera.eye).normalize();
        let half = ((camera.fov_y * 0.5).tan() * (1. + aspect * aspect).sqrt()).atan();
        let (sn, cs) = half.sin_cos();
        self.pass.tiles.clear();
        for t in &self.land.tiles {
            let to = t.centre - camera.eye;
            let along = to.dot(ahead);
            let off = (to - ahead * along).length();
            // Distance outside the cone, by its nearest edge.
            if off * cs - along * sn < t.radius {
                match self.pass.tiles.last_mut() {
                    Some(last) if last.end == t.range.start => last.end = t.range.end,
                    _ => self.pass.tiles.push(t.range.clone()),
                }
            }
        }
        let trees = &self.land.trees;
        let (a, b) = (s - 45., s + NEAR_LARCH_END);
        self.pass.near = between(trees, a, b);
        self.pass.far = [between(trees, a - 230., a), between(trees, b, b + 460.)];
        self.pass.grass = between(&self.land.grass, s - 14., s + 62.);
        self.pass.ferns = between(&self.land.ferns, s - 20., s + 130.);
        if self.leaves("trees") {
            self.pass.near = 0..0;
            self.pass.far = [0..0, 0..0];
        }
        if self.leaves("verge") {
            self.pass.grass = 0..0;
            self.pass.ferns = 0..0;
        }
    }

    fn leaves(&self, part: &str) -> bool {
        self.without.iter().any(|w| w == part)
    }
}

trait Rolled {
    fn pair(self, roll: f32) -> (Camera, f32);
}

impl Rolled for Camera {
    fn pair(self, roll: f32) -> (Camera, f32) {
        (self, roll)
    }
}

#[cfg(test)]
mod stability;

#[cfg(test)]
mod particle_tests {
    use super::*;

    #[test]
    fn retiring_old_bursts_preserves_every_live_piece() {
        let mut ride = Ride::new(std::sync::Arc::new(Course::new()));
        for _ in 0..(crate::ride::HZ * 2) {
            ride.step(Default::default());
        }
        let draw = |r: &Ride| {
            let pieces = Scene::sparks(r, &r.now, &r.course, 0., Vec3::ONE);
            assert!(!pieces.is_empty());
            bytemuck::cast_slice::<_, u8>(&pieces).to_vec()
        };
        let before = draw(&ride);
        let count = ride.bursts.len();
        ride.bursts.retain(|b| ride.now.seconds - b.seconds <= 0.95);
        assert!(ride.bursts.len() < count);
        assert_eq!(before, draw(&ride));
    }
}
