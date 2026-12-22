//! Camera-independent scene extraction. Metres, +Y up, +Z down the course.
use glam::Vec3;
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 4], // xyz, material (0 opaque, 1 water, 2 droplet)
    pub normal: [f32; 4],   // xyz, roughness (water aeration, rigid lighting codes ≤ -128)
    pub color: [f32; 4],    // linear rgb, emissive multiplier
}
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

/// Horizontal rectangular emitters extracted with the geometry. Centre and
/// half extents are in metres. Radiance is linear RGB.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct StripLight {
    center: [f32; 4],
    across: [f32; 4],
    radiance: [f32; 4],
}

#[derive(Debug, PartialEq)]
struct Rigid {
    source: &'static Mesh,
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
    pub cell: [i32; 4],
}
#[derive(Default, Debug, PartialEq)]
pub struct GravelPatch {
    pub eye: [f32; 2],
    pub anchors: Vec<GrainAnchor>,
}

pub type Assemblies = prism_core::instances::Instances<Assembly>;
pub type Emitters = prism_core::instances::Instances<StripLight>;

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

#[derive(Default, Debug, PartialEq)]
pub struct Mesh {
    pub shallow: Option<ShallowWater>,
    pub lake: Option<LakeWake>,
    pub discs: DiscSet,
    pub gravel: GravelPatch,
    pub assemblies: Assemblies,
    pub articulation: Option<std::sync::Arc<Articulation>>,
    pub palette: Vec<JointPose>,
    pub resident: Option<std::sync::Arc<Mesh>>,
    /// The resident shell and this moving index range share each placement.
    pub posed: std::ops::Range<u32>,
    /// Last indices of the posed mesh, visible only in the colour pass.
    pub guide_indices: u32,
    /// Vertices touched by posed indices. Leave empty to disable instance culling.
    pub posed_vertices: std::ops::Range<usize>,
    pub placements: Vec<[f32; 3]>,
    pub panel_contacts: PanelContacts,
    /// XZ centre, front radius and radiance of each travelling light.
    pub rings: [[f32; 4]; 4],
    /// Alternate stations for one instrument. Draw only the placement closest
    /// to the lens target across colour, water and shadow passes.
    pub alternate_stations: bool,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Convex tinted shells, sharing vertex storage with the opaque body.
    pub glazing: Vec<u32>,
    rigid: Vec<Rigid>,
    trackside: Vec<Rigid>,
    #[cfg(feature = "water")]
    spray: Vec<Spray>,
    #[cfg(feature = "water")]
    sheets: Vec<Sheet>,
    water_indices: std::ops::Range<u32>,
    pub sky: Sky,
    road_vehicles: Vec<RoadVehicle>,
    pairs: Vec<FacingPair>,
    study: Option<Study>,
    lights: Vec<StripLight>,
}
impl StripLight {
    /// Downward horizontal rectangle. Yaw rotates the long axis about +Y.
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
    /// Test once on upload. A common positive projection bounds the
    /// interpolated normal away from zero anywhere inside each triangle.
    #[cfg(feature = "opaque-terrain")]
    pub fn opaque_terrain(&self) -> bool {
        self.articulation.is_none()
            && !self.indices.is_empty()
            && self.indices.len().is_multiple_of(3)
            && self.indices.as_chunks::<3>().0.iter().all(|tri| {
                let [Some(a), Some(b), Some(c)] =
                    [tri[0], tri[1], tri[2]].map(|i| self.vertices.get(i as usize))
                else {
                    return false;
                };
                let tag = a.position[3];
                if !(tag == 24. || tag == 25.) || b.position[3] != tag || c.position[3] != tag {
                    return false;
                }
                let normals = [a, b, c].map(|v| Vec3::from_slice(&v.normal));
                let axis = normals.iter().sum::<Vec3>().normalize_or_zero();
                normals.iter().all(|n| n.dot(axis) > 0.01)
            })
    }

    /// Append to the current frame. Rebuilding a world clears transient lights.
    pub fn add_light(&mut self, light: StripLight) {
        self.lights.push(light);
    }

    pub fn lights(&self) -> &[StripLight] {
        &self.lights
    }

    /// Dynamic mesh triangles, counting both opaque and glazed faces once.
    pub fn triangle_count(&self) -> usize {
        (self.indices.len() + self.glazing.len()) / 3
            + self.lake.as_ref().map_or(0, |l| l.grid.indices.len() / 3)
            + self
                .rigid
                .iter()
                .chain(&self.trackside)
                .map(|part| part.source.triangle_count())
                .sum::<usize>()
    }

