//! Camera-independent scene extraction. Metres, +Y up, +Z down the course.
use glam::Vec3;
pub mod handoff;
mod material;
#[cfg(all(feature = "rehearsal", not(target_arch = "wasm32")))]
pub mod rehearsal;
pub use prism_core::geometry::{Geometry, Material, Vertex};
#[cfg(feature = "equipment")]
pub mod contact;
/// Contact footprints in the receiver material's local XZ plane, in mm.
/// A zero extent disables the corresponding caster.
#[repr(C)]
#[derive(Default, Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PanelContacts {
    pub sliders: [[f32; 4]; 5], // centre, half extents
    pub dials: [[f32; 4]; 4],   // centre, radius, height
    pub banks: [[f32; 4]; 2],   // first pad centre, signed pitch of a 4x4 bank
    pub pad_extent: [f32; 4],   // half extents per bank
}

/// Per-renderer panel traffic since creation. Counts queue writes, not physical bus transfers.
#[cfg(feature = "equipment")]
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContactTraffic {
    pub updates: u64,
    pub writes: u64,
    pub queued_bytes: u64,
    /// Bytes a full rewrite of the same active slots would enqueue.
    pub dense_bytes: u64,
}

/// Local emitters extracted with the geometry. The last radiance component
/// selects vehicle strip (0), general strip (1) or point (2).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LocalLight {
    center: [f32; 4],
    across: [f32; 4],
    radiance: [f32; 4],
}

/// Existing rectangular emitter API.
pub type StripLight = LocalLight;

#[derive(Debug, PartialEq)]
enum RigidSource {
    Static(&'static Mesh),
    Shared(std::sync::Arc<Mesh>),
}

impl std::ops::Deref for RigidSource {
    type Target = Mesh;

    fn deref(&self) -> &Mesh {
        match self {
            Self::Static(mesh) => mesh,
            Self::Shared(mesh) => mesh,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Rigid {
    source: RigidSource,
    axes: glam::Mat3,
    origin: Vec3,
    world_space: bool,
}

/// Shared by every lens and reflection in one prepared scene.
#[repr(u32)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Sky {
    #[default]
    Clear = 0,
    Canyon = 1,
    Sea = 2,
    Alpine = 3,
    /// Inside clear water whose undisturbed surface is y = 0. The sun is the
    /// refracted direction. Stock surfaces lose light with depth and publish
    /// inverse clip W in alpha. A [Layer] adds the scattering between them
    /// and the lens.
    Submerged = 4,
}

/// A ground occluder and rear light source. Independent of reflection cameras.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct RoadVehicle {
    center: [f32; 4],
    axle: [f32; 4],
}

/// Two opposing surfaces in the same lateral frame. Each capture contains
/// the rigid batches plus the dynamic fittings and optional CPU expansion.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct FacingPair {
    centers: [[f32; 4]; 2],
    lateral: [f32; 4],
    spans: [[u32; 2]; 2],
    rigid: [usize; 2],
    glass: [u32; 2],
}

#[derive(Debug, PartialEq)]
pub struct PartSource {
    pub geometry: prism_core::resident::Geometry,
    pub bind: Vec<glam::Mat4>,
    pub scale: Vec3,
    pub origin: Vec3,
}

/// Immutable moving parts of a resident rig, indexed by the control palette.
#[derive(Default, Debug, PartialEq)]
pub struct Articulation {
    pub source: Option<PartSource>,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub joints: Vec<u32>,
    /// First expanded catalogue vertex for each indexed moving vertex.
    pub source_vertices: Vec<u32>,
    pub joint_count: usize,
}

/// One rigid control in scene space. A negative lamp preserves the model's emission.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct JointPose {
    pub transform: [[f32; 4]; 4],
    pub lamp: f32,
    pub pulse: f32,
    pub scale: f32,
    /// Normalized observed control value, negative when unavailable.
    pub observed: f32,
}

/// Independent pose of an immutable model. One simulation can contribute
/// many of these without duplicating geometry or index buffers.
#[derive(Debug, PartialEq)]
pub struct Assembly {
    pub source: std::sync::Arc<Mesh>,
    pub translation: Vec3,
    pub palette: Vec<JointPose>,
    pub contacts: PanelContacts,
}

