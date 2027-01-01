use crate::{Camera, Mesh, Vertex};
mod topology;
use glam::{camera::lh, Vec3};
use prism_core::camera::Space;
use wgpu::*;

const HDR: TextureFormat = TextureFormat::Rgba16Float;
// WebKit comparison at identical lens dimensions. Native views keep 4x MSAA.
const AA: u32 = if cfg!(all(target_arch = "wasm32", feature = "single-sample")) {
    1
} else {
    4
};
const MAP: u32 = 2048;
const DEPTH: TextureFormat = TextureFormat::Depth32Float;

fn stock_shadow(center: Vec3, sun: Vec3) -> glam::Mat4 {
    lh::proj::directx::orthographic(-22., 22., -15., 15., 1., 85.)
        * Space::Left.view(center + sun * 42., center)
}

#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct SceneLighting {
    strips: u32,
    fill: u32,
    vehicles: u32,
    sky: u32,
}

#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Frame {
    camera: [[f32; 4]; 4],
    inverse_camera: [[f32; 4]; 4],
    light: [[f32; 4]; 4],
    eye: [f32; 4],
    sun: [f32; 4],
    motion: [f32; 4],
    light_colors: [[f32; 4]; 4],
    patch: [f32; 4],
    optics: [f32; 4],
    shaft: [f32; 4],
    crop: [f32; 4],
    aperture: [f32; 4],
    course: [f32; 4],
    route: [[f32; 4]; 64],
    scene_lighting: SceneLighting,
    rings: [[f32; 4]; 4],
    centers: [[f32; 4]; 2],
    lateral: [f32; 4],
    livery: [[f32; 4]; 2],
    surface: [[f32; 4]; 2],
    detail: [[f32; 4]; 2],
    grade: [f32; 4],
    equipment_finish: [f32; 4],
    water_plane: [f32; 4],
    downwelling: [f32; 4],
}

#[cfg(feature = "water")]
struct FluidPasses {
    sheets: Buffer,
    sheet_count: u32,
    sheet_passes: [Pass; 2],
    spray: Buffer,
    spray_count: u32,
    mist: [Pass; 2],
}

mod grit;
pub use grit::GravelLayer;
mod axial;
mod lake;
mod layer;
pub use layer::{
    FacingCapture, Layer, LayerEncoder, LayerFormats, LayerGeneration, LayerLayouts, Lens,
    PlanarCapture, Resolve, SampleInputs, ShadowVolume, Solid, WorldSamples, LAYER_FORMATS,
};
// Both direct and reconstructed shading must use the same light bindings.
// Pipeline reflection needs the exact same static source as module creation.
macro_rules! world_source {
    ($path:expr) => {{
        #[cfg(target_arch = "wasm32")]
        let text = concat!(
            "diagnostic(off, derivative_uniformity);\n",
            include_str!($path)
        );
        #[cfg(not(target_arch = "wasm32"))]
        let text = include_str!($path);
        text
    }};
}
macro_rules! world_shader {
    ($prefix:literal) => {{
        #[cfg(all(feature = "equipment", feature = "surface-map"))]
        let source = world_source!(concat!($prefix, "display-world.wgsl"));
        #[cfg(all(not(feature = "equipment"), feature = "surface-map"))]
        let source = world_source!(concat!($prefix, "display-plain.wgsl"));
        #[cfg(all(feature = "equipment", not(feature = "surface-map")))]
        let source = world_source!(concat!($prefix, "world.wgsl"));
        #[cfg(not(any(feature = "equipment", feature = "surface-map")))]
        let source = world_source!(concat!($prefix, "plain.wgsl"));
        source
    }};
}
mod footprint;
mod plan;
#[cfg(all(test, feature = "performance"))]
mod race_test;
#[cfg(all(test, feature = "equipment"))]
mod receiver_tests;
#[cfg(feature = "equipment")]
mod receivers;
#[cfg(test)]
mod resolve_test;
mod shadows;
mod surface;
mod updates;
pub use surface::SurfaceRequirements;
pub use updates::SceneUpdate;
mod surfel;
use plan::{Step, WaterTargets};
mod adaptive;
mod composite;
mod depth;
pub(crate) mod dxil;
mod pipeline;
use crate::{RendererOptions, RendererStartup};
pub use depth::Policy as DepthPolicy;
pub use footprint::{LensTargets, ObserverTargets};
pub use pipeline::{Effect, PipelineWarmup};
use shadows::bindings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewRole {
    Primary,
    Observer,
}

impl Pass {
    fn lens(&self, reverse: bool) -> &RenderPipeline {
        if reverse {
            self.reverse.as_ref().unwrap()
        } else {
            &self.pipeline
        }
    }
}

struct Pass {
    entry: pipeline::Entry,
    reverse: Option<RenderPipeline>,
    shadow_group: Option<usize>,
    pipeline: pipeline::Pipeline,
    group: BindGroup,
}
#[derive(Clone, Copy)]
struct Bounds {
    lo: Vec3,
    hi: Vec3,
}

// Match waterline() and the submerged fragment cutoff in the world shader.
#[derive(Clone, Copy)]
enum WaterPass {
    Direct,
    Reflection(f32),
    Refraction(f32),
}

#[derive(Clone, Copy)]
struct WaterPlane {
    level: f32,
    crest: f32,
    shallow: bool,
    reach: f32,
}

impl WaterPlane {
    fn from_mesh(mesh: &Mesh) -> Self {
        match mesh.environment.shallow {
            Some(p) => Self {
                reach: mesh.reflection_reach,
                level: p.level,
                crest: p.crest,
                shallow: true,
            },
            None => Self {
                level: 0.,
                crest: mesh.refraction_crest,
                reach: mesh.reflection_reach,
                shallow: false,
            },
        }
    }

    fn uniform(self) -> [f32; 4] {
        [
            self.level,
            self.crest,
            u32::from(self.shallow) as f32,
            self.reach,
        ]
    }
}

impl WaterPass {
    fn for_step(step: plan::Step, surface: WaterPlane) -> Self {
        let level = surface.level;
        match step {
            plan::Step::Reflection => Self::Reflection(level),
            plan::Step::Refraction => Self::Refraction(level + surface.crest),
            _ => Self::Direct,
        }
    }
}

impl Bounds {
    fn include(mut self, vertices: &[Vertex]) -> Self {
        for v in vertices {
            let p = Vec3::from_slice(&v.position);
            self.lo = self.lo.min(p);
            self.hi = self.hi.max(p);
        }
        self
    }

    fn visible(self, offset: Vec3, clip: Option<glam::Mat4>, water: WaterPass) -> bool {
        let mut lo = self.lo + offset;
        let mut hi = self.hi + offset;
        match water {
            WaterPass::Reflection(level) => {
                if hi.y < level - 0.0001 {
                    return false;
                }
                (lo.y, hi.y) = (2. * level - hi.y, 2. * level - lo.y);
            }
            WaterPass::Refraction(limit) if lo.y > limit + 0.0001 => return false,
            _ => {}
        }
        let Some(clip) = clip else { return true };
        // In WebGPU clip space -w <= x,y <= w and 0 <= z <= w.
        // The support point maximises the signed distance to each plane.
        let [x, y, z, w] = [clip.row(0), clip.row(1), clip.row(2), clip.row(3)];
        let center = ((lo + hi) * 0.5).extend(1.);
        let radius = (hi - lo) * 0.5;
        [w + x, w - x, w + y, w - y, z, w - z]
            .into_iter()
            .all(|plane| plane.dot(center) + plane.truncate().abs().dot(radius) >= -0.0001)
    }
}

#[test]
fn ordinary_crests_expand_refraction_without_switching_to_shallow_shading() {
    let mut mesh = Mesh::default();
    assert_eq!(WaterPlane::from_mesh(&mesh).uniform(), [0.; 4]);
    mesh.set_refraction_crest(0.12);
    let plane = WaterPlane::from_mesh(&mesh);
    assert_eq!(plane.uniform(), [0., 0.12, 0., 0.]);
    let bed = WaterPass::for_step(plan::Step::Refraction, plane);
    let plank = Bounds {
        lo: Vec3::splat(0.056),
        hi: Vec3::splat(0.068),
    };
    assert!(plank.visible(Vec3::ZERO, None, bed));
    assert!(!plank.visible(Vec3::Y * 0.07, None, bed));
    mesh.environment.shallow = Some(crate::ShallowWater {
        level: 1.,
        crest: 0.01,
    });
    assert_eq!(WaterPlane::from_mesh(&mesh).uniform(), [1., 0.01, 1., 0.]);
}

#[test]
fn reflection_distance_does_not_change_capture_limits() {
    let mut mesh = Mesh::default();
    mesh.set_refraction_crest(0.12);
    mesh.set_reflection_reach(1.8);
    assert_eq!(WaterPlane::from_mesh(&mesh).uniform(), [0., 0.12, 0., 1.8]);
    mesh.environment.shallow = Some(crate::ShallowWater {
        level: 0.6,
        crest: 0.01,
    });
    assert_eq!(WaterPlane::from_mesh(&mesh).uniform(), [0.6, 0.01, 1., 1.8]);
    mesh.set_reflection_reach(0.);
    assert_eq!(WaterPlane::from_mesh(&mesh).uniform(), [0.6, 0.01, 1., 0.]);
}

#[test]
fn crossing_the_waterline_keeps_both_passes_and_the_reflected_camera() {
    let body = Bounds {
        lo: Vec3::new(-1., -0.1, 0.2),
        hi: Vec3::new(1., 0.1, 0.5),
    };
    let view = Some(glam::Mat4::IDENTITY);
    let plane = WaterPlane {
        shallow: true,
        level: 0.60,
        crest: 0.016,
        reach: 0.,
    };
    let mirror = WaterPass::for_step(plan::Step::Reflection, plane);
    let bed = WaterPass::for_step(plan::Step::Refraction, plane);
    assert!(body.visible(Vec3::Y * 0.6, view, mirror));
    assert!(body.visible(Vec3::Y * 0.71, view, bed));
    assert!(!body.visible(Vec3::Y * 0.72, view, bed));
    assert!(!body.visible(Vec3::Y * 0.48, view, mirror));
    assert!(body.visible(Vec3::ZERO, view, WaterPass::Reflection(0.)));
    assert!(body.visible(Vec3::ZERO, view, WaterPass::Refraction(0.)));
    assert!(!body.visible(Vec3::Y, view, WaterPass::Refraction(0.)));
    assert!(!body.visible(-Vec3::Y, view, WaterPass::Reflection(0.)));
    assert!(!body.visible(-Vec3::Z, view, WaterPass::Direct));
    assert!(body.visible(-Vec3::Z, None, WaterPass::Direct));
    let above = Some(glam::Mat4::from_translation(Vec3::Y * 3.));
    assert!(!body.visible(Vec3::Y * 3., above, WaterPass::Direct));
    assert!(body.visible(Vec3::Y * 3., above, WaterPass::Reflection(0.)));
}

mod assemblies;
pub use assemblies::AssemblyPool;
mod facing;
pub(crate) mod parts;
mod pose;
mod selection;
use parts::Parts;

struct Resident {
    geometry: std::sync::Arc<StaticGeometry>,
    controls: Option<pose::Controls>,
}

struct StaticGeometry {
    water: bool,
    fixed_on_circuit: bool,
    bounds: Bounds,
    source: std::sync::Arc<Mesh>,
    vertices: Buffer,
    indices: Buffer,
}
impl Resident {
    fn new(
        device: &Device,
        geometry: std::sync::Arc<StaticGeometry>,
        trace: bool,
        single_device_models: bool,
    ) -> Self {
        let controls = geometry
            .source
            .articulation
            .as_deref()
            .map(|a| pose::Controls::upload(device, a, trace, single_device_models));
        Self { geometry, controls }
    }
}