    /// Place a reusable opaque and glazed model directly in world coordinates.
    pub fn place_rigid(&mut self, source: &'static Mesh, origin: Vec3, axes: glam::Mat3) {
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
            let first = self.indices.len() as u32;
            let pane = self.glazing.len() as u32;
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
                pair.spans[1][1] = self.indices.len() as u32;
                pair.glass[1] = self.glazing.len() as u32;
                if index + 1 == pair.rigid[1] {
                    pair.rigid = [0; 2];
                }
            }
        }
        self.rigid = rigid;
    }

    fn expand(&mut self, part: Rigid) {
        let base = self.vertices.len() as u32;
        self.vertices.extend(part.source.vertices.iter().map(|a| {
            let p = part.axes * Vec3::from_slice(&a.position);
            let n = part.axes * Vec3::from_slice(&a.normal);
            #[cfg(feature = "coupe")]
            let (p, n) = if a.position[3] == tyre::RUBBER {
                let (mut p, mut n) = (p, n);
                tyre::flatten(&mut p, &mut n, part.axes.x_axis, a.position[0]);
                (p, n)
            } else {
                (p, n)
            };
            let p = part.origin + p;
            let kind = a.position[3] + if part.world_space { 32. } else { 0. };
            Vertex {
                position: p.extend(kind).to_array(),
                normal: n.extend(a.normal[3]).to_array(),
                color: a.color,
            }
        }));
        self.glazing
            .extend(part.source.glazing.iter().map(|i| base + i));
        self.indices
            .extend(part.source.indices.iter().map(|i| base + i));
    }

    /// Sample the renderer's shared 2D surface. UVs run from the top left.
    /// Set the same material at every vertex of a display triangle.
    #[cfg(feature = "surface-map")]
    pub fn display_vertex(&mut self, position: Vec3, normal: Vec3, uv: [f32; 2]) -> u32 {
        self.vertex(position, normal, Vec3::new(uv[0], uv[1], 0.), 0.5, 0., 30.)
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
        let i = self.vertices.len() as u32;
        self.vertices.push(Vertex {
            position: p.extend(kind).to_array(),
            normal: n.extend(rough).to_array(),
            color: c.extend(emission).to_array(),
        });
        i
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub fov_y: f32,
} // radians
#[cfg(any(feature = "coupe", feature = "boats"))]
#[path = "performance/geometry/mod.rs"]
mod geometry;
#[cfg(feature = "coupe")]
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
        let scale = glam::Mat4::from_scale(Vec3::new(aspect, 1., 1.));
        scale.inverse() * glam::Mat4::from_rotation_z(-roll) * scale * camera.matrix(aspect)
    }
}

pub mod meter;
#[cfg(feature = "soundstage")]
pub mod observatory;
#[cfg(test)]
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            return v;
        }
        std::thread::yield_now();
    }
}
mod livery;
#[cfg(all(test, feature = "performance"))]
mod optics;
mod rail;
pub use livery::{Grade, Livery, Panel};
mod render;
#[cfg(feature = "pass-timing")]
pub mod timing;
pub use rail::{Course, Matter, ShellAnchor, TILE_BYTES};
pub use render::{Aperture, Composition, Renderer, ViewFinish, ViewRole};

/// Shared by the sun disc, specular highlights and the shadow projector.
#[derive(Clone, Copy)]
pub struct Sun {
    pub bend: Bend,
    pub shaft: [f32; 4],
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

impl Camera {
    pub fn matrix(self, aspect: f32) -> glam::Mat4 {
        prism_core::camera::Space::Left.matrix(
            self.eye,
            self.target,
            self.fov_y,
            aspect,
            [0.04, 180.],
        )
    }
    /// Intersect a normalized screen point with the undisturbed pool.
    pub fn water_hit(self, aspect: f32, [u, v]: [f32; 2]) -> Option<[f32; 2]> {
        self.course_hit(aspect, [u, v], Bend::default())
    }

    pub fn course_hit(self, aspect: f32, [u, v]: [f32; 2], bend: Bend) -> Option<[f32; 2]> {
        let p =
            self.matrix(aspect)
                .inverse()
                .project_point3(Vec3::new(2. * u - 1., 1. - 2. * v, 0.5));
        let ray = p - self.eye;
        if ray.y >= 0. {
            return None;
        }
        let hit = bend.inverse(self.eye - ray * (self.eye.y / ray.y));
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
    mesh.vertices = vec![ground; 6];
    mesh.indices = (0..6).collect();
    for v in &mut mesh.vertices[3..] {
        v.position[3] = 25.;
    }
    assert!(mesh.opaque_terrain());
    for tag in [1., 25., f32::NAN] {
        mesh.vertices[0].position[3] = tag;
        assert!(!mesh.opaque_terrain());
    }
    mesh.vertices[0] = ground;
    for y in [0., -1., f32::NAN] {
        mesh.vertices[0].normal[1] = y;
        assert!(!mesh.opaque_terrain());
    }
    mesh.vertices[0] = ground;
    mesh.articulation = Some(Default::default());
    assert!(!mesh.opaque_terrain());
}