impl Clone for Assembly {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            translation: self.translation,
            palette: self.palette.clone(),
            contacts: self.contacts,
        }
    }

    fn clone_from(&mut self, source: &Self) {
        if !std::sync::Arc::ptr_eq(&self.source, &source.source) {
            self.source.clone_from(&source.source);
        }
        self.translation = source.translation;
        self.palette.clone_from(&source.palette);
        self.contacts = source.contacts;
    }
}

pub const GRAVEL_LAYERS: [(f32, i32); 5] =
    [(2., 19), (0.43, 22), (0.102, 16), (0.024, 14), (0.006, 12)];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GrainAnchor {
    pub centre: [f32; 4],
    /// Tile x, z, layer and signed-normalized stereographic support normal.
    /// A zero fourth word keeps the historical upright orientation.
    pub cell: [i32; 4],
}
impl GrainAnchor {
    pub fn orientation(up: glam::Vec3) -> i32 {
        let encode = |v: f32| (v * (32767. / (1. + up.y))).round() as i16 as u16 as u32;
        (encode(up.x) | (encode(up.z) << 16)) as i32
    }
}
#[derive(Default, Debug, PartialEq)]
pub struct GravelPatch {
    pub eye: [f32; 2],
    pub anchors: Vec<GrainAnchor>,
}

pub type Assemblies = prism_core::instances::Instances<Assembly>;
pub type Emitters = prism_core::instances::Instances<LocalLight>;

/// World-space sample with radius in metres and signed curvature in inverse metres.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Disc {
    pub centre: [f32; 4],
    pub facing: [f32; 4],
    /// Linear RGB and material (24 for soil, zero for the rock default).
    pub tint: [f32; 4],
}
#[derive(Default, Debug, PartialEq)]
pub struct DiscSet {
    pub samples: Vec<Disc>,
    /// Equivalent triangles retained for light and reflection views and fallback.
    pub proxy: std::ops::Range<u32>,
}

/// A flat, indexed lake with a launch moving along +X. The renderer retains
/// the grid and updates elevation, normals and ripple phase once per frame.
#[derive(Debug, PartialEq)]
pub struct LakeWake {
    pub grid: &'static Mesh,
    pub seconds: f32,
    pub boat: f32,
    pub strength: f32,
}

/// A shallow surface shares its capture plane and crest allowance with
/// the visibility tests. None keeps the original sea and circuit shading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShallowWater {
    pub level: f32,
    pub crest: f32,
}

/// A shared static source and a moving range of the submitting mesh.
/// Translation indices stay stable across lenses and all passes of a lens.
#[derive(Default, Debug, PartialEq)]
pub struct PlacedGeometry {
    pub source: Option<std::sync::Arc<Mesh>>,
    /// The resident shell and this moving index range share each placement.
    pub posed: std::ops::Range<u32>,
    /// Last indices of the posed mesh, visible only in the colour pass.
    pub guide_indices: u32,
    /// Vertices touched by posed indices. Leave empty to disable instance culling.
    pub posed_vertices: std::ops::Range<usize>,
    pub placements: Vec<[f32; 3]>,
    pub selection: PlacementSelection,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum PlacementSelection {
    #[default]
    All,
    NearestTarget,
}

impl PlacementSelection {
    fn select(self, placements: &[Vec3], target: Vec3) -> Option<u32> {
        if self == Self::All || placements.len() < 2 {
            return None;
        }
        placements
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                a.distance_squared(target)
                    .total_cmp(&b.distance_squared(target))
            })
            .map(|(i, _)| i as u32)
    }
}

#[test]
fn selection_is_per_lens_and_ties_keep_the_first_placement() {
    use PlacementSelection::*;
    let offsets = [-Vec3::X, Vec3::X];
    assert_eq!(All.select(&offsets, Vec3::X), None);
    assert_eq!(NearestTarget.select(&[], Vec3::X), None);
    assert_eq!(NearestTarget.select(&offsets[..1], Vec3::X), None);
    assert_eq!(NearestTarget.select(&offsets, Vec3::ZERO), Some(0));
    assert_eq!(NearestTarget.select(&offsets, Vec3::X), Some(1));
    assert_eq!(NearestTarget.select(&offsets, -Vec3::X), Some(0));
}