impl StaticGeometry {
    fn upload(device: &Device, mesh: &std::sync::Arc<Mesh>) -> Self {
        use wgpu::util::DeviceExt;
        let create = |label, usage, contents| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                usage,
                contents,
            })
        };
        Self {
            water: plan::uses_water(mesh),
            // place() leaves equipment in booth space on a sampled route.
            // Check moving controls too. Lamp edits can retag them as 10.
            fixed_on_circuit: mesh
                .geometry
                .vertices
                .iter()
                .chain(mesh.articulation.iter().flat_map(|a| &a.vertices))
                .all(|v| v.position[3] >= 9.5),
            bounds: Bounds {
                lo: Vec3::splat(f32::INFINITY),
                hi: Vec3::splat(f32::NEG_INFINITY),
            }
            .include(&mesh.geometry.vertices),
            source: mesh.clone(),
            vertices: create(
                "Prism static vertices",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&mesh.geometry.vertices),
            ),
            indices: create(
                "Prism static indices",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&mesh.geometry.indices),
            ),
        }
    }
}
#[derive(Clone, Copy)]
struct Prepared {
    shadow: Option<ShadowVolume>,
    plane: WaterPlane,
    scene_lighting: SceneLighting,
    rings: [[f32; 4]; 4],
    study: Option<crate::Study>,
    end: u32,
    water: [u32; 2],
    needs_water: bool,
    water_bounds: Option<Bounds>,
    instances: u32,
    selection: crate::PlacementSelection,
    posed: [u32; 2],
    guide_indices: u32,
    sun: crate::Sun,
}

#[derive(Clone, Copy)]
pub enum Aperture {
    Star,
    Iris,
    Tracked([f32; 2]),
}

impl Aperture {
    // Keep the same radial boundary in world.slang and hit testing.
    pub fn contains(self, uv: [f32; 2], aspect: f32, progress: f32) -> bool {
        let [cx, cy] = self.center();
        let x = (uv[0] - 0.5 - 0.5 * cx) * aspect;
        let y = 0.5 - uv[1] - 0.5 * cy;
        let mut radius = x.hypot(y) * 2. / aspect.hypot(1.);
        if matches!(self, Self::Star) {
            let sector = std::f32::consts::TAU / 5.;
            let a = x.atan2(y);
            let t = (a - sector * (a / sector).round()).abs();
            radius *=
                0.42 * t.cos() + (1. - 0.42 * (sector / 2.).cos()) / (sector / 2.).sin() * t.sin();
        }
        radius <= self.opening(progress)
    }
    fn center(self) -> [f32; 2] {
        match self {
            Self::Tracked(center) => center,
            _ => [0.; 2],
        }
    }
    fn opening(self, progress: f32) -> f32 {
        match self {
            Self::Star => progress * progress,
            Self::Iris | Self::Tracked(_) => progress,
        }
    }
}

#[derive(Clone, Copy)]
struct Mask {
    shape: Aperture,
    progress: f32,
    incoming: bool,
}

impl Mask {
    fn uniform(self) -> [f32; 4] {
        let [x, y] = self.shape.center();
        let radius = self.shape.opening(self.progress);
        [
            if self.incoming { radius } else { -radius },
            matches!(self.shape, Aperture::Star) as u8 as f32,
            x,
            y,
        ]
    }

    // Enclose all five tips and allow for the two-pixel derivative quad.
    fn bounds(self, w: u32, h: u32, margin: u32) -> [u32; 4] {
        let [cx, cy] = self.shape.center();
        let radius = self.shape.opening(self.progress) * 0.5 * (w as f32).hypot(h as f32)
            / if matches!(self.shape, Aperture::Star) {
                0.42
            } else {
                1.
            };
        let span = |extent: u32, center: f32| {
            let mid = (0.5 + center * 0.5) * extent as f32;
            let pad = (margin + 4) as f32;
            let lo = ((mid - radius - pad).floor().max(0.) as u32) & !31;
            let hi = ((mid + radius + pad).ceil() as u32)
                .next_multiple_of(32)
                .min(extent);
            (lo, hi - lo)
        };
        let (x, width) = span(w, cx);
        let (y, height) = span(h, -cy);
        [x, y, width, height]
    }
}

#[derive(Clone, Copy)]
pub enum Composition {
    Single {
        camera: Camera,
        original: bool,
    },
    Split([Camera; 2]),
    Reveal {
        cameras: [Camera; 2],
        incoming: f32,
        shape: Aperture,
        anchor: Option<crate::ShellAnchor>,
    },
    Handoff {
        cameras: [Camera; 2],
        incoming: f32,
    },
}

impl Composition {
    pub fn reveal_layers(incoming: f32) -> (bool, bool) {
        (incoming < 0.999, incoming > 0.001)
    }

    pub fn handoff_cut(incoming: f32, extent: u32) -> u32 {
        extent - (incoming.clamp(0., 1.) * extent as f32).round() as u32
    }

    pub fn panel_size(mut size: [u32; 2]) -> [u32; 2] {
        let axis = usize::from(size[1] > size[0]);
        size[axis] = size[axis].div_ceil(2);
        size
    }
}

/// Sparse overrides for a view in a composition. Unset fields inherit the scene.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewFinish {
    pub panels: [Option<crate::Panel>; 2],
    pub grading: Option<[f32; 4]>,
}

struct ResolveKey {
    layer_camera: Option<Camera>,
    lighting: Frame,
    station: Option<u32>,
    coverage: [u32; 4],
}

impl ResolveKey {
    fn new(
        mut lighting: Frame,
        station: Option<u32>,
        coverage: [u32; 4],
        layer_camera: Option<Camera>,
    ) -> Self {
        // Stock geometry ignores these develop controls. A host shader can
        // read the entire frame and filter beyond the stock bloom margin.
        if layer_camera.is_none() {
            lighting.grade = [0.; 4];
            lighting.aperture = [0.; 4];
            lighting.crop = [0.; 4];
        }
        Self {
            layer_camera,
            lighting,
            station,
            coverage,
        }
    }

    fn serves(&self, next: &Self) -> bool {
        let [x, y, w, h] = self.coverage;
        let [a, b, u, v] = next.coverage;
        // Velocity-dependent taps can reach beyond the usual bloom margin.
        let covered = self.coverage == next.coverage
            || (next.layer_camera.is_none()
                && next.lighting.motion[1] == 0.
                && x <= a
                && y <= b
                && x + w >= a + u
                && y + h >= b + v);
        covered
            && self.layer_camera == next.layer_camera
            && self.station == next.station
            && bytemuck::bytes_of(&self.lighting) == bytemuck::bytes_of(&next.lighting)
    }
}

// Shared by the primary, alternate shadow, facing and reconstruction passes.
struct Sampling {
    shadow: Sampler,
    linear: Sampler,
    #[cfg(feature = "surface-map")]
    display: TextureView,
}

pub struct Renderer {
    trace_geometry: bool,
    single_device_models: bool,
    meter_only: Option<crate::MeterScope>,
    trace_budget: bool,
    depth: depth::Policy,
    trace_depth: [bool; 2],
    builtins: layer::Builtins,
    lake: Option<lake::Lake>,
    surfels: Option<surfel::Resolver>,
    /// First and second shots, independent of observer submission order.
    pub finishes: [ViewFinish; 2],
    /// Clockwise image rotation in radians by composition slot. Single
    /// views use slot zero. Non-finite values leave the shot unchanged.
    pub roll: [f32; 2],
    /// World clip planes by composition slot, like [`Self::roll`]. None
    /// preserves 0.04–180 m forward and 0.04–infinity reversed. Authored
    /// study and shell cameras keep their own projection.
    pub clip: [Option<crate::ClipRange>; 2],
    livery: crate::Livery,
    grade: crate::Grade,
    /// Stock material lighting, included in each held view's HDR cache key.
    pub light_colors: crate::LightColors,
    medium: crate::MediumProfile,
    pub panels: [Option<crate::Panel>; 2],
    pub grading: Option<[f32; 4]>,
    pub equipment_finish: [f32; 4],
    #[cfg(feature = "pass-timing")]
    pub timing: Option<crate::timing::Timing>,
    lens_upload: Buffer,
    lens_offset: u64,
    prepare_count: u64,
    shadow_passes: u64,
    dynamic_mesh_bytes: u64,
    assembly_upload_bytes: u64,
    assembly_pose_bytes: u64,
    assembly_pool: Option<AssemblyPool>,
    assembly_pool_hits: u64,
    vertex_count: usize,
    topology: Vec<u32>,
    first_lens_pending: bool,
    prepared: Option<Prepared>,
    audience: Option<Views>,
    layer_groups: Option<layer::Groups>,
    axial: Option<axial::Projector>,
    layer_cache: layer::Cache,
    dither: bool,
    host_halo: bool,
    composite: Option<composite::Composite>,
    water_filter: bool,
    receiver_plane_shadows: bool,
    visible_water: bool,
    contour: bool,
    selection: Option<selection::Selection>,
    submitted: [u64; 2],
    control_calls: u32,
    resident: Option<Resident>,
    assemblies: Vec<assemblies::Mounted>,
    strips: Buffer,
    road_vehicles: Buffer,
    #[cfg(feature = "equipment")]
    receivers: Buffer,
    #[cfg(feature = "equipment")]
    contacts: Vec<crate::PanelContacts>,
    #[cfg(feature = "equipment")]
    surface_start: usize,
    #[cfg(feature = "equipment")]
    contact_traffic: crate::ContactTraffic,
    placements: Vec<Vec3>,
    rig_bounds: Option<Bounds>,
    adaptive: Option<adaptive::Adaptive>,
    shadows: shadows::Shadows,
    sampling: Sampling,
    shadow_layouts: Vec<(BindGroupLayout, usize)>,
    resolved_reuses: u64,
    #[cfg(test)]
    force_fresh: bool,
    offsets: Buffer,
    parts: Parts,
    pair: crate::FacingPair,
    extra_pairs: Vec<facing::Capture>,
    pair_ranges: [Vec<(u32, u32, usize)>; 2],
    capture_environment: bool,
    facing: Pass,
    facing_color: TextureView,
    facing_depth: Option<TextureView>,
    shadow: Pass,
    guide: Pass,
    mirror: Pass,
    bed: Pass,
    surface: Pass,
    rigid: Option<Box<Pass>>,
    rigid_active: bool,
    #[cfg(feature = "lakeside-shaders")]
    lake_surface: Pass,
    #[cfg(feature = "opaque-terrain")]
    terrain: Pass,
    #[cfg(feature = "lakeside-shaders")]
    dry: Pass,
    dry_inputs: BindGroup,
    panes: [Pass; 2],
    reflected_panes: [Pass; 2],
    glazing: Buffer,
    pane_count: u32,
    #[cfg(feature = "water")]
    fluid_passes: FluidPasses,
    finish: Pass,
    reveal: Pass,
    sky: Pass,
    study: Pass,
    frame: Buffer,
    vertices: Buffer,
    indices: Buffer,
    map: TextureView,
    views: Views,
    pub study_coverage_alpha: bool,
    display_linear_output: bool,
    device: Device,
    output_format: TextureFormat,
}

struct Views {
    image: Box<OpticalImage>,
    // A second lens needs only its resolved colour. All scratch attachments
    // remain shared, including multisample colour, depth and water targets.
    spare: Option<Box<OpticalImage>>,
    // Layers that resolve alternate between the lit image and this one.
    layered: Option<Box<OpticalImage>>,
    evicted: Option<ResolveKey>,
    water: Option<WaterTargets>,
    axial: Option<axial::Field>,
    retain_samples: SampleInputs,
    ms_depth: TextureView,
    ms_color: Option<TextureView>,
}

struct OpticalImage {
    resolved: Option<ResolveKey>,
    lit: TextureView,
    develop: BindGroup,
    reveal: BindGroup,
}

fn linear_filter(d: &Device) -> Sampler {
    d.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    })
}

fn inputs(d: &Device, pass: &Pass, filter: &Sampler, views: &[&TextureView]) -> BindGroup {
    let mut entries = Vec::with_capacity(views.len() + 1);
    entries.push(BindGroupEntry {
        binding: 0,
        resource: BindingResource::Sampler(filter),
    });
    for (i, view) in views.iter().enumerate() {
        entries.push(BindGroupEntry {
            binding: i as u32 + 1,
            resource: BindingResource::TextureView(view),
        });
    }
    d.create_bind_group(&BindGroupDescriptor {
        label: Some("Prism optics"),
        layout: &pass.pipeline.get_bind_group_layout(1),
        entries: &entries,
    })
}

