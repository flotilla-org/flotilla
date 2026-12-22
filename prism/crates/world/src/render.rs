use crate::{Camera, Mesh, Vertex};
mod topology;
use glam::{camera::lh, Vec3};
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
mod lake;
// Both direct and reconstructed shading must use the same light bindings.
macro_rules! world_shader {
    ($prefix:literal) => {{
        #[cfg(all(feature = "equipment", feature = "surface-map"))]
        let source = include_str!(concat!($prefix, "display-world.wgsl"));
        #[cfg(all(not(feature = "equipment"), feature = "surface-map"))]
        let source = include_str!(concat!($prefix, "display-plain.wgsl"));
        #[cfg(all(feature = "equipment", not(feature = "surface-map")))]
        let source = include_str!(concat!($prefix, "world.wgsl"));
        #[cfg(not(any(feature = "equipment", feature = "surface-map")))]
        let source = include_str!(concat!($prefix, "plain.wgsl"));
        #[cfg(target_arch = "wasm32")]
        let source = format!("diagnostic(off, derivative_uniformity);\n{source}");
        source
    }};
}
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
mod surfel;
use plan::{Step, WaterTargets};
mod adaptive;
mod composite;
mod depth;
use crate::RendererOptions;
pub use depth::Policy as DepthPolicy;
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
    reverse: Option<RenderPipeline>,
    shadow_group: Option<usize>,
    pipeline: RenderPipeline,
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