/// Environmental inputs for one extraction. Retained landscapes own their
/// sky and capture plane across ticks. A fresh performance clears both.
#[derive(Default, Debug, PartialEq)]
pub struct Environment {
    pub sky: Sky,
    pub shallow: Option<ShallowWater>,
    pub lake: Option<LakeWake>,
    pub gravel: GravelPatch,
    /// XZ centre, front radius and radiance of each travelling light.
    pub rings: [[f32; 4]; 4],
}

impl Environment {
    /// Release transient effects and keep the terrain allocation.
    pub fn clear_effects(&mut self) {
        self.lake = None;
        self.gravel.anchors.clear();
        self.gravel.eye = [0.; 2];
        self.rings = Default::default();
    }

    #[cfg(any(feature = "water", test))]
    fn reset(&mut self) {
        self.clear_effects();
        self.sky = Sky::Clear;
        self.shallow = None;
    }
}

#[cfg(any(feature = "water", test))]
impl PlacedGeometry {
    fn reset(&mut self) {
        let mut placements = std::mem::take(&mut self.placements);
        placements.clear();
        *self = Self {
            placements,
            ..Self::default()
        };
    }
}

#[test]
fn switching_worlds_clears_effects_and_selection_without_freeing_storage() {
    let mut b = PlacedGeometry {
        selection: PlacementSelection::NearestTarget,
        placements: vec![[1.; 3]],
        posed: 4..9,
        ..PlacedGeometry::default()
    };
    let capacity = b.placements.capacity();
    b.reset();
    assert_eq!(b, PlacedGeometry::default());
    assert_eq!(capacity, b.placements.capacity());

    let mut env = Environment {
        sky: Sky::Alpine,
        shallow: Some(ShallowWater {
            level: 0.6,
            crest: 0.01,
        }),
        ..Environment::default()
    };
    env.rings[0] = [1.; 4];
    env.gravel.anchors.reserve(8);
    let capacity = env.gravel.anchors.capacity();
    env.clear_effects();
    assert_eq!(env.sky, Sky::Alpine);
    assert_eq!(env.shallow.unwrap().level, 0.6);
    assert_eq!(env.rings[0], [0.; 4]);
    env.reset();
    assert_eq!(env, Environment::default());
    assert_eq!(env.gravel.anchors.capacity(), capacity);
}

#[test]
fn geometry_moves_into_a_scene_without_copying_or_inheriting_effects() {
    let mut geometry = Geometry::default();
    for position in [Vec3::ZERO, Vec3::X, Vec3::Z] {
        geometry.push_vertex(Vertex {
            position: position.extend(0.).to_array(),
            normal: Vec3::Y.extend(0.5).to_array(),
            color: Vec3::ONE.extend(0.).to_array(),
        });
    }
    let vertices = geometry.vertices.as_ptr();
    geometry.indices.extend([0, 1, 2]);
    geometry.glazing.extend([2, 1, 0]);
    let buffers = (geometry.indices.as_ptr(), geometry.glazing.as_ptr());
    let mut scene = Mesh::from(geometry);
    assert_eq!(scene.environment, Environment::default());
    scene.environment.sky = Sky::Alpine;
    scene.geometry.clear();
    assert_eq!(scene.environment.sky, Sky::Alpine);
    assert_eq!(scene.geometry, Geometry::default());
    assert_eq!(vertices, scene.geometry.vertices.as_ptr());
    assert_eq!(
        buffers,
        (
            scene.geometry.indices.as_ptr(),
            scene.geometry.glazing.as_ptr()
        )
    );
}