impl OpticalImage {
    fn new(d: &Device, w: u32, h: u32, finish: &Pass, reveal: &Pass) -> Self {
        let lit = texture(d, w, h, HDR);
        let filter = linear_filter(d);
        Self {
            resolved: None,
            develop: inputs(d, finish, &filter, &[&lit]),
            reveal: inputs(d, reveal, &filter, &[&lit]),
            lit,
        }
    }

    fn serves(&self, key: &ResolveKey) -> bool {
        self.resolved
            .as_ref()
            .is_some_and(|prior| prior.serves(key))
    }
}

impl Views {
    fn invalidate(&mut self) {
        self.image.resolved = None;
        self.evicted = None;
        if let Some(spare) = &mut self.spare {
            spare.resolved = None;
        }
    }

    // Learn demand from A,B,A within one prepared scene. Ordinary A,B splits
    // and one-shot camera changes never allocate a second image. The first
    // return to A redraws it while retaining B for the next consumer.
    fn select(&mut self, key: ResolveKey, allocate: impl FnOnce() -> OpticalImage) -> bool {
        if self.image.serves(&key) {
            return true;
        }
        if self.evicted.as_ref().is_some_and(|old| old.serves(&key)) {
            self.spare = Some(Box::new(allocate()));
            self.evicted = None;
        }
        if let Some(spare) = &mut self.spare {
            std::mem::swap(&mut self.image, spare);
            if self.image.serves(&key) {
                return true;
            }
        } else {
            self.evicted = self.image.resolved.take();
        }
        self.image.resolved = Some(key);
        false
    }

    fn new(d: &Device, w: u32, h: u32, finish: &Pass, reveal: &Pass) -> Self {
        Self {
            image: Box::new(OpticalImage::new(d, w, h, finish, reveal)),
            spare: None,
            layered: None,
            evicted: None,
            water: None,
            axial: None,
            retain_samples: SampleInputs::default(),
            ms_depth: attachment(d, w, h, DEPTH, AA),
            ms_color: (AA > 1).then(|| attachment(d, w, h, HDR, AA)),
        }
    }
}

// Only cleared and discarded attachments may use tile-local storage.
// Shadows and resolved optical images must survive their producing pass.
fn attachment(d: &Device, w: u32, h: u32, format: TextureFormat, samples: u32) -> TextureView {
    target_view(
        d,
        w,
        h,
        format,
        samples,
        TextureUsages::TRANSIENT_ATTACHMENT,
    )
}

fn texture(d: &Device, w: u32, h: u32, format: TextureFormat) -> TextureView {
    target_view(d, w, h, format, 1, TextureUsages::TEXTURE_BINDING)
}