impl WaterPass {
    fn for_step(step: plan::Step, surface: Option<crate::ShallowWater>) -> Self {
        let level = surface.map_or(0., |s| s.level);
        match step {
            plan::Step::Reflection => Self::Reflection(level),
            plan::Step::Refraction => Self::Refraction(level + surface.map_or(0., |s| s.crest)),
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
fn crossing_the_waterline_keeps_both_passes_and_the_reflected_camera() {
    let body = Bounds {
        lo: Vec3::new(-1., -0.1, 0.2),
        hi: Vec3::new(1., 0.1, 0.5),
    };
    let view = Some(glam::Mat4::IDENTITY);
    let plane = Some(crate::ShallowWater {
        level: 0.60,
        crest: 0.016,
    });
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
mod detail;
mod facing;
pub(crate) mod parts;
mod pose;
mod selection;
mod visibility;
use parts::Parts;

struct Resident {
    water: bool,
    fixed_on_circuit: bool,
    controls: Option<pose::Controls>,
    bounds: Bounds,
    source: std::sync::Arc<Mesh>,
    vertices: Buffer,
    indices: Buffer,
}
impl Resident {
    fn upload(
        device: &Device,
        mesh: &std::sync::Arc<Mesh>,
        trace: bool,
        single_device_models: bool,
    ) -> Self {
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
                .vertices
                .iter()
                .chain(mesh.articulation.iter().flat_map(|a| &a.vertices))
                .all(|v| v.position[3] >= 9.5),
            bounds: Bounds {
                lo: Vec3::splat(f32::INFINITY),
                hi: Vec3::splat(f32::NEG_INFINITY),
            }
            .include(&mesh.vertices),
            controls: mesh
                .articulation
                .as_deref()
                .map(|a| pose::Controls::upload(device, a, trace, single_device_models)),
            source: mesh.clone(),
            vertices: create(
                "Prism static vertices",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&mesh.vertices),
            ),
            indices: create(
                "Prism static indices",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&mesh.indices),
            ),
        }
    }
}
#[derive(Clone, Copy)]
struct Prepared {
    shallow: Option<crate::ShallowWater>,
    scene_lighting: SceneLighting,
    rings: [[f32; 4]; 4],
    study: Option<crate::Study>,
    end: u32,
    water: [u32; 2],
    needs_water: bool,
    instances: u32,
    alternate_stations: bool,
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

struct Resolve {
    lighting: Frame,
    station: Option<u32>,
    coverage: [u32; 4],
}

impl Resolve {
    fn new(mut lighting: Frame, station: Option<u32>, coverage: [u32; 4]) -> Self {
        // Only develop() and reveal() consume these. The uploaded frame keeps
        // the actual values, including on a cache hit.
        lighting.grade = [0.; 4];
        lighting.aperture = [0.; 4];
        lighting.crop = [0.; 4];
        Self {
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
            || (next.lighting.motion[1] == 0.
                && x <= a
                && y <= b
                && x + w >= a + u
                && y + h >= b + v);
        covered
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
    geometry: crate::GeometryPolicy,
    trace_geometry: bool,
    single_device_models: bool,
    meter_only: Option<crate::MeterScope>,
    trace_budget: bool,
    raw_splats: bool,
    topology_limit: usize,
    depth: depth::Policy,
    trace_depth: [bool; 2],
    grit: Option<grit::Grit>,
    lake: Option<lake::Lake>,
    surfels: Option<surfel::Resolver>,
    /// First and second shots, independent of observer submission order.
    pub finishes: [ViewFinish; 2],
    livery: crate::Livery,
    grade: crate::Grade,
    pub panels: [Option<crate::Panel>; 2],
    pub grading: Option<[f32; 4]>,
    pub equipment_finish: [f32; 4],
    #[cfg(feature = "pass-timing")]
    pub timing: Option<crate::timing::Timing>,
    lens_upload: Buffer,
    lens_offset: u64,
    prepare_count: u64,
    dynamic_mesh_bytes: u64,
    vertex_count: usize,
    topology: Vec<u32>,
    partial_indices: bool,
    first_lens_pending: bool,
    prepared: Option<Prepared>,
    audience: Option<Views>,
    composite: Option<composite::Composite>,
    water_filter: bool,
    contour: bool,
    visibility: visibility::Visibility,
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
    rails: [Option<crate::rail::Rail>; 2],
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
    srgb: bool,
}

struct Views {
    image: Box<OpticalImage>,
    // A second lens needs only its resolved colour. All scratch attachments
    // remain shared, including multisample colour, depth and water targets.
    spare: Option<Box<OpticalImage>>,
    evicted: Option<Resolve>,
    water: Option<WaterTargets>,
    ms_depth: TextureView,
    ms_color: Option<TextureView>,
}

struct OpticalImage {
    resolved: Option<Resolve>,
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

    fn serves(&self, key: &Resolve) -> bool {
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
    fn select(&mut self, key: Resolve, allocate: impl FnOnce() -> OpticalImage) -> bool {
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
            evicted: None,
            water: None,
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

impl Renderer {
    /// Resident indices submitted by the primary lens, [world, reflection].
    pub fn resident_indices(&self) -> [u64; 2] {
        self.submitted
    }

    pub fn primary_control_draws(&self) -> u32 {
        self.control_calls
    }

    pub fn set_budget(&mut self, device: &Device, queue: &Queue, hz: Option<u32>) -> bool {
        self.adaptive = hz.filter(|v| (15..=240).contains(v)).and_then(|hz| {
            adaptive::Adaptive::new(device, queue, hz, self.meter_only, self.trace_budget)
        });
        self.adaptive.is_some()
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
        if banks[0].is_none()
            || banks
                .iter()
                .flatten()
                .any(|(m, _, _)| m.bins.len() != crate::TILE_BYTES)
        {
            self.rails = [None, None];
            return false;
        }
        for (slot, source) in self.rails.iter_mut().zip(banks) {
            if let Some((m, sec, scale)) = source {
                if slot.as_ref().is_some_and(|r| r.course != course) {
                    *slot = None;
                }
                slot.get_or_insert_with(|| crate::rail::Rail::new(d, course, &self.frame))
                    .update(q, e, m, sec, scale, offset);
            } else {
                *slot = None;
            }
        }
        true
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
                self.raw_splats,
            ));
        }
    }

    pub fn new(device: &Device, format: TextureFormat) -> Self {
        Self::with_options(device, format, RendererOptions::default())
    }

    pub fn with_options(device: &Device, format: TextureFormat, options: RendererOptions) -> Self {
        Self::build_with_display(device, format, options, None)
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
        Self::build_with_display(device, format, options, Some(view))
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
        options: RendererOptions,
        display: Option<TextureView>,
    ) -> Self {
        let depth = options.depth;
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Prism world"),
            source: ShaderSource::Wgsl(world_shader!("").into()),
        });
        #[cfg(feature = "water")]
        let spray_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Prism fluid effects"),
            source: ShaderSource::Wgsl(include_str!("spray.wgsl").into()),
        });
        let guide_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Prism tutorial"),
            source: ShaderSource::Wgsl(include_str!("guide.wgsl").into()),
        });
        let frame = buffer(
            device,
            size_of::<Frame>() as u64,
            BufferUsages::UNIFORM | BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        );
        let map = texture(device, MAP, MAP, DEPTH);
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
        let sheets = [Some(VertexBufferLayout {
            array_stride: size_of::<crate::Sheet>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4,3=>Float32x4],
        })];
        let parcels = [Some(VertexBufferLayout {
            array_stride: size_of::<crate::Spray>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4],
        })];
        let layouts = [
            Some(VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4],
            }),
            Some(VertexBufferLayout {
                array_stride: parts::STRIDE,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![3=>Float32x4,4=>Float32x3,5=>Float32x3,6=>Float32x3],
            }),
        ];
        let mut pass = |vs: &str,
                        fs: Option<&str>,
                        geometry: bool,
                        entries: &[BindGroupEntry],
                        samples: u32,
                        output: TextureFormat| {
            let mut target: ColorTargetState = output.into();
            if matches!(fs, Some("reveal" | "revealCel")) {
                target.blend = Some(BlendState::ALPHA_BLENDING);
            }
            // Mirror alpha is coverage. The water shader fills the
            // unoccluded fraction with its own ripple-dependent sky.
            if matches!(fs, Some("innerReflection" | "outerReflection")) {
                target.blend = Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING);
            }
            if matches!(fs, Some("innerPane" | "outerPane")) {
                // Alpha stores scenery motion in the HDR image. Keep the
                // glass sharp and blend only the transmitted RGB.
                target.blend = Some(BlendState {
                    color: BlendState::PREMULTIPLIED_ALPHA_BLENDING.color,
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::Zero,
                        operation: BlendOperation::Add,
                    },
                });
            }
            let sheet = fs == Some("scatterSheet");
            let spray = sheet || fs == Some("scatterSpray");
            if spray {
                let mut blend = BlendState::PREMULTIPLIED_ALPHA_BLENDING;
                if matches!(vs, "sheetView" | "sprayView") {
                    // Keep the underlying road shutter metadata.
                    blend.alpha = BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    };
                }
                target.blend = Some(blend);
            }
            let shader = &module;
            #[cfg(feature = "water")]
            let shader = if spray { &spray_module } else { shader };
            let targets = [Some(target)];
            let (pipeline, reverse) = depth::pipelines(
                device,
                &RenderPipelineDescriptor {
                    label: Some(vs),
                    layout: None,
                    vertex: VertexState {
                        module: shader,
                        entry_point: Some(vs),
                        buffers: if sheet {
                            &sheets
                        } else if spray {
                            &parcels
                        } else if geometry {
                            &layouts
                        } else {
                            &[]
                        },
                        compilation_options: Default::default(),
                    },
                    primitive: Default::default(),
                    depth_stencil: (geometry || matches!(fs, Some("sky" | "study"))).then_some(
                        DepthStencilState {
                            format: DEPTH,
                            depth_write_enabled: Some(!spray && (geometry || fs == Some("study"))),
                            depth_compare: Some(CompareFunction::LessEqual),
                            stencil: Default::default(),
                            bias: if fs.is_none() {
                                DepthBiasState {
                                    constant: 2,
                                    slope_scale: 1.4,
                                    clamp: 0.,
                                }
                            } else {
                                Default::default()
                            },
                        },
                    ),
                    multisample: MultisampleState {
                        count: samples,
                        ..Default::default()
                    },
                    fragment: fs.map(|name| FragmentState {
                        module: if name == "guide" {
                            &guide_module
                        } else {
                            shader
                        },
                        entry_point: Some(name),
                        targets: &targets,
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                },
                entries,
                depth != depth::Policy::Forward
                    && fs.is_some()
                    && vs != "projectFacing"
                    && (geometry || fs == Some("sky")),
            );
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some(vs),
                layout: &pipeline.get_bind_group_layout(0),
                entries,
            });
            // Every pass uses a prefix of bindings(), where slot 1 is the sun map.
            let shadow_group = (entries.len() > 1).then(|| {
                shadow_layouts.push((pipeline.get_bind_group_layout(0), entries.len()));
                shadow_layouts.len() - 1
            });
            Pass {
                reverse,
                pipeline,
                group,
                shadow_group,
            }
        };
        let surface = pass("projectWorld", Some("shade"), true, &bindings, AA, HDR);
        let cel = options.cel;
        let reveal = pass(
            "screen",
            Some(if cel { "revealCel" } else { "reveal" }),
            false,
            &bindings[..1],
            1,
            format,
        );
        let finish = pass(
            "screen",
            Some(if cel { "finishCel" } else { "finish" }),
            false,
            &bindings[..1],
            1,
            format,
        );
        Self {
            #[cfg(feature = "pass-timing")]
            timing: None,
            finishes: Default::default(),
            livery: options.livery,
            grade: options.grade,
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
            dynamic_mesh_bytes: 0,
            grit: None,
            lake: None,
            surfels: None,
            vertex_count: 0,
            topology: Vec::new(),
            partial_indices: options.partial_indices,
            geometry: options.geometry,
            trace_geometry: options.trace_geometry,
            single_device_models: options.single_device_models,
            meter_only: options.meter_only,
            trace_budget: options.trace_budget,
            raw_splats: options.raw_splats,
            topology_limit: options.topology_limit.unwrap_or(512 * 1024),
            depth,
            trace_depth: [options.trace_depth; 2],
            first_lens_pending: false,
            prepared: None,
            audience: None,
            views: Views::new(device, 1, 1, &finish, &reveal),
            dry_inputs: WaterTargets::dry(device, &surface),
            guide: pass("projectWorld", Some("guide"), true, &bindings[..1], AA, HDR),
            facing: pass(
                "projectFacing",
                Some("captureFacing"),
                true,
                &bindings[..5 + cfg!(feature = "equipment") as usize],
                1,
                HDR,
            ),
            shadow: pass("sunlight", None, true, &bindings[..1], 1, HDR),
            mirror: pass("projectMirror", Some("mirrored"), true, &bindings, 1, HDR),
            bed: pass("projectSolid", Some("submerged"), true, &bindings, 1, HDR),
            surface,
            #[cfg(feature = "lakeside-shaders")]
            dry: pass("projectWorld", Some("shadeDry"), true, &bindings, AA, HDR),
            #[cfg(feature = "lakeside-shaders")]
            lake_surface: pass("projectWorld", Some("shadeLake"), true, &bindings[..3], AA, HDR),
            #[cfg(feature = "opaque-terrain")]
            // Mineral surfaces never sample the vehicle reflection atlas.
            terrain: pass("projectWorld", Some("shadeTerrain"), true, &bindings[..5 + cfg!(feature = "equipment") as usize], AA, HDR),
            panes: ["innerPane", "outerPane"]
                .map(|name| pass("projectWorld", Some(name), true, &bindings, AA, HDR)),
            reflected_panes: ["innerReflection", "outerReflection"]
                .map(|name| pass("projectMirror", Some(name), true, &bindings, 1, HDR)),
            glazing: buffer(device, 4, BufferUsages::INDEX),
            pane_count: 0,
            #[cfg(feature = "water")]
            fluid_passes: FluidPasses {
                sheets: buffer(device, 4, BufferUsages::VERTEX),
                sheet_count: 0,
                sheet_passes: [
                    pass(
                        "sheetView",
                        Some("scatterSheet"),
                        true,
                        &bindings[..5],
                        AA,
                        HDR,
                    ),
                    pass(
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
                    pass(
                        "sprayView",
                        Some("scatterSpray"),
                        true,
                        &bindings[..5],
                        AA,
                        HDR,
                    ),
                    pass(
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
            study: pass("screen", Some("study"), false, &bindings[..1], AA, HDR),
            sky: pass("screen", Some("sky"), false, &bindings[..3], AA, HDR),
            frame,
            map,
            composite: None,
            contour: options.contour,
            water_filter: options.water_filter,
            visibility: Default::default(),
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
            rails: [None, None],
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
            srgb: format.is_srgb(),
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
            // Build once before any observer reads the snapshot. Include
            // compute in the same query interval as its consuming passes.
            if let Some(grit) = self.grit.as_ref().filter(|g| g.count > 0) {
                let writes = self
                    .adaptive
                    .as_mut()
                    .and_then(|a| a.mark("Prism gravel", false))
                    .map(|w| ComputePassTimestampWrites {
                        query_set: w.query_set,
                        beginning_of_pass_write_index: w.beginning_of_pass_write_index,
                        end_of_pass_write_index: w.end_of_pass_write_index,
                    });
                grit.construct(e, writes);
            }
        } else if let Some(adaptive) = &mut self.adaptive {
            adaptive.begin_held(d, e);
        }
        match layout {
            Composition::Single { camera, original } => self.encode(
                d,
                q,
                e,
                target,
                size,
                frame,
                camera,
                original,
                self.finishes[0],
                role,
                secondary,
                None,
                None,
                None,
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
                        self.finishes[0],
                        role,
                        secondary,
                        None,
                        arriving.then_some(Mask {
                            shape,
                            progress: incoming,
                            incoming: false,
                        }),
                        None,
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
                        self.finishes[1],
                        role,
                        secondary,
                        None,
                        outgoing.then_some(Mask {
                            shape,
                            progress: incoming,
                            incoming: true,
                        }),
                        anchor,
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
                        self.finishes[i],
                        role,
                        secondary,
                        Some((origin, span)),
                        None,
                        None,
                    );
                }
            }
        }
        true
    }

    pub fn prepare_count(&self) -> u64 {
        self.prepare_count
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
        self.lens_offset = 0;
        self.prepare_count += 1;
        self.vertex_count = mesh.vertices.len();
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
                && set.proxy.end as usize <= a.source.indices.len()
        });
        if bank.is_some() || !mesh.discs.samples.is_empty() {
            self.warm_discs(d);
        }
        if let Some(s) = &mut self.surfels {
            s.prepare(d, q, mesh, bank);
        }
        if !mesh.gravel.anchors.is_empty() || self.grit.is_some() {
            let grit = self.grit.get_or_insert_with(|| grit::Grit::new(d, q));
            grit.prepare(q, &mesh.gravel);
        }
        if let Some(state) = &mesh.lake {
            if self
                .lake
                .as_ref()
                .is_none_or(|l| !std::ptr::eq(l.source, state.grid))
            {
                self.lake = Some(lake::Lake::new(d, state.grid));
            }
            self.lake
                .as_ref()
                .unwrap()
                .prepare(q, e, state, mesh.shallow.map_or(0., |s| s.level));
        } else {
            self.lake = None;
        }
        // Water changes vertex positions each tick but usually keeps its triangles.
        // Compare exact indices and keep the shadow bounded even for large imports.
        let index_offset = topology::dirty_start(
            &mut self.topology,
            &mesh.indices,
            self.indices.size(),
            self.partial_indices,
            self.topology_limit,
        );
        let indices = &mesh.indices[index_offset..];
        let index_offset = (index_offset * size_of::<u32>()) as u64;
        for (buf, data, offset) in [
            (
                &mut self.vertices,
                bytemuck::cast_slice::<_, u8>(&mesh.vertices),
                0,
            ),
            (
                &mut self.indices,
                bytemuck::cast_slice(indices),
                index_offset,
            ),
            (&mut self.glazing, bytemuck::cast_slice(&mesh.glazing), 0),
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
        self.pane_count = mesh.glazing.len() as u32;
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
        if let Some(source) = &mesh.resident {
            if self
                .resident
                .as_ref()
                .is_none_or(|r| !std::sync::Arc::ptr_eq(source, &r.source))
            {
                self.resident = Some(Resident::upload(
                    d,
                    source,
                    self.trace_geometry,
                    self.single_device_models,
                ));
                self.visibility = visibility::Visibility::upload(d, source, self.geometry);
            }
            self.placements
                .extend(mesh.placements.iter().copied().map(Vec3::from));
            let rig = self.resident.as_ref().unwrap();
            let mut bounds = rig.bounds;
            if let Some(controls) = &rig.controls {
                bounds = controls.prepare_selection(
                    q,
                    e,
                    &mesh.palette,
                    bounds,
                    self.visibility.selection.as_mut(),
                );
            }
            if mesh.posed.is_empty() || !mesh.posed_vertices.is_empty() {
                self.rig_bounds = Some(bounds.include(&mesh.vertices[mesh.posed_vertices.clone()]));
            }
        }
        self.prepare_assemblies(d, q, e, mesh);
        self.prepare_lighting(d, q, mesh);
        self.prepare_pairs(d, q, mesh);
        let frame = Prepared {
            shallow: mesh.shallow,
            scene_lighting: SceneLighting {
                strips: mesh.lights.len() as u32,
                fill: u32::from(mesh.lights.iter().any(|l| l.radiance[3] > 0.)),
                vehicles: mesh.road_vehicles.len() as u32,
                sky: mesh.sky as u32,
            },
            rings: mesh.rings,
            study: mesh.study,
            end: mesh.indices.len() as u32,
            water: [mesh.water_indices.start, mesh.water_indices.end],
            needs_water: self.needs_water(mesh),
            instances: mesh.placements.len() as u32,
            alternate_stations: mesh.alternate_stations,
            posed: [mesh.posed.start, mesh.posed.end],
            guide_indices: mesh.guide_indices,
            sun: lighting,
        };
        self.invalidate_resolves();
        self.shadows.invalidate();
        self.prepared = Some(frame);
        self.first_lens_pending = true;
    }

    /// Encode in-place deformation before any lens is submitted. Use the same
    /// command encoder for the compute pass and subsequent draws. Rebuild any
    /// cached binding after a new preparation can resize the vertex buffer.
    /// Fixed topology, material classes and conservative shadow bounds only.
    #[cfg(feature = "compute-vertices")]
    pub fn deform_prepared(&mut self, seconds: f32, encode: impl FnOnce(&Buffer)) {
        let frame = self.prepared.as_mut().expect("prepare before deformation");
        assert!(
            seconds.is_finite()
                && frame.instances == 0
                && self.assemblies.is_empty()
                && frame.study.is_none()
                && self.parts.empty()
        );
        encode(&self.vertices);
        frame.sun.time = seconds;
        self.invalidate_resolves();
        self.shadows.invalidate();
        self.lens_offset = 0;
        self.first_lens_pending = true;
    }

    /// Advance a fixed-layout mesh with unchanged topology and light. Submit
    /// the preceding tick first. Changes to bounds or poses require prepare.
    pub fn refresh_vertices(&mut self, q: &Queue, first: usize, changed: &[crate::Vertex]) -> bool {
        let Some(frame) = self.prepared else {
            return false;
        };
        if frame.instances != 0
            || self.lake.is_some()
            || !self.assemblies.is_empty()
            || frame.study.is_some()
            || !self.parts.empty()
            || self.pair.lateral[3] != 0.
            || first > self.vertex_count
            || changed.len() > self.vertex_count - first
        {
            return false;
        }
        if !changed.is_empty() {
            // A partial update can introduce water. Only a full preparation
            // can establish that the remaining vertices are dry again.
            if !frame.needs_water && changed.iter().any(plan::water_vertex) {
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
        true
    }

    pub fn release_audience(&mut self) {
        self.shadows.release();
        self.views.spare = None;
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
        finish: ViewFinish,
        role: ViewRole,
        secondary: bool,
        viewport: Option<([u32; 2], [u32; 2])>,
        aperture: Option<Mask>,
        anchor: Option<crate::ShellAnchor>,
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
            shallow,
            scene_lighting,
            rings,
            study,
            end,
            water,
            needs_water,
            instances,
            alternate_stations,
            posed,
            guide_indices,
            sun: lighting,
        } = frame;
        let station = if alternate_stations && instances > 1 {
            self.placements
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    a.distance_squared(camera.target)
                        .total_cmp(&b.distance_squared(camera.target))
                })
                .map(|(i, _)| i as u32)
        } else {
            None
        };
        let cacheable = study.is_none() && anchor.is_none();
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
        let view = match study {
            _ if reverse => depth::projection(camera, aspect),
            Some(study) if original => study.projection(camera, aspect),
            _ => camera.matrix(aspect),
        };
        let sun = lighting.direction;
        let center = if lighting.shaft[3] > 0. {
            Vec3::from_slice(&lighting.shaft)
        } else {
            Vec3::new(0., 2., 13.)
        };
        let light = lh::proj::directx::orthographic(-22., 22., -15., 15., 1., 85.)
            * lh::view::look_at_mat4(center + sun * 42., center, Vec3::Y);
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
        let mut uniform = Frame {
            water_plane: shallow.map_or([0.; 4], |p| [p.level, p.crest, 1., 0.]),
            scene_lighting,
            rings,
            centers: self.pair.centers,
            lateral: self.pair.lateral,
            livery: panels.map(|p| p.map_or([0.; 4], |p| [p.rgb[0], p.rgb[1], p.rgb[2], 1.])),
            surface: panels.map(|p| p.map_or([0.; 4], |p| p.surface)),
            detail: panels.map(|p| p.map_or([0.; 4], |p| [p.detail[0], p.detail[1], 0., 0.])),
            equipment_finish: self.equipment_finish,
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
            eye: camera.eye.extend(self.srgb as u8 as f32).to_array(),
            motion: [lighting.time, lighting.speed, 1. / w as f32, 1. / h as f32],
            sun: sun.extend(1. / MAP as f32).to_array(),
        };
        uniform.detail[0][2] = u8::from(self.water_filter) as f32;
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
        // Keep the cache footprint identical to the actual world scissor.
        let margin = if lighting.speed > 0. { 64 } else { 8 };
        let coverage = if let Some(mask) = aperture.filter(|m| m.incoming && lighting.speed == 0.) {
            mask.bounds(w, h, margin)
        } else {
            let x = ((w - sw) / 2).saturating_sub(margin);
            let y = ((h - sh) / 2).saturating_sub(margin);
            [x, y, w - 2 * x, h - 2 * y]
        };
        let key = Resolve::new(uniform, station, coverage);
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
        if let (Some(anchor), Some(rail)) = (anchor, &self.rails[0]) {
            rail.aim(q, e, anchor);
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
        let proxy_only = original
            && instances == 0
            && self.assemblies.is_empty()
            && study.is_some_and(|s| s.proxy_end == end);
        let needs = plan::Needs {
            shadow: lighting_pass.draw && !proxy_only,
            facing: self.capture_environment,
            water: needs_water && !proxy_only,
        };
        for step in needs.steps(reuse) {
            let (label, pass, color, depth) = match step {
                Step::Shadow => ("Prism shadow", &self.shadow, None, Some(lighting_pass.map)),
                Step::Facing => {
                    self.capture_environment = false;
                    self.capture_surfaces(e, water, &faces);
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
                    &self.surface,
                    Some(v.ms_color.as_ref().unwrap_or(&v.image.lit)),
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
                && viewport.is_none()
                && aperture.is_none()
                && anchor.is_none()
                && primary
                && self
                    .composite
                    .as_mut()
                    .is_some_and(|c| c.capture(e, &self.frame, &v.image.develop))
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
                resolve_target: (world && AA > 1).then_some(&v.image.lit),
                ops: Operations {
                    load: if continuation && depth.is_none() {
                        LoadOp::Load
                    } else {
                        LoadOp::Clear(Color::TRANSPARENT)
                    },
                    store: if world && AA > 1 {
                        StoreOp::Discard
                    } else {
                        StoreOp::Store
                    },
                },
            })];
            let timestamp_writes = self
                .adaptive
                .as_mut()
                .and_then(|a| a.mark(label, secondary));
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
                        store: if color.is_none() {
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
                        &v.image.reveal
                    } else {
                        &v.image.develop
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
                r.set_bind_group(1, world_inputs(), &[]);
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
                r.set_bind_group(1, world_inputs(), &[]);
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
                        .is_some_and(|rig| rig.fixed_on_circuit));
            let clip = pass_clip.filter(|_| fixed);
            let mirror = step == Step::Reflection;
            let submerged = step == Step::Refraction;
            let water_pass = WaterPass::for_step(step, shallow);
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
                r.set_vertex_buffer(0, rig.vertices.slice(..));
                let indices = self
                    .visibility
                    .shell
                    .as_ref()
                    .filter(|_| mirror)
                    .unwrap_or(&rig.indices);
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
                self.parts
                    .draw_pass(&mut r, false, pass_clip, water_pass, &faces, pass);
                r.set_vertex_buffer(0, self.vertices.slice(..));
                r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
            }
            // Water only participates in the final colour pass. Keep the
            // spray and receivers appended after it in all passes.
            let [start, stop] = posed;
            let prefix = if instances == 0 { end } else { start };
            if let Some(grit) = self.grit.as_ref().filter(|g| g.count > 0) {
                r.set_vertex_buffer(0, grit.vertices.slice(..));
                r.set_index_buffer(grit.indices.slice(..), IndexFormat::Uint32);
                r.draw_indexed(0..grit.count, 0, 0..1);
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
                        let (drawn, calls) = if let Some(indices) =
                            self.visibility.controls.as_ref().filter(|_| mirror)
                        {
                            controls.bind(&mut r, Some(indices));
                            let count = (indices.size() / 4) as u32;
                            r.draw_indexed(0..count, 0, range.clone());
                            (count, 1)
                        } else if let Some((selection, view)) =
                            self.visibility.selection.as_ref().zip(clip).filter(|_| {
                                world && range.len() == 1 && lighting.bend.is_straight()
                            })
                        {
                            controls.bind(&mut r, None);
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
                    let specialize = lake.uniform_lake && shallow.is_some();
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
            if let Some(left) = &self.rails[0] {
                if let Some(right) = &self.rails[1] {
                    left.draw(&mut r, 0..1, submerged);
                    right.draw(&mut r, 1..2, submerged);
                } else {
                    left.draw(&mut r, 0..2, submerged);
                }
            }
            if world {
                if computed {
                    self.surfels.as_ref().unwrap().draw(&mut r, reverse);
                }
                r.set_pipeline(self.sky.lens(reverse));
                r.set_bind_group(0, lighting_pass.group(&self.sky), &[]);
                r.draw(0..3, 0..1);
            }
            if (world || mirror) && (self.pane_count > 0 || !self.parts.empty()) {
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
                    self.parts
                        .draw_pass(&mut r, true, pass_clip, water_pass, &faces, pane);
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
    let adapter = block_on(Instance::default().request_adapter(&Default::default()))?;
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
            let dynamic = size_of_val(&mesh.vertices[..])
                + size_of_val(&mesh.sheets[..])
                + size_of_val(&mesh.spray[..])
                + size_of_val(&mesh.glazing[..]);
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