impl From<Geometry> for Mesh {
    fn from(geometry: Geometry) -> Self {
        Self {
            geometry,
            ..Self::default()
        }
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct Mesh {
    pub environment: Environment,
    refraction_crest: f32,
    reflection_reach: f32,
    pub discs: DiscSet,
    pub assemblies: Assemblies,
    pub articulation: Option<std::sync::Arc<Articulation>>,
    pub palette: Vec<JointPose>,
    pub batch: PlacedGeometry,
    pub panel_contacts: PanelContacts,
    #[cfg(feature = "equipment")]
    surface_contacts: Vec<PanelContacts>,
    #[cfg(feature = "equipment")]
    material_generation: contact::MaterialGeneration,
    #[cfg(feature = "equipment")]
    mounted_materials:
        std::collections::HashMap<prism_core::instances::InstanceId, contact::MaterialTable>,
    pub geometry: Geometry,
    rigid: Vec<Rigid>,
    trackside: Vec<Rigid>,
    #[cfg(feature = "water")]
    spray: Vec<Spray>,
    #[cfg(feature = "water")]
    sheets: Vec<Sheet>,
    water_indices: std::ops::Range<u32>,
    road_vehicles: Vec<RoadVehicle>,
    pairs: Vec<FacingPair>,
    study: Option<Study>,
    lights: Vec<LocalLight>,
}
impl LocalLight {
    /// Omnidirectional source. Linear RGB intensity gives normal incidence
    /// irradiance at one metre for a small source. Radius in metres bounds
    /// inverse-square falloff near the centre. Shares the strip fade at 8–12 m.
    pub fn point(center: Vec3, radius: f32, intensity: Vec3) -> Result<Self, &'static str> {
        if !center.is_finite()
            || !radius.is_finite()
            || radius <= 0.
            || !intensity.is_finite()
            || intensity.min_element() < 0.
        {
            return Err("invalid point light");
        }
        Ok(Self {
            center: center.extend(0.).to_array(),
            across: [0., 0., 0., radius],
            radiance: intensity.extend(2.).to_array(),
        })
    }

    /// Downward horizontal rectangle. Centre and size are in metres, radiance
    /// is linear RGB. Yaw rotates the long axis about +Y.
    pub fn new(
        center: Vec3,
        yaw: f32,
        size: [f32; 2],
        radiance: Vec3,
    ) -> Result<Self, &'static str> {
        if !center.is_finite()
            || !yaw.is_finite()
            || !radiance.is_finite()
            || radiance.min_element() < 0.
            || size.iter().any(|x| !x.is_finite() || *x <= 0.)
        {
            return Err("invalid horizontal strip light");
        }
        let (s, c) = yaw.sin_cos();
        Ok(Self {
            center: center.extend(size[0] * 0.5).to_array(),
            across: [c, 0., -s, size[1] * 0.5],
            radiance: radiance.extend(1.).to_array(),
        })
    }
}

impl Mesh {
    /// Allow ordinary water at level zero to refract surfaces up to this
    /// height above the mean plane. Include wake lift in the upper bound.
    /// Zero restores the stock capture. ShallowWater owns its own limit.
    pub fn set_refraction_crest(&mut self, metres: f32) {
        assert!(metres.is_finite() && metres >= 0.);
        self.refraction_crest = metres;
    }

    /// Sample the planar reflection along the local reflected ray at this
    /// maximum distance in metres, shortening it over calm water. This
    /// enables footprint filtering. Zero retains the default projection.
    pub fn set_reflection_reach(&mut self, metres: f32) {
        assert!(metres.is_finite() && metres >= 0.);
        self.reflection_reach = metres;
    }

    /// Test once on upload. A common positive projection bounds the
    /// interpolated normal away from zero anywhere inside each triangle.
    #[cfg(feature = "opaque-terrain")]
    pub fn opaque_terrain(&self) -> bool {
        self.articulation.is_none()
            && !self.geometry.indices.is_empty()
            && self.geometry.indices.len().is_multiple_of(3)
            && self.geometry.indices.as_chunks::<3>().0.iter().all(|tri| {
                let [Some(a), Some(b), Some(c)] =
                    [tri[0], tri[1], tri[2]].map(|i| self.geometry.vertices.get(i as usize))
                else {
                    return false;
                };
                let tag = a.position[3];
                if !(tag == Material::Soil.tag() || tag == Material::Rock.tag())
                    || b.position[3] != tag
                    || c.position[3] != tag
                {
                    return false;
                }
                let normals = [a, b, c].map(|v| Vec3::from_slice(&v.normal));
                let axis = normals.iter().sum::<Vec3>().normalize_or_zero();
                normals.iter().all(|n| n.dot(axis) > 0.01)
            })
    }