fn target_view(
    d: &Device,
    width: u32,
    height: u32,
    format: TextureFormat,
    sample_count: u32,
    usage: TextureUsages,
) -> TextureView {
    d.create_texture(&TextureDescriptor {
        label: Some("Prism optics"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
    .create_view(&Default::default())
}

fn buffer(d: &Device, size: u64, usage: BufferUsages) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: Some("Prism world"),
        size,
        usage: usage | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl RendererStartup {
    /// Prepare both pipelines on the host's compiler thread. Standard builds
    /// continue to allocate only the full world surface.
    pub fn build_with_rigid_surface(self, device: &Device, format: TextureFormat) -> Renderer {
        Renderer::build_passes(device, format, self, None, true, None)
    }

    pub fn build(self, device: &Device, format: TextureFormat) -> Renderer {
        Renderer::build_with_display(device, format, self, None)
    }

    #[cfg(feature = "surface-map")]
    pub fn build_with_display(
        self,
        device: &Device,
        format: TextureFormat,
        view: TextureView,
    ) -> Renderer {
        Renderer::build_with_display(device, format, self, Some(view))
    }
}

impl Renderer {
    /// Resident indices submitted by the primary lens, [world, reflection].
    pub fn resident_indices(&self) -> [u64; 2] {
        self.submitted
    }

    pub fn primary_control_draws(&self) -> u32 {
        self.control_calls
    }

    /// Enable conservative per-lens planar culling from the next full preparation.
    pub fn set_water_visibility(&mut self, enabled: bool) {
        self.visible_water = enabled;
    }

    pub fn set_budget(&mut self, device: &Device, queue: &Queue, hz: Option<u32>) -> bool {
        self.adaptive = hz.filter(|v| (15..=240).contains(v)).and_then(|hz| {
            adaptive::Adaptive::new(device, queue, hz, self.meter_only, self.trace_budget)
        });
        self.adaptive.is_some()
    }

    /// Reserve time already spent outside this observer group's GPU interval.
    /// Set the total non-overlapping cost after composing and before sealing.
    /// It travels with this sample, defaults to zero on each new group, and
    /// affects resolution only. The GPU reading remains the raw pass interval.
    pub fn set_external_work(&mut self, elapsed: std::time::Duration) {
        if let Some(adaptive) = &mut self.adaptive {
            adaptive.set_external(elapsed);
        }
    }

    /// Start a new timing group for a camera move over retained geometry.
    /// Call just before composing the first lens, after sealing the previous
    /// observers. Fresh preparations start their own group during composition.
    pub fn begin_retained_budget(&mut self, d: &Device, e: &mut CommandEncoder) {
        if !self.first_lens_pending && self.prepared.is_some() {
            if let Some(adaptive) = &mut self.adaptive {
                adaptive.begin_if_sealed(d, e);
            }
        }
    }

    /// Tag this group before sealing. Return the origin of the latest result.
    pub fn tag_budget(&mut self, draw: u64) -> u64 {
        self.adaptive.as_mut().map_or(0, |a| a.tag(draw))
    }

    /// Close the group before any later presentation of the held snapshot.
    /// Otherwise a display-link wait can look like expensive GPU work.
    pub fn finish_observers(&mut self) {
        if let Some(adaptive) = &mut self.adaptive {
            adaptive.seal();
        }
    }

    /// Last accepted GPU interval, its sequence number first and requested
    /// scale in eighths last. Repeated observations may share a sample.
    pub fn budget_reading(&self) -> Option<(u64, f32, u32)> {
        self.adaptive.as_ref()?.reading()
    }

    /// All fresh GPU intervals from the last budget poll, in slot order.
    /// Read once per new snapshot. Use tag_budget to match draw origins.
    pub fn budget_spans(&self) -> &[crate::meter::GpuSpan] {
        self.adaptive.as_ref().map_or(&[], |a| a.completed())
    }

    /// Diagnostics only. Valid GPU spans too old for feedback on the last
    /// budget poll, paired with their host age. Never used to set scale.
    pub fn expired_budget_spans(&self) -> &[(crate::meter::GpuSpan, std::time::Duration)] {
        self.adaptive.as_ref().map_or(&[], |a| a.expired())
    }

    /// Stock submerged materials and host layers share this optical profile.
    /// Changes may affect a resolve even when attenuation stays constant.
    pub fn set_medium(&mut self, medium: crate::MediumProfile) {
        if self.medium != medium {
            self.medium = medium;
            self.invalidate_resolves();
        }
    }

    fn invalidate_resolves(&mut self) {
        self.views.invalidate();
        if let Some(other) = &mut self.audience {
            other.invalidate();
        }
    }

    /// Full scene renders saved by reusing an existing HDR attachment.
    pub fn resolved_reuses(&self) -> u64 {
        self.resolved_reuses
    }

    /// Prepare independent waveform banks while the scene is still offscreen.
    pub fn warm_rails(&mut self, d: &Device, course: crate::Course) {
        self.builtins.rails.warm(d, course);
    }

    pub fn matter(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        course: crate::Course,
        offset: f32,
        banks: [Option<(&crate::Matter, f32, f32)>; 2],
    ) -> bool {
        self.invalidate_resolves();
        self.shadows.invalidate();
        self.builtins.rails.update(d, q, e, course, offset, banks)
    }
    /// Compile reconstruction on the existing pipeline worker when a scene
    /// expects discs. Visibility buffers still wait for a real lens and extent.
    pub fn warm_discs(&mut self, d: &Device) {
        if self.surfels.is_none() {
            let lights = bindings(
                &self.frame,
                &self.map,
                &self.sampling,
                &self.facing_color,
                &self.strips,
                &self.road_vehicles,
                #[cfg(feature = "equipment")]
                &self.receivers,
            );
            self.surfels = Some(surfel::Resolver::new(
                d,
                &lights,
                self.depth != depth::Policy::Forward,
            ));
        }
    }

    pub fn new(device: &Device, format: TextureFormat) -> Self {
        Self::with_options(device, format, RendererOptions::default())
    }

    pub fn with_options(device: &Device, format: TextureFormat, options: RendererOptions) -> Self {
        RendererStartup {
            options,
            ..Default::default()
        }
        .build(device, format)
    }

    /// Bind a filterable 2D colour texture to all display vertices. The host owns
    /// content, upload ordering and clearing on revocation. Retain the same view
    /// and call [Self::display_changed] after writing or clearing it.
    #[cfg(feature = "surface-map")]
    pub fn with_display(device: &Device, format: TextureFormat, view: TextureView) -> Self {
        Self::with_display_options(device, format, view, RendererOptions::default())
    }
    #[cfg(feature = "surface-map")]
    pub fn with_display_options(
        device: &Device,
        format: TextureFormat,
        view: TextureView,
        options: RendererOptions,
    ) -> Self {
        RendererStartup {
            options,
            ..Default::default()
        }
        .build_with_display(device, format, view)
    }

    /// Use for display-referred linear colours, such as UI atlases.
    /// This bypasses film tonemapping for the entire view and atmospheric
    /// tint on directly visible display surfaces. A final custom
    /// resolve still declares its own output colour space.
    pub fn set_display_linear_output(&mut self, enabled: bool) {
        if self.display_linear_output != enabled {
            self.display_linear_output = enabled;
            self.invalidate_resolves();
        }
    }

    /// Call once after a surface upload (including revocation), before the
    /// next observer draws. Appearance changes invalidate held HDR images
    /// across all views. Geometry and shadow depth remain valid.
    #[cfg(feature = "surface-map")]
    pub fn display_changed(&mut self) {
        self.invalidate_resolves();
    }

    /// Replace a filterable 2D colour surface between frames, for example
    /// after resize. Keeps pipelines and geometry resident. Call display_changed
    /// instead for new content in the same view.
    #[cfg(feature = "surface-map")]
    pub fn replace_display(&mut self, device: &Device, view: TextureView) {
        self.sampling.display = view;
        self.refresh_sampling(device);
        self.display_changed();
    }

    fn build_with_display(
        device: &Device,
        format: TextureFormat,
        startup: RendererStartup,
        display: Option<TextureView>,
    ) -> Self {
        Self::build_passes(device, format, startup, display, false, None)
    }

    fn build_passes(
        device: &Device,
        format: TextureFormat,
        startup: RendererStartup,
        display: Option<TextureView>,
        rigid: bool,
        shared: Option<&pipeline::Programs>,
    ) -> Self {
        let options = startup.options;
        let depth = options.depth;
        let start = startup.trace.then(std::time::Instant::now);
        let module = shared.is_none().then(|| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some("Prism world"),
                source: ShaderSource::Wgsl(world_shader!("").into()),
            })
        });
        #[cfg(feature = "water")]
        let spray_module = shared.is_none().then(|| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some("Prism fluid effects"),
                source: ShaderSource::Wgsl(include_str!("spray.wgsl").into()),
            })
        });
        let guide_module = shared.is_none().then(|| {
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some("Prism tutorial"),
                source: ShaderSource::Wgsl(include_str!("guide.wgsl").into()),
            })
        });
        if let Some(start) = start {
            pipeline::trace(format!(
                "Prism shader modules_us={}\n",
                start.elapsed().as_micros()
            ));
        }
        let frame = buffer(
            device,
            size_of::<Frame>() as u64,
            BufferUsages::UNIFORM | BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        );
        let side = options
            .shadow_size
            .unwrap_or(MAP)
            .clamp(1, device.limits().max_texture_dimension_2d);
        let map = texture(device, side, side, DEPTH);
        let sampler = device.create_sampler(&SamplerDescriptor {
            compare: Some(CompareFunction::LessEqual),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        // A valid sampled placeholder keeps the bare host free of atlas attachments.
        let facing_color = texture(device, 1, 1, HDR);
        #[cfg(not(feature = "surface-map"))]
        let _ = display;
        #[cfg(feature = "surface-map")]
        let display = display.unwrap_or_else(|| facing_color.clone());
        let facing_filter = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        #[cfg(feature = "equipment")]
        let receivers = buffer(
            device,
            size_of::<crate::PanelContacts>() as u64,
            BufferUsages::STORAGE,
        );
        let strips = buffer(
            device,
            8 * size_of::<crate::StripLight>() as u64,
            BufferUsages::STORAGE,
        );
        let road_vehicles = buffer(
            device,
            2 * size_of::<crate::RoadVehicle>() as u64,
            BufferUsages::STORAGE,
        );
        let sampling = Sampling {
            shadow: sampler,
            linear: facing_filter,
            #[cfg(feature = "surface-map")]
            display,
        };
        let bindings = bindings(
            &frame,
            &map,
            &sampling,
            &facing_color,
            &strips,
            &road_vehicles,
            #[cfg(feature = "equipment")]
            &receivers,
        );
        let mut shadow_layouts = Vec::new();
        let mut factory = pipeline::Factory {
            shadow_layouts: &mut shadow_layouts,
            device,
            shared,
            world: module.as_ref(),
            world_source: world_shader!(""),
            guide: guide_module.as_ref(),
            guide_source: include_str!("guide.wgsl"),
            #[cfg(feature = "water")]
            spray: spray_module.as_ref(),
            #[cfg(feature = "water")]
            spray_source: include_str!("spray.wgsl"),
            depth,
            defer: options.defer_effects,
            trace: startup.trace,
        };
        let surface_pass = |f: &mut pipeline::Factory<'_>| {
            f.make("projectWorld", Some("shade"), true, &bindings, AA, HDR)
        };
        let outputs = |f: &mut pipeline::Factory<'_>| {
            let (reveal, finish) = if options.cel {
                ("revealCel", "finishCel")
            } else {
                ("reveal", "finish")
            };
            let screen = [reveal, finish]
                .map(|fs| f.make("screen", Some(fs), false, &bindings[..1], 1, format));
            let shadow = f.make("sunlight", None, true, &bindings[..1], 1, HDR);
            (screen, shadow)
        };
        let serial = |f: &mut pipeline::Factory<'_>| (surface_pass(f), outputs(f));
        #[cfg(target_arch = "wasm32")]
        let initial = serial(&mut factory);
        #[cfg(not(target_arch = "wasm32"))]
        let initial = if startup.parallel {
            std::thread::scope(|scope| {
                let worker = std::thread::Builder::new()
                    .name("prism-output".into())
                    .spawn_scoped(scope, move || {
                        // All output passes bind only the frame. No shadow-map
                        // rebinding slots may escape this temporary factory.
                        let mut slots = Vec::new();
                        let result = outputs(&mut pipeline::Factory {
                            shadow_layouts: &mut slots,
                            ..factory
                        });
                        assert!(slots.is_empty());
                        result
                    });
                let surface = surface_pass(&mut factory);
                let passes = match worker {
                    Ok(handle) => handle.join().unwrap(),
                    Err(_) => outputs(&mut factory),
                };
                (surface, passes)
            })
        } else {
            serial(&mut factory)
        };
        let (surface, ([reveal, finish], shadow)) = initial;
        let rigid = rigid.then(|| {
            let module = shared.is_none().then(|| {
                device.create_shader_module(ShaderModuleDescriptor {
                    label: Some("Prism rigid surface"),
                    source: ShaderSource::Wgsl(include_str!("rigid.wgsl").into()),
                })
            });
            let mut variant = pipeline::Factory {
                world: module.as_ref(),
                world_source: include_str!("rigid.wgsl"),
                shadow_layouts: &mut *factory.shadow_layouts,
                ..factory
            };
            Box::new(variant.make(
                "projectRigid",
                Some("shadeRigid"),
                true,
                &bindings[..3],
                AA,
                HDR,
            ))
        });
        Self {
            #[cfg(feature = "pass-timing")]
            timing: None,
            finishes: Default::default(),
            roll: [0.; 2],
            clip: [None; 2],
            livery: options.livery,
            grade: options.grade,
            light_colors: options.light_colors,
            medium: Default::default(),
            panels: [None; 2],
            grading: None,
            equipment_finish: [0.; 4],
            // One primary and four observers, each potentially split into two lenses.
            lens_upload: buffer(
                device,
                9 * size_of::<Frame>() as u64,
                BufferUsages::COPY_SRC,
            ),
            lens_offset: 0,
            prepare_count: 0,
            shadow_passes: 0,
            dynamic_mesh_bytes: 0,
            assembly_upload_bytes: 0,
            assembly_pose_bytes: 0,
            assembly_pool: None,
            assembly_pool_hits: 0,
            builtins: Default::default(),
            lake: None,
            surfels: None,
            vertex_count: 0,
            topology: Vec::new(),
            trace_geometry: options.trace_geometry,
            single_device_models: options.single_device_models,
            meter_only: options.meter_only,
            trace_budget: options.trace_budget,
            depth,
            trace_depth: [options.trace_depth; 2],
            first_lens_pending: false,
            prepared: None,
            audience: None,
            layer_groups: None,
            axial: None,
            layer_cache: layer::Cache::default(),
            dither: options.dither,
            host_halo: options.host_halo,
            views: Views::new(device, 1, 1, &finish, &reveal),
            dry_inputs: WaterTargets::dry(device, &surface),
            guide: factory.make("projectWorld", Some("guide"), true, &bindings[..1], AA, HDR),
            facing: factory.make(
                "projectFacing",
                Some("captureFacing"),
                true,
                &bindings[..5 + cfg!(feature = "equipment") as usize],
                1,
                HDR,
            ),
            shadow,
            mirror: factory.make("projectMirror", Some("mirrored"), true, &bindings, 1, HDR),
            bed: factory.make("projectSolid", Some("submerged"), true, &bindings, 1, HDR),
            surface,
            rigid,
            rigid_active: false,
            #[cfg(feature = "lakeside-shaders")]
            dry: factory.make("projectWorld", Some("shadeDry"), true, &bindings, AA, HDR),
            #[cfg(feature = "lakeside-shaders")]
            lake_surface: factory.make("projectWorld", Some("shadeLake"), true, &bindings[..3], AA, HDR),
            #[cfg(feature = "opaque-terrain")]
            // Mineral surfaces never sample the vehicle reflection atlas.
            terrain: factory.make("projectWorld", Some("shadeTerrain"), true, &bindings[..5 + cfg!(feature = "equipment") as usize], AA, HDR),
            panes: ["innerPane", "outerPane"]
                .map(|name| factory.make("projectWorld", Some(name), true, &bindings, AA, HDR)),
            reflected_panes: ["innerReflection", "outerReflection"]
                .map(|name| factory.make("projectMirror", Some(name), true, &bindings, 1, HDR)),
            glazing: buffer(device, 4, BufferUsages::INDEX),
            pane_count: 0,
            #[cfg(feature = "water")]
            fluid_passes: FluidPasses {
                sheets: buffer(device, 4, BufferUsages::VERTEX),
                sheet_count: 0,
                sheet_passes: [
                    factory.make(
                        "sheetView",
                        Some("scatterSheet"),
                        true,
                        &bindings[..5],
                        AA,
                        HDR,
                    ),
                    factory.make(
                        "sheetMirror",
                        Some("scatterSheet"),
                        true,
                        &bindings[..5],
                        1,
                        HDR,
                    ),
                ],
                spray: buffer(device, 4, BufferUsages::VERTEX),
                spray_count: 0,
                mist: [
                    factory.make(
                        "sprayView",
                        Some("scatterSpray"),
                        true,
                        &bindings[..5],
                        AA,
                        HDR,
                    ),
                    factory.make(
                        "sprayMirror",
                        Some("scatterSpray"),
                        true,
                        &bindings[..5],
                        1,
                        HDR,
                    ),
                ],
            },
            finish,
            reveal,
            study: factory.make("screen", Some("study"), false, &bindings[..1], AA, HDR),
            sky: factory.make("screen", Some("sky"), false, &bindings[..3], AA, HDR),
            frame,
            map,
            composite: None,
            contour: options.contour,
            water_filter: options.water_filter,
            receiver_plane_shadows: options.receiver_plane_shadows,
            visible_water: false,
            selection: None,
            submitted: [0; 2],
            control_calls: 0,
            resident: None,
            assemblies: Vec::new(),
            strips: strips.clone(),
            road_vehicles: road_vehicles.clone(),
            #[cfg(feature = "equipment")]
            receivers: receivers.clone(),
            #[cfg(feature = "equipment")]
            contacts: Vec::new(),
            #[cfg(feature = "equipment")]
            surface_start: 0,
            #[cfg(feature = "equipment")]
            contact_traffic: crate::ContactTraffic::default(),
            placements: Vec::new(),
            rig_bounds: None,
            adaptive: None,
            shadows: Default::default(),
            sampling,
            shadow_layouts,
            resolved_reuses: 0,
            #[cfg(test)]
            force_fresh: false,
            // Instance zero is the world origin. wgpu initializes it to zero.
            offsets: buffer(device, parts::STRIDE, BufferUsages::VERTEX),
            parts: Parts::default(),
            pair: Default::default(),
            extra_pairs: Vec::new(),
            pair_ranges: Default::default(),
            capture_environment: false,
            facing_color,
            facing_depth: None,
            vertices: buffer(
                device,
                4,
                if cfg!(feature = "compute-vertices") {
                    BufferUsages::VERTEX | BufferUsages::STORAGE
                } else {
                    BufferUsages::VERTEX
                },
            ),
            indices: buffer(device, 4, BufferUsages::INDEX),
            study_coverage_alpha: false,
            display_linear_output: false,
            device: device.clone(),
            output_format: format,
        }
    }

    /// Submit this encoder before drawing another camera with the same renderer.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        w: u32,
        h: u32,
        mesh: &Mesh,
        camera: Camera,
        lighting: crate::Sun,
    ) {
        self.draw_with_lens(d, q, e, target, w, h, mesh, camera, lighting, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_with_lens(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        w: u32,
        h: u32,
        mesh: &Mesh,
        camera: Camera,
        lighting: crate::Sun,
        original: bool,
    ) {
        self.compose(
            d,
            q,
            e,
            target,
            [w, h],
            Some((mesh, lighting)),
            Composition::Single { camera, original },
        );
    }

    /// Encode one update and any number of observers in order. Submit before
    /// the next update or a different GPU rail aim. Observers reuse attachments
    /// after developing each lens into the caller's target.
    #[allow(clippy::too_many_arguments)]
    pub fn compose(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        update: Option<(&Mesh, crate::Sun)>,
        layout: Composition,
    ) -> bool {
        self.compose_for(d, q, e, target, size, update, layout, ViewRole::Primary)
    }

    /// Role follows the destination even when a monitor draws first or
    /// the main view redraws a previously prepared snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn compose_for(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        update: Option<(&Mesh, crate::Sun)>,
        layout: Composition,
        role: ViewRole,
    ) -> bool {
        self.compose_layered(d, q, e, target, size, update, layout, role, &mut [])
    }

    /// [Self::compose_for] with host passes inside every lens. The host owns
    /// the layers and their state. Reuse requires [Layer::generation] from
    /// every layer, in the same order, on a matching held lens.
    #[allow(clippy::too_many_arguments)]
    pub fn compose_layered(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        update: Option<(&Mesh, crate::Sun)>,
        layout: Composition,
        role: ViewRole,
        layers: &mut [&mut dyn Layer],
    ) -> bool {
        if size.contains(&0) {
            return false;
        }
        if let Some((mesh, sun)) = update {
            self.prepare(d, q, e, mesh, sun);
        }
        let Some(frame) = self.prepared else {
            return false;
        };
        let secondary = !std::mem::take(&mut self.first_lens_pending);
        if !secondary {
            self.submitted = [0; 2];
            self.control_calls = 0;
            if let Some(adaptive) = &mut self.adaptive {
                adaptive.begin(d, e);
            }
            let mut commands = LayerEncoder {
                encoder: e,
                opening: self.adaptive.as_mut(),
                #[cfg(feature = "pass-timing")]
                secondary: false,
                #[cfg(feature = "pass-timing")]
                timing: self.timing.as_mut(),
            };
            for layer in self.builtins.active() {
                layer.snapshot(q, &mut commands);
            }
            for layer in layers.iter_mut() {
                layer.snapshot(q, &mut commands);
            }
        } else if let Some(adaptive) = &mut self.adaptive {
            adaptive.begin_held(d, e);
        }
        match layout {
            Composition::Single { camera, original } => self.encode(
                d, q, e, target, size, frame, camera, original, 0, role, secondary, None, None,
                None, layers,
            ),
            Composition::Reveal {
                cameras,
                incoming,
                shape,
                anchor,
            } => {
                let (outgoing, arriving) = Composition::reveal_layers(incoming);
                if outgoing {
                    self.encode(
                        d,
                        q,
                        e,
                        target,
                        size,
                        frame,
                        cameras[0],
                        false,
                        0,
                        role,
                        secondary,
                        None,
                        arriving.then_some(Mask {
                            shape,
                            progress: incoming,
                            incoming: false,
                        }),
                        None,
                        layers,
                    );
                }
                if arriving {
                    self.encode(
                        d,
                        q,
                        e,
                        target,
                        size,
                        frame,
                        cameras[1],
                        false,
                        1,
                        role,
                        secondary,
                        None,
                        outgoing.then_some(Mask {
                            shape,
                            progress: incoming,
                            incoming: true,
                        }),
                        anchor,
                        layers,
                    );
                }
            }
            Composition::Split(cameras) | Composition::Handoff { cameras, .. } => {
                let axis = usize::from(size[1] > size[0]);
                let (panel, cut) = match layout {
                    Composition::Handoff { incoming, .. } => {
                        let extent = size[axis];
                        (size, Composition::handoff_cut(incoming, extent))
                    }
                    _ => (Composition::panel_size(size), size[axis].div_ceil(2)),
                };
                for (i, camera) in cameras.into_iter().enumerate() {
                    let mut origin = [0; 2];
                    let mut span = size;
                    origin[axis] = if i == 0 { 0 } else { cut };
                    span[axis] = if i == 0 { cut } else { size[axis] - cut };
                    if span[axis] == 0 {
                        continue;
                    }
                    self.encode(
                        d,
                        q,
                        e,
                        target,
                        panel,
                        frame,
                        camera,
                        false,
                        i,
                        role,
                        secondary,
                        Some((origin, span)),
                        None,
                        None,
                        layers,
                    );
                }
            }
        }
        if let Some(adaptive) = &mut self.adaptive {
            adaptive.finish_view();
        }
        true
    }

    pub fn prepare_count(&self) -> u64 {
        self.prepare_count
    }

    /// Number of sun maps encoded, including alternate stations.
    pub fn shadow_passes(&self) -> u64 {
        self.shadow_passes
    }

    #[cfg(feature = "equipment")]
    pub fn contact_traffic(&self) -> crate::ContactTraffic {
        self.contact_traffic
    }

    /// Cumulative dynamic vertex, index, glazing, sheet and spray uploads.
    pub fn dynamic_mesh_bytes(&self) -> u64 {
        self.dynamic_mesh_bytes
    }

    /// Prepare a snapshot without choosing a camera. Submit before preparing another.
    pub fn prepare(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        mesh: &Mesh,
        lighting: crate::Sun,
    ) {
        self.prepare_with_shadow(d, q, e, mesh, lighting, None);
    }

    /// One light volume applies to all observers of this snapshot.
    pub fn prepare_with_shadow(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        mesh: &Mesh,
        lighting: crate::Sun,
        shadow: Option<ShadowVolume>,
    ) {
        self.lens_offset = 0;
        self.rigid_active = false;
        self.prepare_count += 1;
        self.vertex_count = mesh.geometry.vertices.len();
        // A moving disc set takes precedence. Only immutable world-space
        // samples can be shared directly with the per-lens resolver.
        let bank = mesh.assemblies.iter().enumerate().find(|(_, a)| {
            let set = &a.source.discs;
            !set.samples.is_empty()
                && mesh.discs.samples.is_empty()
                && lighting.bend.is_straight()
                && a.translation == Vec3::ZERO
                && a.palette.is_empty()
                && !set.proxy.is_empty()
                && set.proxy.end as usize <= a.source.geometry.indices.len()
        });
        if bank.is_some() || !mesh.discs.samples.is_empty() {
            self.warm_discs(d);
        }
        if let Some(s) = &mut self.surfels {
            s.prepare(d, q, mesh, bank);
        }
        self.builtins.prepare(d, q, mesh);
        if let Some(state) = &mesh.environment.lake {
            if self
                .lake
                .as_ref()
                .is_none_or(|l| !std::ptr::eq(l.source, state.grid))
            {
                self.lake = Some(lake::Lake::new(d, state.grid));
            }
            self.lake.as_ref().unwrap().prepare(
                q,
                e,
                state,
                mesh.environment.shallow.map_or(0., |s| s.level),
            );
        } else {
            self.lake = None;
        }
        // Water changes vertex positions each tick but usually keeps its triangles.
        // Compare exact indices and keep the shadow bounded even for large imports.
        let index_offset = topology::dirty_start(
            &mut self.topology,
            &mesh.geometry.indices,
            self.indices.size(),
        );
        let indices = &mesh.geometry.indices[index_offset..];
        let index_offset = (index_offset * size_of::<u32>()) as u64;
        for (buf, data, offset) in [
            (
                &mut self.vertices,
                bytemuck::cast_slice::<_, u8>(&mesh.geometry.vertices),
                0,
            ),
            (
                &mut self.indices,
                bytemuck::cast_slice(indices),
                index_offset,
            ),
            (
                &mut self.glazing,
                bytemuck::cast_slice(&mesh.geometry.glazing),
                0,
            ),
            #[cfg(feature = "water")]
            (
                &mut self.fluid_passes.sheets,
                bytemuck::cast_slice(&mesh.sheets),
                0,
            ),
            #[cfg(feature = "water")]
            (
                &mut self.fluid_passes.spray,
                bytemuck::cast_slice(&mesh.spray),
                0,
            ),
        ] {
            let len = data.len() as u64;
            if len > buf.size() {
                *buf = buffer(d, len.next_power_of_two(), buf.usage());
            }
            if len != 0 {
                self.dynamic_mesh_bytes += len;
                q.write_buffer(buf, offset, data);
            }
        }
        self.pane_count = mesh.geometry.glazing.len() as u32;
        #[cfg(feature = "water")]
        {
            self.fluid_passes.sheet_count = mesh.sheets.len() as u32;
            self.fluid_passes.spray_count = mesh.spray.len() as u32;
        }
        self.parts
            .prepare(d, q, mesh, &mut self.offsets, lighting.bend);
        self.pair = mesh.pairs.first().copied().unwrap_or_default();
        self.capture_environment = !mesh.pairs.is_empty();
        self.placements.clear();
        self.rig_bounds = None;
        if let Some(source) = &mesh.batch.source {
            if self
                .resident
                .as_ref()
                .is_none_or(|r| !std::sync::Arc::ptr_eq(source, &r.geometry.source))
            {
                self.resident = Some(Resident::new(
                    d,
                    std::sync::Arc::new(StaticGeometry::upload(d, source)),
                    self.trace_geometry,
                    self.single_device_models,
                ));
                self.selection = source
                    .articulation
                    .as_deref()
                    .map(selection::Selection::new);
            }
            self.placements
                .extend(mesh.batch.placements.iter().copied().map(Vec3::from));
            let rig = self.resident.as_ref().unwrap();
            let mut bounds = rig.geometry.bounds;
            if let Some(controls) = &rig.controls {
                bounds = controls.prepare_selection(
                    q,
                    e,
                    &mesh.palette,
                    bounds,
                    self.selection.as_mut(),
                );
            }
            if mesh.batch.posed.is_empty() || !mesh.batch.posed_vertices.is_empty() {
                self.rig_bounds = Some(
                    bounds.include(&mesh.geometry.vertices[mesh.batch.posed_vertices.clone()]),
                );
            }
        }
        self.prepare_assemblies(d, q, e, mesh);
        self.prepare_lighting(d, q, mesh);
        self.prepare_pairs(d, q, mesh);
        let needs_water = self.needs_water(mesh);
        let frame = Prepared {
            shadow,
            plane: WaterPlane::from_mesh(mesh),
            scene_lighting: SceneLighting {
                strips: mesh.lights.len() as u32,
                fill: u32::from(mesh.lights.iter().any(|l| l.radiance[3] > 0.)),
                vehicles: mesh.road_vehicles.len() as u32,
                sky: mesh.environment.sky as u32,
            },
            rings: mesh.environment.rings,
            study: mesh.study,
            end: mesh.geometry.indices.len() as u32,
            water: [mesh.water_indices.start, mesh.water_indices.end],
            needs_water,
            water_bounds: if self.visible_water && needs_water {
                plan::water_bounds(mesh, lighting.bend)
            } else {
                None
            },
            instances: mesh.batch.placements.len() as u32,
            selection: mesh.batch.selection,
            posed: [mesh.batch.posed.start, mesh.batch.posed.end],
            guide_indices: mesh.batch.guide_indices,
            sun: lighting,
        };
        self.invalidate_resolves();
        self.shadows.invalidate();
        self.prepared = Some(frame);
        self.first_lens_pending = true;
    }

    /// Replace visible rigid models without touching the prepared shadow
    /// or facing atlas. Keep poses, material classes and conservative bounds.
    pub fn select_rigid_detail(&mut self, d: &Device, mesh: &Mesh) {
        assert!(
            self.prepared.is_some(),
            "prepare before changing rigid detail"
        );
        self.parts.select_detail(d, mesh);
        self.invalidate_resolves();
    }

    /// Encode in-place deformation before any lens is submitted. Use the same
    /// command encoder for the compute pass and subsequent draws. Rebuild any
    /// cached binding after a new preparation can resize the vertex buffer.
    /// Fixed topology, material classes and conservative shadow bounds only.
    #[cfg(feature = "compute-vertices")]
    pub fn deform_prepared(&mut self, seconds: f32, encode: impl FnOnce(&Buffer)) {
        self.rigid_active = false;
        let frame = self.prepared.as_mut().expect("prepare before deformation");
        assert!(
            seconds.is_finite()
                && frame.instances == 0
                && self.assemblies.is_empty()
                && frame.study.is_none()
                && self.parts.empty()
        );
        encode(&self.vertices);
        frame.water_bounds = None;
        frame.sun.time = seconds;
        self.invalidate_resolves();
        self.shadows.invalidate();
        self.lens_offset = 0;
        self.first_lens_pending = true;
    }

    fn accepts_vertices(&self) -> bool {
        let Some(frame) = self.prepared else {
            return false;
        };
        frame.instances == 0
            && self.lake.is_none()
            && self.assemblies.is_empty()
            && frame.study.is_none()
            && self.parts.empty()
            && self.pair.lateral[3] == 0.
    }

    /// Advance a fixed-layout mesh with unchanged topology and light. Submit
    /// the preceding tick first. Changes to bounds or poses require prepare.
    pub fn refresh_vertices(&mut self, q: &Queue, first: usize, changed: &[crate::Vertex]) -> bool {
        if !self.accepts_vertices()
            || first > self.vertex_count
            || changed.len() > self.vertex_count - first
        {
            return false;
        }
        self.write_vertices(q, first, changed);
        true
    }

    fn write_vertices(&mut self, q: &Queue, first: usize, changed: &[crate::Vertex]) {
        if !changed.is_empty() {
            self.rigid_active = false;
            self.prepared.as_mut().unwrap().water_bounds = None;
            // A partial update can introduce water. Only a full preparation
            // can establish that the remaining vertices are dry again.
            if !self.prepared.as_ref().unwrap().needs_water
                && changed.iter().any(plan::water_vertex)
            {
                self.prepared.as_mut().unwrap().needs_water = true;
            }
            let data = bytemuck::cast_slice(changed);
            let offset = first * size_of::<crate::Vertex>();
            q.write_buffer(&self.vertices, offset as u64, data);
            self.dynamic_mesh_bytes += data.len() as u64;
            self.invalidate_resolves();
            self.shadows.invalidate();
        }
        self.lens_offset = 0;
        self.first_lens_pending = true;
    }

    /// End a mixed-size group keeping the named internal size, even if it
    /// was drawn second. If no slot matches, keep the first until resize.
    /// Call after submission. Effect owners should retain the same extent.
    pub fn retain_observer(&mut self, extent: [u32; 2]) {
        if let Some(other) = self.audience.as_mut() {
            let image = other.image.lit.texture();
            if [image.width(), image.height()] == extent {
                std::mem::swap(&mut self.views, other);
            }
        }
        self.release_audience();
    }

    /// Release alternate World targets, keeping the first size. For
    /// changing draw order use [Self::retain_observer] with the survivor.
    pub fn release_audience(&mut self) {
        self.shadows.release();
        // Each facing pair also binds the alternate sun map.
        for capture in &mut self.extra_pairs {
            capture.alternate.clear();
        }
        self.views.spare = None;
        self.views.layered = None;
        self.views.evicted = None;
        self.audience = None;
    }

    /// Requires a prepared snapshot. Observers share its geometry,
    /// lighting and camera-independent shadow pass.
    #[allow(clippy::too_many_arguments)]
    pub fn redraw(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        camera: Camera,
        original: bool,
    ) -> bool {
        self.compose(
            d,
            q,
            e,
            target,
            size,
            None,
            Composition::Single { camera, original },
        )
    }

    /// Redraw a stock primary camera at output resolution after motion stops.
    /// For an observer or host passes use [Self::redraw_native_layered].
    #[allow(clippy::too_many_arguments)]
    pub fn redraw_native(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        camera: Camera,
        original: bool,
    ) -> bool {
        self.redraw_native_layered(
            d,
            q,
            e,
            target,
            size,
            Composition::Single { camera, original },
            ViewRole::Primary,
            &mut [],
        )
    }

    /// Present a held composition at native resolution without updating the
    /// interactive budget. Pass the same destination role and layer stack as
    /// [Self::compose_layered]. The first lens must already have drawn the snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn redraw_native_layered(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        layout: Composition,
        role: ViewRole,
        layers: &mut [&mut dyn Layer],
    ) -> bool {
        if self.first_lens_pending {
            return false;
        }
        let budget = self.adaptive.take();
        let drawn = self.compose_layered(d, q, e, target, size, None, layout, role, layers);
        self.adaptive = budget;
        drawn
    }

    #[allow(clippy::too_many_arguments)]
    fn encode(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        [w, h]: [u32; 2],
        frame: Prepared,
        camera: Camera,
        original: bool,
        slot: usize,
        role: ViewRole,
        secondary: bool,
        viewport: Option<([u32; 2], [u32; 2])>,
        aperture: Option<Mask>,
        anchor: Option<crate::ShellAnchor>,
        layers: &mut [&mut dyn Layer],
    ) {
        // Keep the projection fixed as the seam travels. Read a centred
        // pixel-aligned window from the existing lens, including for odd sizes.
        let [sw, sh] = viewport.map_or([w, h], |(_, span)| span);
        let crop = [
            sw as f32 / w as f32,
            sh as f32 / h as f32,
            ((w - sw) / 2) as f32 / w as f32,
            ((h - sh) / 2) as f32 / h as f32,
        ];
        let continuation = aperture.is_some_and(|m| m.incoming)
            || viewport.is_some_and(|(origin, _)| origin != [0, 0]);
        let Prepared {
            shadow,
            plane,
            scene_lighting,
            rings,
            study,
            end,
            water,
            needs_water,
            water_bounds,
            instances,
            selection,
            posed,
            guide_indices,
            sun: lighting,
        } = frame;
        let station = selection.select(&self.placements, camera.target);
        if self.layer_cache.update(layers) {
            self.invalidate_resolves();
            self.shadows.invalidate();
        }
        let cacheable = study.is_none() && anchor.is_none() && self.layer_cache.cacheable();
        #[cfg(test)]
        let cacheable = cacheable && !self.force_fresh;
        let output = [w, h];
        let aspect = w as f32 / h as f32;
        // Preserve split-panel pixel crops and study registration. The final
        // develop pass samples the internal image into the full output.
        let [w, h] = self
            .adaptive
            .as_ref()
            .filter(|_| viewport.is_none() && study.is_none())
            .map_or(output, |a| a.extent(output));
        let [sw, sh] = if viewport.is_none() { [w, h] } else { [sw, sh] };
        let matches = |v: &Views| {
            let size = v.image.lit.texture().size();
            (size.width, size.height) == (w, h)
        };
        // Camera order can change each tick. Keep both scratch sizes warm
        // until one is replaced or the host releases the second output.
        if !secondary && !matches(&self.views) {
            if let Some(other) = self.audience.as_mut().filter(|other| matches(other)) {
                std::mem::swap(&mut self.views, other);
            } else {
                self.views = Views::new(d, w, h, &self.finish, &self.reveal);
            }
        }
        let original = original && study.is_some();
        let reverse = self.depth.reversed(role) && study.is_none() && anchor.is_none();
        if study.is_none()
            && anchor.is_none()
            && std::mem::take(&mut self.trace_depth[role as usize])
        {
            eprintln!("Prism lens {role:?} {w}x{h} reversed={reverse} secondary={secondary}");
        }
        let roll = self.roll[slot];
        let view = match (study, anchor, self.clip[slot]) {
            (None, None, Some(range)) => range.matrix(camera, aspect, roll, reverse),
            (Some(study), _, _) if original => {
                crate::roll_projection(study.projection(camera, aspect), aspect, roll)
            }
            _ if reverse => crate::roll_projection(depth::projection(camera, aspect), aspect, roll),
            _ => camera.matrix_with_roll(aspect, roll),
        };
        // Unknown contributors and GPU-controlled camera transforms keep
        // the complete capture plan. The full clip includes any cropped lens.
        let needs_water = needs_water
            && (anchor.is_some()
                || !view.is_finite()
                || water_bounds.is_none_or(|bounds| {
                    bounds.visible(Vec3::ZERO, Some(view), WaterPass::Direct)
                })
                || self.builtins.active().any(|l| l.may_sample_water())
                || layers.iter().any(|l| l.may_sample_water()));
        let finish = self.finishes[slot];
        let sun = lighting.direction;
        let center = if lighting.shaft[3] > 0. {
            Vec3::from_slice(&lighting.shaft)
        } else {
            Vec3::new(0., 2., 13.)
        };
        let shadow_size = self.map.texture().width();
        let light = shadow.map_or_else(
            || stock_shadow(center, sun),
            |volume| volume.matrix(sun, shadow_size),
        );
        let [a, b] = self.livery.panels();
        let panels = [
            finish.panels[0].or(self.panels[0]).or(a),
            finish.panels[1].or(self.panels[1]).or(b),
        ];
        // Queue writes precede all encoded work. Only the first lens can
        // write directly. Later lenses switch uniforms on the GPU timeline.
        let staged = secondary || continuation;
        let bytes = size_of::<Frame>() as u64;
        if staged && self.lens_offset == self.lens_upload.size() {
            // Encoded copies retain the old page until the GPU finishes.
            self.lens_upload = buffer(d, self.lens_upload.size(), BufferUsages::COPY_SRC);
            self.lens_offset = 0;
        }
        let colors = self.light_colors;
        let mut uniform = Frame {
            downwelling: self.medium.rows()[0],
            light_colors: [colors.direct, colors.ground, colors.sky, colors.rim]
                .map(|[r, g, b]| [r, g, b, 0.]),
            water_plane: plane.uniform(),
            scene_lighting,
            rings,
            centers: self.pair.centers,
            lateral: self.pair.lateral,
            livery: panels.map(|p| p.map_or([0.; 4], |p| [p.rgb[0], p.rgb[1], p.rgb[2], 1.])),
            surface: panels.map(|p| p.map_or([0.; 4], |p| p.surface)),
            detail: panels.map(|p| p.map_or([0.; 4], |p| [p.detail[0], p.detail[1], 0., 0.])),
            equipment_finish: {
                let [a, b, c, _] = self.equipment_finish;
                #[cfg(feature = "equipment")]
                let base = self.surface_start as f32;
                #[cfg(not(feature = "equipment"))]
                let base = 0.;
                [a, b, c, base]
            },
            grade: finish
                .grading
                .or(self.grading)
                .unwrap_or_else(|| self.grade.uniform()),
            patch: study.map_or([0.; 4], |s| s.controls),
            shaft: lighting.shaft,
            crop,
            course: lighting.bend.uniform(),
            route: lighting.bend.route.map_or([[0.; 4]; 64], |r| r.samples()),
            aperture: aperture.map_or([0.; 4], Mask::uniform),
            optics: [
                study.map_or(0., |s| if s.lattice { 2. } else { 1. }),
                original as u8 as f32,
                aspect,
                self.study_coverage_alpha as u8 as f32,
            ],
            camera: view.to_cols_array_2d(),
            inverse_camera: view.inverse().to_cols_array_2d(),
            light: light.to_cols_array_2d(),
            eye: camera
                .eye
                .extend(self.output_format.has_srgb_suffix() as u8 as f32)
                .to_array(),
            motion: [lighting.time, lighting.speed, 1. / w as f32, 1. / h as f32],
            sun: sun.extend(1. / shadow_size as f32).to_array(),
        };
        uniform.light_colors[0][3] = u8::from(self.receiver_plane_shadows) as f32;
        uniform.detail[0][2] = u8::from(self.water_filter) as f32;
        uniform.detail[1][2] = u8::from(self.dither) as f32;
        uniform.detail[1][3] = u8::from(self.host_halo) as f32;
        uniform.detail[0][3] = u8::from(self.contour && study.is_none()) as f32;
        if anchor.is_some() {
            // Rail aiming runs on the GPU and may change the lens uniform.
            self.invalidate_resolves();
        }
        let primary = matches(&self.views);
        let v = if primary {
            &mut self.views
        } else {
            if !self.audience.as_ref().is_some_and(matches) {
                self.audience = Some(Views::new(d, w, h, &self.finish, &self.reveal));
            }
            self.audience.as_mut().unwrap()
        };
        if needs_water {
            v.water.get_or_insert_with(|| {
                WaterTargets::new(
                    d,
                    w,
                    h,
                    &self.surface,
                    #[cfg(feature = "lakeside-shaders")]
                    &self.lake_surface,
                )
            });
        }
        let mut retain = SampleInputs::default();
        let mut axial = false;
        let mut resolving = 0;
        let mut display_linear = self.display_linear_output;
        for (_, plan) in self.layer_cache.resolves() {
            resolving += 1;
            display_linear = plan.display_linear;
            axial |= plan.axial;
            if AA > 1 {
                let inputs = plan.samples;
                retain.color |= inputs.color;
                retain.depth |= inputs.depth;
            }
        }
        if display_linear {
            // Part of the lens cache key, including deferred and masked views.
            uniform.optics[1] = if self.display_linear_output && resolving == 0 {
                3.
            } else {
                2.
            };
        }
        let attachment_usage = |store| {
            if store {
                TextureUsages::TEXTURE_BINDING
            } else {
                TextureUsages::TRANSIENT_ATTACHMENT
            }
        };
        retain.depth |= axial;
        if retain.depth != v.retain_samples.depth {
            v.ms_depth = target_view(d, w, h, DEPTH, AA, attachment_usage(retain.depth));
        }
        if retain.color != v.retain_samples.color {
            v.ms_color = Some(target_view(
                d,
                w,
                h,
                HDR,
                AA,
                attachment_usage(retain.color),
            ));
        }
        v.retain_samples = retain;
        if axial {
            let projector = self.axial.get_or_insert_with(|| axial::Projector::new(d));
            v.axial
                .get_or_insert_with(|| projector.field(d, &v.ms_depth, w, h));
        } else {
            v.axial = None;
        }
        if resolving > 0 && v.layered.is_none() {
            v.layered = Some(Box::new(OpticalImage::new(
                d,
                w,
                h,
                &self.finish,
                &self.reveal,
            )));
        }
        // Keep the cache footprint identical to the actual world scissor.
        let margin = if lighting.speed > 0. { 64 } else { 8 };
        let coverage = if let Some(mask) = aperture.filter(|m| m.incoming && lighting.speed == 0.) {
            mask.bounds(w, h, margin)
        } else {
            let x = ((w - sw) / 2).saturating_sub(margin);
            let y = ((h - sh) / 2).saturating_sub(margin);
            [x, y, w - 2 * x, h - 2 * y]
        };
        let coverage = if primary
            && role == ViewRole::Primary
            && output == [w, h]
            && study.is_none()
            && viewport.is_none()
            && aperture.is_none()
            && anchor.is_none()
            && resolving == 0
        {
            self.composite
                .as_ref()
                .and_then(|slot| slot.region(w, h))
                .unwrap_or(coverage)
        } else {
            coverage
        };
        let key = ResolveKey::new(
            uniform,
            station,
            coverage,
            (!layers.is_empty()).then_some(camera),
        );
        let reuse = if cacheable {
            v.select(key, || {
                OpticalImage::new(d, w, h, &self.finish, &self.reveal)
            })
        } else {
            v.invalidate();
            false
        };
        if reuse {
            self.resolved_reuses += 1;
        }
        q.write_buffer(
            if staged {
                &self.lens_upload
            } else {
                &self.frame
            },
            if staged { self.lens_offset } else { 0 },
            bytemuck::bytes_of(&uniform),
        );

        if staged {
            e.copy_buffer_to_buffer(&self.lens_upload, self.lens_offset, &self.frame, 0, bytes);
            self.lens_offset += bytes;
        }
        // The incoming lens must be in frame before the GPU can correct it.
        if let Some(anchor) = anchor.filter(|a| a.weight > 0.) {
            for layer in self
                .builtins
                .active()
                .chain(layers.iter_mut().map(|l| &mut **l as &mut dyn Layer))
            {
                if layer.aim(d, q, e, &self.frame, anchor) {
                    break;
                }
            }
        }
        let plan = self.plan_shadow(d, station, study.is_some(), reuse);
        self.sync_pairs(d, e, plan.alternate);
        let primary_light = !plan.alternate;
        let lighting_pass = self.shadows.lighting(&self.map, plan);
        let faces = facing::Bindings {
            extras: &self.extra_pairs,
            ranges: &self.pair_ranges,
            lighting: &lighting_pass,
        };
        let v = if primary {
            &self.views
        } else {
            self.audience.as_ref().unwrap()
        };
        // Handles are reference counted. Detach them from self for the passes.
        let layer_groups = (!layers.is_empty()).then(|| {
            let groups = self.layer_groups.get_or_insert_with(|| {
                layer::Groups::new(d, &self.frame, &self.map, &self.sampling.shadow)
            });
            let alternate = (!primary_light).then_some(lighting_pass.map);
            (
                groups.frame.clone(),
                groups.lit(d, &self.frame, alternate, &self.sampling.shadow),
            )
        });
        let lens = layer_groups.as_ref().map(|(frame, lit)| Lens {
            device: d,
            queue: q,
            camera,
            view_projection: view,
            sun: lighting,
            medium: self.medium,
            size: [w, h],
            reversed: reverse,
            samples: WorldSamples::default(),
            first: !secondary && !continuation,
            water: (water[0] < water[1] && water[1] <= end).then_some((
                &self.vertices,
                &self.indices,
                water,
            )),
            frame,
            lit,
        });
        if let Some(lens) = lens.as_ref().filter(|_| !reuse) {
            let mut e = LayerEncoder {
                opening: self.adaptive.as_mut(),
                #[cfg(feature = "pass-timing")]
                secondary,
                encoder: &mut *e,
                #[cfg(feature = "pass-timing")]
                timing: self.timing.as_mut(),
            };
            for layer in &mut *layers {
                layer.compute(lens, &mut e);
            }
        }
        // The final HDR result must travel with its cache key, even when
        // a second camera evicts it into the spare slot. For an odd chain
        // begin in scratch so the last resolve always lands in image.
        let scratch_first = cacheable && resolving % 2 == 1;
        let world_color = if scratch_first {
            &v.layered.as_ref().unwrap().lit
        } else {
            &v.image.lit
        };
        let developed = if !cacheable && resolving % 2 == 1 {
            v.layered.as_ref().unwrap()
        } else {
            &v.image
        };
        let proxy_only = original
            && instances == 0
            && self.assemblies.is_empty()
            && study.is_some_and(|s| s.proxy_end == end);
        // After removal, rebuild once without the previous custom casters.
        let custom_facing = self.facing_depth.is_some() && layers.iter().any(|l| l.casts_facing());
        let needs = plan::Needs {
            shadow: lighting_pass.draw && !proxy_only,
            facing: self.capture_environment || custom_facing,
            water: needs_water && !proxy_only,
        };
        for step in needs.steps(reuse) {
            if let (Step::Develop, true, Some(lens)) = (step, !reuse && resolving > 0, &lens) {
                let mut e = LayerEncoder {
                    opening: None, // Already within the measured world-to-develop interval.
                    #[cfg(feature = "pass-timing")]
                    secondary,
                    encoder: &mut *e,
                    #[cfg(feature = "pass-timing")]
                    timing: self.timing.as_mut(),
                };
                if let Some(field) = &v.axial {
                    self.axial.as_ref().unwrap().resolve(field, lens, &mut e);
                }
                let mut images = [&v.image.lit, &v.layered.as_ref().unwrap().lit];
                if scratch_first {
                    images.swap(0, 1);
                }
                for (index, plan) in self.layer_cache.resolves() {
                    let pass = layers[index]
                        .resolver()
                        .expect("resolver withdrawn during draw");
                    let request = plan.samples;
                    let samples = WorldSamples {
                        color: v
                            .ms_color
                            .as_ref()
                            .filter(|_| retain.color && request.color),
                        depth: (AA > 1 && request.depth).then_some(&v.ms_depth),
                        axial: v
                            .axial
                            .as_ref()
                            .filter(|_| plan.axial)
                            .map(|field| &field.image),
                    };
                    pass.resolve(&Lens { samples, ..*lens }, &mut e, images[0], images[1]);
                    images.swap(0, 1);
                }
            }
            let (label, pass, color, depth) = match step {
                Step::Shadow => ("Prism shadow", &self.shadow, None, Some(lighting_pass.map)),
                Step::Facing => {
                    self.capture_environment = custom_facing;
                    self.capture_surfaces(e, water, &faces, layers);
                    continue;
                }
                Step::Reflection | Step::Refraction => {
                    let wet = v.water.as_ref().unwrap();
                    if step == Step::Reflection {
                        (
                            "Prism reflection",
                            &self.mirror,
                            Some(&wet.mirror),
                            Some(&wet.depth),
                        )
                    } else {
                        (
                            "Prism refraction",
                            &self.bed,
                            Some(&wet.bed),
                            Some(&wet.depth),
                        )
                    }
                }
                Step::World => (
                    "Prism world",
                    if self.rigid_active {
                        self.rigid.as_deref().unwrap()
                    } else {
                        &self.surface
                    },
                    Some(v.ms_color.as_ref().unwrap_or(world_color)),
                    Some(&v.ms_depth),
                ),
                Step::Develop => (
                    "Prism develop",
                    if aperture.is_some() {
                        &self.reveal
                    } else {
                        &self.finish
                    },
                    Some(target),
                    None,
                ),
            };
            if step == Step::Develop
                && role == ViewRole::Primary
                && viewport.is_none()
                && aperture.is_none()
                && anchor.is_none()
                && primary
                && self
                    .composite
                    .as_mut()
                    .is_some_and(|c| c.capture(e, &self.frame, developed))
            {
                continue;
            }
            let world = step == Step::World;
            let reversed =
                reverse && matches!(step, Step::World | Step::Reflection | Step::Refraction);
            let computed = world
                && primary_light
                && self.surfels.as_mut().is_some_and(|s| {
                    s.proxy.end <= (if instances == 0 { end } else { posed[0] })
                        && s.resolve(d, e, &self.frame, [w, h], anchor.is_none().then_some(view))
                });
            let colors = [color.map(|view| RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: (world && AA > 1).then_some(world_color),
                ops: Operations {
                    load: if continuation && depth.is_none() {
                        LoadOp::Load
                    } else {
                        LoadOp::Clear(Color::TRANSPARENT)
                    },
                    store: if world && AA > 1 && !retain.color {
                        StoreOp::Discard
                    } else {
                        StoreOp::Store
                    },
                },
            })];
            let timestamp_writes = self.adaptive.as_mut().and_then(|a| a.mark(label));
            #[cfg(feature = "pass-timing")]
            let timestamp_writes = timestamp_writes.or_else(|| {
                self.timing
                    .as_mut()
                    .map(|t| t.mark(label, secondary, continuation, station))
            });
            let mut r = e.begin_render_pass(&RenderPassDescriptor {
                label: Some(label),
                timestamp_writes,
                color_attachments: if color.is_some() { &colors } else { &[] },
                depth_stencil_attachment: depth.map(|view| RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(if reversed { 0. } else { 1. }),
                        store: if color.is_none() || (world && retain.depth) {
                            StoreOp::Store
                        } else {
                            StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            #[cfg(feature = "pass-timing")]
            let omitted = |name| self.timing.as_ref().is_some_and(|t| t.omits(name));
            #[cfg(feature = "pass-timing")]
            if omitted(label) {
                continue;
            }
            if step == Step::Shadow {
                self.shadow_passes += 1;
            }
            r.set_pipeline(pass.lens(reversed));
            r.set_bind_group(0, lighting_pass.group(pass), &[]);
            let incoming = aperture.filter(|m| m.incoming);
            if depth.is_none() {
                if let Some(mask) = incoming {
                    let [x, y, width, height] = mask.bounds(output[0], output[1], 0);
                    r.set_scissor_rect(x, y, width, height);
                }
                if let Some(([x, y], [width, height])) = viewport {
                    r.set_viewport(x as f32, y as f32, width as f32, height as f32, 0., 1.);
                }
                r.set_bind_group(
                    1,
                    if aperture.is_some() {
                        &developed.reveal
                    } else {
                        &developed.develop
                    },
                    &[],
                );
                r.draw(0..3, 0..1);
                continue;
            }
            let world_inputs = || {
                if needs.water {
                    &v.water.as_ref().unwrap().inputs
                } else {
                    &self.dry_inputs
                }
            };
            // Automatic layouts are pipeline-specific, including water inputs.
            #[cfg(feature = "opaque-terrain")]
            let restore_surface = |r: &mut RenderPass<'_>| {
                r.set_pipeline(pass.lens(reversed));
                r.set_bind_group(0, lighting_pass.group(pass), &[]);
                if !self.rigid_active {
                    r.set_bind_group(1, world_inputs(), &[]);
                }
            };
            if world {
                // Only the final lens is cropped. Reflected and refracted rays
                // still need the full source images. Leave room for bloom and flow.
                let [x, y, width, height] = coverage;
                r.set_scissor_rect(x, y, width, height);
                #[cfg(feature = "pass-timing")]
                if omitted("Prism pixel") {
                    // Keep geometry and attachments, restrict world fragments.
                    r.set_scissor_rect(w / 2, h / 2, 1, 1);
                }
                if !self.rigid_active {
                    r.set_bind_group(1, world_inputs(), &[]);
                }
            }
            // GPU targeting can change the camera after encoding. Keep the
            // water-plane test but skip view rejection without the final matrix.
            let pass_clip = if color.is_none() {
                Some(light)
            } else {
                anchor.is_none().then_some(view)
            };
            let fixed = lighting.bend.is_straight()
                || (lighting.bend.route.is_some()
                    && posed[0] == posed[1]
                    && self
                        .resident
                        .as_ref()
                        .is_some_and(|rig| rig.geometry.fixed_on_circuit));
            let clip = pass_clip.filter(|_| fixed);
            let mirror = step == Step::Reflection;
            let submerged = step == Step::Refraction;
            let water_pass = WaterPass::for_step(step, plane);
            let visible = |i: u32| {
                if station.is_some_and(|selected| selected != i) {
                    return false;
                }
                self.rig_bounds
                    .is_none_or(|b| b.visible(self.placements[i as usize], clip, water_pass))
            };
            let first = (0..instances).find(|&i| visible(i)).unwrap_or(instances);
            let last = (first..instances)
                .rfind(|&i| visible(i))
                .map_or(first, |i| i + 1);
            let range = 1 + first..1 + last;
            r.set_vertex_buffer(1, self.offsets.slice(..));
            for (index, assembly) in self.assemblies.iter().enumerate() {
                let slot = 1 + instances + index as u32;
                let resolved = computed
                    && self
                        .surfels
                        .as_ref()
                        .is_some_and(|s| s.assembly == Some(index));
                #[cfg(feature = "opaque-terrain")]
                let special = match step {
                    Step::World if assembly.terrain && lighting.bend.is_straight() => {
                        Some(&self.terrain)
                    }
                    #[cfg(feature = "lakeside-shaders")]
                    Step::World if self.lake.is_some() && !assembly.uses_water() => Some(&self.dry),
                    _ => None,
                };
                #[cfg(feature = "opaque-terrain")]
                if let Some(selected) = special {
                    r.set_pipeline(selected.lens(reversed));
                    r.set_bind_group(0, lighting_pass.group(selected), &[]);
                }
                assembly.draw(&mut r, slot, lighting.bend, pass_clip, water_pass, resolved);
                #[cfg(feature = "opaque-terrain")]
                if special.is_some() {
                    restore_surface(&mut r);
                }
            }
            let count_indices = !secondary && (mirror || world);
            if let Some(rig) = self.resident.as_ref().filter(|_| !range.is_empty()) {
                r.set_vertex_buffer(0, rig.geometry.vertices.slice(..));
                let indices = &rig.geometry.indices;
                r.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
                r.draw_indexed(0..(indices.size() / 4) as u32, 0, range.clone());
                if count_indices {
                    self.submitted[mirror as usize] += indices.size() / 4 * range.len() as u64;
                }
            }
            r.set_vertex_buffer(0, self.vertices.slice(..));
            r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
            if let Some(study) = study.filter(|_| world) {
                // The extracted proxy participates in shadows and reflection only.
                if !original {
                    r.draw_indexed(0..study.proxy_start, 0, 0..1);
                }
                r.draw_indexed(study.proxy_end..end, 0, 0..1);
                r.set_pipeline(&self.study.pipeline);
                r.set_bind_group(0, &self.study.group, &[]);
                r.draw(0..3, 0..1);
                continue;
            }
            if !self.parts.empty() {
                let surface = if step == Step::Shadow {
                    parts::SurfacePass::Shadow
                } else {
                    parts::SurfacePass::Opaque
                };
                self.parts
                    .draw_pass(&mut r, surface, pass_clip, water_pass, &faces, pass);
                r.set_vertex_buffer(0, self.vertices.slice(..));
                r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
            }
            // Water only participates in the final colour pass. Keep the
            // spray and receivers appended after it in all passes.
            let [start, stop] = posed;
            let prefix = if instances == 0 { end } else { start };
            let stock = self.builtins.active().filter_map(|layer| layer.solid());
            let external = layers.iter().filter_map(|layer| layer.solid());
            let mut restore = false;
            for solid in stock.chain(external) {
                r.set_vertex_buffer(0, solid.vertices.slice(..));
                r.set_index_buffer(solid.indices.slice(..), IndexFormat::Uint32);
                r.draw_indexed(0..solid.count, 0, 0..1);
                restore = true;
            }
            if restore {
                r.set_vertex_buffer(0, self.vertices.slice(..));
                r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
            }
            let draw_water = world;
            #[cfg(feature = "pass-timing")]
            let draw_water = draw_water && !omitted("Prism water");
            if !draw_water && water[1] > water[0] && water[1] <= prefix {
                if water[0] > 0 {
                    faces.draw(&mut r, pass, false, 0..water[0]);
                }
                if water[1] < prefix {
                    faces.draw(&mut r, pass, false, water[1]..prefix);
                }
            } else if computed {
                let proxy = &self.surfels.as_ref().unwrap().proxy;
                if proxy.start > 0 {
                    faces.draw(&mut r, pass, false, 0..proxy.start);
                }
                if proxy.end < prefix {
                    faces.draw(&mut r, pass, false, proxy.end..prefix);
                }
            } else if prefix > 0 {
                faces.draw(&mut r, pass, false, 0..prefix);
            }
            if instances > 0 {
                if !range.is_empty() {
                    if let Some(controls) =
                        self.resident.as_ref().and_then(|rig| rig.controls.as_ref())
                    {
                        let (drawn, calls) = if let Some((selection, view)) =
                            self.selection.as_ref().zip(clip).filter(|_| {
                                world && range.len() == 1 && lighting.bend.is_straight()
                            }) {
                            controls.bind(&mut r);
                            selection.draw(
                                &mut r,
                                range.clone(),
                                self.placements[first as usize],
                                view,
                            )
                        } else {
                            (controls.draw(&mut r, range.clone()), 1)
                        };
                        if !secondary && world {
                            self.control_calls += calls;
                        }
                        if count_indices {
                            self.submitted[mirror as usize] +=
                                u64::from(drawn) * range.len() as u64;
                        }
                        r.set_vertex_buffer(0, self.vertices.slice(..));
                        r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
                    }
                    if start < stop - guide_indices {
                        r.draw_indexed(start..stop - guide_indices, 0, range.clone());
                    }
                }
                if stop < end {
                    r.draw_indexed(stop..end, 0, 0..1);
                }
                if world && guide_indices > 0 && !range.is_empty() {
                    r.set_pipeline(self.guide.lens(reverse));
                    r.set_bind_group(0, &self.guide.group, &[]);
                    r.draw_indexed(stop - guide_indices..stop, 0, range);
                }
            }
            if draw_water {
                if let Some(lake) = &self.lake {
                    #[cfg(feature = "lakeside-shaders")]
                    let specialize = lake.uniform_lake && plane.shallow;
                    #[cfg(feature = "lakeside-shaders")]
                    if specialize {
                        r.set_pipeline(self.lake_surface.lens(reversed));
                        r.set_bind_group(0, lighting_pass.group(&self.lake_surface), &[]);
                        r.set_bind_group(1, &v.water.as_ref().unwrap().lake_inputs, &[]);
                    }
                    lake.draw(&mut r);
                    #[cfg(feature = "lakeside-shaders")]
                    if specialize {
                        restore_surface(&mut r);
                    }
                }
            }
            for layer in self
                .builtins
                .active()
                .chain(layers.iter_mut().map(|l| &mut **l as &mut dyn Layer))
            {
                layer.instances(submerged, &mut |solid, poses, range| {
                    r.set_vertex_buffer(0, solid.vertices.slice(..));
                    r.set_vertex_buffer(1, poses.slice(..));
                    r.set_index_buffer(solid.indices.slice(..), IndexFormat::Uint32);
                    r.draw_indexed(0..solid.count, 0, range);
                });
            }
            if let Some(lens) = &lens {
                for layer in layers.iter() {
                    match (step, water_pass) {
                        (Step::Shadow, _) => layer.shadow(lens, &mut r),
                        (Step::World, _) => layer.world(lens, &mut r),
                        (_, WaterPass::Reflection(level)) => {
                            layer.planar(lens, PlanarCapture::Reflection { level }, &mut r);
                        }
                        (_, WaterPass::Refraction(limit)) => {
                            let level = uniform.water_plane[0];
                            layer.planar(lens, PlanarCapture::Refraction { level, limit }, &mut r);
                        }
                        _ => {}
                    }
                }
            }
            if world {
                if computed {
                    self.surfels.as_ref().unwrap().draw(&mut r, reverse);
                }
                if !layers.iter().any(|layer| layer.fills_sky()) {
                    r.set_pipeline(self.sky.lens(reverse));
                    r.set_bind_group(0, lighting_pass.group(&self.sky), &[]);
                    r.draw(0..3, 0..1);
                }
            }
            if (world || mirror) && (self.pane_count > 0 || self.parts.has_glass()) {
                r.set_vertex_buffer(0, self.vertices.slice(..));
                r.set_vertex_buffer(1, self.offsets.slice(..));
                let panes = if mirror {
                    &self.reflected_panes
                } else {
                    &self.panes
                };
                for pane in panes {
                    r.set_pipeline(pane.lens(reverse));
                    r.set_bind_group(0, lighting_pass.group(pane), &[]);
                    self.parts.draw_pass(
                        &mut r,
                        parts::SurfacePass::Glass,
                        pass_clip,
                        water_pass,
                        &faces,
                        pane,
                    );
                    if self.pane_count > 0 {
                        r.set_vertex_buffer(0, self.vertices.slice(..));
                        r.set_index_buffer(self.glazing.slice(..), IndexFormat::Uint32);
                        faces.draw(&mut r, pane, true, 0..self.pane_count);
                    }
                }
            }
            #[cfg(feature = "water")]
            if world || mirror {
                #[cfg(feature = "pass-timing")]
                if world && omitted("Prism spray") {
                    continue;
                }
                self.fluid_passes
                    .draw(&mut r, &lighting_pass, mirror, reverse);
            }
        }
    }
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn five_lenses_match_individual_submissions() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{block_on, Ground, Input, Sun, World, RACE};
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&device, format);
    let size = Extent3d {
        width: 128,
        height: 80,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = target.create_view(&Default::default());
    let bytes = u64::from(size.width * size.height * 4);
    let read = buffer(&device, 10 * bytes, BufferUsages::MAP_READ);
    let mut world = World::default();
    let state = [1., 0., 0., 0., 0., 0., 6., 0.];
    let wave = std::array::from_fn(|i| (i as f32 * 0.17).sin().abs());
    let mesh = world.extract(
        &RACE,
        &Input {
            ground: Ground::road(&wave),
            state,
            fingers: [None; 2],
        },
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    for i in 0..10 {
        if i == 5 {
            let before = renderer.dynamic_mesh_bytes();
            renderer.prepare(&device, &queue, &mut encoder, mesh, Sun::performance(state));
            let dynamic = size_of_val(&mesh.geometry.vertices[..])
                + size_of_val(&mesh.sheets[..])
                + size_of_val(&mesh.spray[..])
                + size_of_val(&mesh.geometry.glazing[..]);
            assert_eq!(renderer.dynamic_mesh_bytes() - before, dynamic as u64);
        }
        let lens = i % 5;
        let mut camera = crate::camera(lens);
        camera.eye.x += lens as f32 * 0.5;
        assert!(renderer.compose_for(
            &device,
            &queue,
            &mut encoder,
            &view,
            [size.width, size.height],
            (i == 0).then_some((mesh, Sun::performance(state))),
            Composition::Single {
                camera,
                original: false
            },
            if lens == 0 {
                ViewRole::Primary
            } else {
                ViewRole::Observer
            },
        ));
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset: u64::from(i) * bytes,
                    bytes_per_row: Some(4 * size.width),
                    rows_per_image: None,
                },
            },
            size,
        );
        if i < 5 || i == 9 {
            queue.submit([encoder.finish()]);
            encoder = device.create_command_encoder(&Default::default());
        }
    }
    assert_eq!(renderer.prepare_count(), 2);
    read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely())?;
    let pixels = read.slice(..).get_mapped_range()?;
    let (reference, batch) = pixels.split_at(5 * bytes as usize);
    assert_eq!(
        reference
            .chunks_exact(bytes as usize)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
    assert!(
        reference == batch,
        "a later observer changed an earlier lens"
    );
    Ok(())
}

#[cfg(feature = "water")]
impl FluidPasses {
    fn draw(
        &self,
        r: &mut RenderPass<'_>,
        lights: &shadows::Lighting<'_>,
        mirror: bool,
        reverse: bool,
    ) {
        for (passes, buffer, vertices, count) in [
            (
                &self.sheet_passes,
                &self.sheets,
                3 * 6 * 6,
                self.sheet_count,
            ),
            (&self.mist, &self.spray, 6, self.spray_count),
        ] {
            if count == 0 {
                continue;
            }
            let pass = &passes[usize::from(mirror)];
            r.set_pipeline(pass.lens(reverse));
            r.set_bind_group(0, lights.group(pass), &[]);
            r.set_vertex_buffer(0, buffer.slice(..));
            r.draw(0..vertices, 0..count);
        }
    }
}

#[cfg(all(test, feature = "surface-map"))]
mod display_tests;