    /// Append to the current frame. Rebuilding a world clears transient lights.
    pub fn add_light(&mut self, light: LocalLight) {
        self.lights.push(light);
    }

    /// Replace all local sources on a retained mesh before the next full
    /// submission. Pass an empty slice to disable them.
    pub fn set_lights(&mut self, lights: &[LocalLight]) {
        self.lights.clear();
        self.lights.extend_from_slice(lights);
    }

    pub fn lights(&self) -> &[LocalLight] {
        &self.lights
    }

    /// Dynamic mesh triangles, counting both opaque and glazed faces once.
    pub fn triangle_count(&self) -> usize {
        (self.geometry.indices.len() + self.geometry.glazing.len()) / 3
            + self
                .environment
                .lake
                .as_ref()
                .map_or(0, |l| l.grid.geometry.indices.len() / 3)
            + self
                .rigid
                .iter()
                .chain(&self.trackside)
                .map(|part| part.source.triangle_count())
                .sum::<usize>()
    }

    /// Place a reusable opaque and glazed model directly in world coordinates.
    pub fn place_rigid(&mut self, source: &'static Mesh, origin: Vec3, axes: glam::Mat3) {
        self.place(RigidSource::Static(source), origin, axes);
    }

    /// Place a runtime model. Clones of one Arc share a GPU upload per
    /// renderer. The renderer releases it on preparation after the last
    /// owner drops the model. Use a new allocation for changed geometry.
    pub fn place_shared_rigid(
        &mut self,
        source: std::sync::Arc<Mesh>,
        origin: Vec3,
        axes: glam::Mat3,
    ) {
        self.place(RigidSource::Shared(source), origin, axes);
    }

    fn place(&mut self, source: RigidSource, origin: Vec3, axes: glam::Mat3) {
        self.rigid.push(Rigid {
            source,
            origin,
            axes,
            world_space: true,
        });
    }

    /// Start a fresh set of independent placements. Paired vehicles own
    /// ranges in this list and must be reset by their scene builder.
    pub fn clear_rigid(&mut self) {
        assert!(self.pairs.is_empty());
        self.rigid.clear();
    }

    /// Expand rigid placements for CPU consumers and reference captures.
    pub fn bake_rigid(&mut self) {
        self.bake_from(0);
        // Track fittings participate in the water and shadow passes, but
        // the side-on reflection atlas must contain only the two cars.
        let mut trackside = std::mem::take(&mut self.trackside);
        for part in trackside.drain(..) {
            self.expand(part);
        }
        self.trackside = trackside;
    }

    fn bake_from(&mut self, start: usize) {
        let mut rigid = std::mem::take(&mut self.rigid);
        for (index, part) in rigid.drain(start..).enumerate() {
            let index = index + start;
            let first = self.geometry.indices.len() as u32;
            let pane = self.geometry.glazing.len() as u32;
            self.expand(part);
            if let Some(pair) = self
                .pairs
                .iter_mut()
                .find(|p| (p.rigid[0]..p.rigid[1]).contains(&index))
            {
                if index == pair.rigid[0] {
                    pair.spans[1][0] = first;
                    pair.glass[0] = pane;
                }
                pair.spans[1][1] = self.geometry.indices.len() as u32;
                pair.glass[1] = self.geometry.glazing.len() as u32;
                if index + 1 == pair.rigid[1] {
                    pair.rigid = [0; 2];
                }
            }
        }
        self.rigid = rigid;
    }

    fn expand(&mut self, part: Rigid) {
        let base = self.geometry.vertices.len() as u32;
        self.geometry
            .vertices
            .extend(part.source.geometry.vertices.iter().map(|a| {
                let mut p = part.axes * Vec3::from_slice(&a.position);
                let mut n = part.axes * Vec3::from_slice(&a.normal);
                let (shape, material) = deformation::Deformation::decode(a.position[3]);
                shape.apply(&mut p, &mut n, part.axes.x_axis, a.position[0]);
                let p = part.origin + p;
                let kind = material
                    + if part.world_space {
                        material::WORLD_OFFSET
                    } else {
                        0.
                    };
                Vertex {
                    position: p.extend(kind).to_array(),
                    normal: n.extend(a.normal[3]).to_array(),
                    color: a.color,
                }
            }));
        self.geometry
            .glazing
            .extend(part.source.geometry.glazing.iter().map(|i| base + i));
        self.geometry
            .indices
            .extend(part.source.geometry.indices.iter().map(|i| base + i));
    }

    /// Sample the renderer's shared 2D surface. UVs run from the top left.
    /// Set the same material at every vertex of a display triangle.
    #[cfg(feature = "surface-map")]
    pub fn display_vertex(&mut self, position: Vec3, normal: Vec3, uv: [f32; 2]) -> u32 {
        self.vertex(
            position,
            normal,
            Vec3::new(uv[0], uv[1], 0.),
            0.5,
            0.,
            material::DISPLAY,
        )
    }

    pub fn vertex(
        &mut self,
        p: Vec3,
        n: Vec3,
        c: Vec3,
        rough: f32,
        emission: f32,
        kind: f32,
    ) -> u32 {
        self.push_vertex(Vertex {
            position: p.extend(kind).to_array(),
            normal: n.extend(rough).to_array(),
            color: c.extend(emission).to_array(),
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_y: f32,
} // radians
mod deformation;
#[cfg(any(feature = "coupe", feature = "boats"))]
#[path = "performance/geometry/mod.rs"]
mod geometry;
mod tyre;
#[cfg(feature = "coupe")]
pub use geometry::coupe::{Coupe, CoupePose};

#[cfg(any(feature = "water", feature = "coupe"))]
const CYAN: Vec3 = Vec3::new(0.014, 0.76, 0.98);
#[cfg(any(feature = "water", feature = "coupe"))]
const PINK: Vec3 = Vec3::new(1., 0.028, 0.32);

/// A parcel of atomised water. Coordinates follow the course until projection.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Spray {
    center_radius: [f32; 4],
    velocity_density: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Edge {
    root_age: [f32; 4],
    lip_density: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Sheet {
    edges: [Edge; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Study {
    pub controls: [f32; 4],
    pub lattice: bool,
    pub proxy_start: u32,
    pub proxy_end: u32,
}

impl Study {
    // Fit the original portrait gate inside wider previews.
    pub fn projection(self, mut camera: crate::Camera, aspect: f32) -> glam::Mat4 {
        let tilt = (0.51 * self.controls[0]).sin();
        let roll = if self.lattice {
            0.17 * tilt - 0.07
        } else {
            0.25 * tilt + 0.23
        };
        camera.fov_y = 2. * (aspect.min(9. / 16.).recip() / 3.85).atan();
        camera.matrix_with_roll(aspect, roll)
    }
}

pub mod gpu;
pub mod meter;
pub mod motion;
#[cfg(feature = "soundstage")]
pub mod observatory;
pub mod picture;
#[cfg(test)]
mod support;
#[cfg(test)]
use support::block_on;
mod hdr;
pub use hdr::{HdrOptics, HdrSettings};
mod livery;
#[cfg(test)]
mod optics;
mod rail;
pub use livery::{Grade, Livery, Panel};
mod medium;
pub use medium::MediumProfile;
mod options;
pub use options::{LightColors, MeterScope, RendererOptions, RendererStartup};
/// For `examples/dxil.rs`: the pass whose HLSL wgpu is generating on this thread.
pub use render::dxil::capture_key as dxil_capture_key;
/// Passes that loaded precompiled DXIL, and passes wgpu compiled instead
/// (theirs missing or refused), in this process so far.
pub use render::dxil::status as dxil_status;
/// The first line `examples/dxil.rs` writes to a DXIL set's `manifest.txt`.
pub use render::dxil::MANIFEST_VERSION as DXIL_MANIFEST_VERSION;
pub use render::{DepthPolicy, SurfaceRequirements};
mod render;
#[cfg(feature = "pass-timing")]
pub mod timing;
pub use rail::{Course, Matter, RailLayer, ShellAnchor, TILE_BYTES};
pub use render::{
    Aperture, AssemblyPool, Composition, Effect, LensTargets, ObserverTargets, PipelineWarmup,
    Renderer, SceneUpdate, ViewFinish, ViewRole,
};
pub use render::{
    FacingCapture, GravelLayer, Layer, LayerEncoder, LayerFormats, LayerGeneration, LayerLayouts,
    Lens, PlanarCapture, Resolve, SampleInputs, ShadowVolume, Solid, WorldSamples, LAYER_FORMATS,
};

/// Shared by the sun disc, specular highlights and the shadow projector.
#[derive(Clone, Copy, PartialEq)]
pub struct Sun {
    pub bend: Bend,
    pub shaft: [f32; 4],
    /// Unit vector from the scene toward the sun, including directly above or below.
    pub direction: Vec3,
    pub time: f32,
    pub speed: f32,
}

#[cfg(feature = "clay")]
#[path = "performance/clay.rs"]
pub mod clay;
#[cfg(feature = "water")]
mod performance;
#[cfg(feature = "water")]
pub use performance::*;

pub fn camera(index: u8) -> Camera {
    let (eye, target, fov_y) = match index % 3 {
        1 => ([7.6, 5., -3.8], [0., 0.5, 0.], 0.91),
        2 => ([0., 13., -0.5], [0., 0., 0.], 0.93),
        _ => ([0., 3.25, -9.2], [0., 0.75, 2.], 0.91),
    };
    Camera {
        eye: eye.into(),
        target: target.into(),
        fov_y,
    }
}

mod bend;
mod route;
pub use bend::Bend;

// Rotate in pixel coordinates about the optical centre. Leave zero roll
// untouched, including the exact forward and reverse depth cache keys.
fn roll_projection(view: glam::Mat4, aspect: f32, roll: f32) -> glam::Mat4 {
    if roll == 0. || !roll.is_finite() {
        return view;
    }
    let scale = glam::Mat4::from_scale(Vec3::new(aspect, 1., 1.));
    scale.inverse() * glam::Mat4::from_rotation_z(-roll) * scale * view
}

/// Finite clipping distances along the camera axis, in metres. Assign a
/// range to a slot of [`Renderer::clip`] and use it for that shot's picks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipRange {
    near: f32,
    far: f32,
}

impl Default for ClipRange {
    fn default() -> Self {
        Self {
            near: 0.04,
            far: 180.,
        }
    }
}

impl ClipRange {
    /// Both planes must be positive, ordered and representable in the
    /// single-precision perspective transform.
    pub fn new(near: f32, far: f32) -> Option<Self> {
        if !(near > 0. && far > near && far.is_finite()) {
            return None;
        }
        let scale = (far - near).recip();
        let offset = near * far * scale;
        (offset > 0. && offset.is_finite() && far * scale > 1.).then_some(Self { near, far })
    }

    /// World to clip space, with clockwise roll in radians. Swap the
    /// planes before projection to preserve reversed depth precision.
    pub fn matrix(self, camera: Camera, aspect: f32, roll: f32, reversed: bool) -> glam::Mat4 {
        let planes = if reversed {
            [self.far, self.near]
        } else {
            [self.near, self.far]
        };
        let view = prism_core::camera::Space::Left.matrix(
            camera.eye,
            camera.target,
            camera.fov_y,
            aspect,
            planes,
        );
        roll_projection(view, aspect, roll)
    }

    /// Pick the visible portion of the course at normalized screen UV.
    /// Both depth conventions use the same ray and axial distances.
    pub fn course_hit(
        self,
        camera: Camera,
        aspect: f32,
        [u, v]: [f32; 2],
        bend: Bend,
        roll: f32,
    ) -> Option<[f32; 2]> {
        // Construct a unit-depth ray in eye space. Subtracting the eye
        // after unprojection loses precision for distant cameras.
        let uv = Vec3::new(2. * u - 1., 1. - 2. * v, 1.);
        let local = roll_projection(glam::Mat4::IDENTITY, aspect, -roll).transform_vector3(uv);
        let h = (camera.fov_y * 0.5).tan();
        let view = prism_core::camera::Space::Left.view(camera.eye, camera.target);
        let ray = glam::Mat3::from_mat4(view).transpose() * (local * Vec3::new(aspect * h, h, 1.));
        camera.course_intersection(ray, bend, Some(self))
    }
}

impl Camera {
    /// Screen length of a camera-parallel segment centred at a world point.
    /// Useful for detail selection. A centre behind the eye returns zero.
    /// This is not a visibility test for the object's bounding volume.
    pub fn projected_span(self, center: Vec3, metres: f32, height: u32) -> f32 {
        let depth = (center - self.eye).dot((self.target - self.eye).normalize_or_zero());
        if depth <= 0. {
            return 0.;
        }
        metres.abs() * height as f32 / (2. * depth * (self.fov_y * 0.5).tan())
    }

    pub fn matrix(self, aspect: f32) -> glam::Mat4 {
        ClipRange::default().matrix(self, aspect, 0., false)
    }
    /// Forward projection with clockwise image rotation in radians.
    pub fn matrix_with_roll(self, aspect: f32, roll: f32) -> glam::Mat4 {
        roll_projection(self.matrix(aspect), aspect, roll)
    }

    /// Intersect a normalized screen point with the undisturbed pool.
    pub fn water_hit(self, aspect: f32, [u, v]: [f32; 2]) -> Option<[f32; 2]> {
        self.course_hit(aspect, [u, v], Bend::default())
    }

    pub fn course_hit(self, aspect: f32, point: [f32; 2], bend: Bend) -> Option<[f32; 2]> {
        self.course_hit_with_roll(aspect, point, bend, 0.)
    }

    /// Pick through the same roll as the corresponding renderer slot.
    pub fn course_hit_with_roll(
        self,
        aspect: f32,
        [u, v]: [f32; 2],
        bend: Bend,
        roll: f32,
    ) -> Option<[f32; 2]> {
        let p = self
            .matrix_with_roll(aspect, roll)
            .inverse()
            .project_point3(Vec3::new(2. * u - 1., 1. - 2. * v, 0.5));
        self.course_intersection(p - self.eye, bend, None)
    }

    fn course_intersection(
        self,
        ray: Vec3,
        bend: Bend,
        range: Option<ClipRange>,
    ) -> Option<[f32; 2]> {
        if ray.y >= 0. {
            return None;
        }
        let t = -self.eye.y / ray.y;
        if range.is_some_and(|r| !(r.near..=r.far).contains(&t)) {
            return None;
        }
        let hit = bend.inverse(self.eye + ray * t);
        (hit.x.abs() <= 6. && (-12.0..=39.).contains(&hit.z)).then_some([hit.x, hit.z])
    }
}

#[cfg(all(test, feature = "opaque-terrain"))]
#[test]
fn opaque_terrain_requires_static_uniform_mineral_faces() {
    let mut mesh = Mesh::default();
    assert!(!mesh.opaque_terrain());
    let ground = Vertex {
        position: [0., 0., 0., 24.],
        normal: [0., 1., 0., 0.8],
        color: [0.; 4],
    };
    mesh.geometry.vertices = vec![ground; 6];
    mesh.geometry.indices = (0..6).collect();
    for v in &mut mesh.geometry.vertices[3..] {
        v.position[3] = 25.;
    }
    assert!(mesh.opaque_terrain());
    for tag in [1., 25., f32::NAN] {
        mesh.geometry.vertices[0].position[3] = tag;
        assert!(!mesh.opaque_terrain());
    }
    mesh.geometry.vertices[0] = ground;
    for y in [0., -1., f32::NAN] {
        mesh.geometry.vertices[0].normal[1] = y;
        assert!(!mesh.opaque_terrain());
    }
    mesh.geometry.vertices[0] = ground;
    mesh.articulation = Some(Default::default());
    assert!(!mesh.opaque_terrain());
}
