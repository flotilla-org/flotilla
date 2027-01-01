//! Host-owned passes inside one lens. A layer contributes compute work,
//! sun casters, depth-tested HDR geometry and a resolve over the lit image
//! without the renderer knowing its content. See shaders/frame.slang for
//! the uniform at group 0. Layers build their pipelines from [LayerLayouts].
use super::*;

mod upload;

/// Formats a layer's pipelines must match.
#[derive(Clone, Copy, Debug)]
pub struct LayerFormats {
    /// Linear HDR radiance. Alpha is zero for unbounded rays or the negative
    /// inverse clip W under [crate::Sky::Submerged].
    pub color: TextureFormat,
    pub depth: TextureFormat,
    /// Sample count of the world step. Shadow and resolve steps use one.
    pub samples: u32,
}

pub const LAYER_FORMATS: LayerFormats = LayerFormats {
    color: HDR,
    depth: DEPTH,
    samples: AA,
};

/// Group 0 for every layer pipeline. Bind-group compatibility only needs
/// equal layouts, so a layer can exist before any renderer does.
#[derive(Clone)]
pub struct LayerLayouts {
    /// Frame uniform. The only group valid while casting into the sun map.
    pub frame: BindGroupLayout,
    /// Frame uniform, sun map and its comparison sampler.
    pub lit: BindGroupLayout,
}

impl LayerLayouts {
    pub fn new(d: &Device) -> Self {
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let entries = [
            entry(
                0,
                BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            ),
            entry(
                1,
                BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            entry(2, BindingType::Sampler(SamplerBindingType::Comparison)),
        ];
        let layout = |label, entries| {
            d.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        Self {
            frame: layout("Prism layer frame", &entries[..1]),
            lit: layout("Prism layer light", &entries),
        }
    }
}

/// Attachments to preserve for sampling after the world pass.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct SampleInputs {
    pub color: bool,
    pub depth: bool,
}

/// Original samples requested by this layer. A clear depth is 1 forward
/// or 0 reversed. Raw color and depth are absent on single-sample targets.
#[derive(Default, Clone, Copy)]
pub struct WorldSamples<'a> {
    pub color: Option<&'a TextureView>,
    pub depth: Option<&'a TextureView>,
    /// RG16Float at the internal lens size. Red is nearest reciprocal axial
    /// distance. Green averages that reciprocal across all samples, counting
    /// clear as zero. Units are inverse world units along a perspective lens.
    /// Depth-tested transparent fragments without depth writes do not contribute.
    pub axial: Option<&'a TextureView>,
}

/// What one lens knows when it asks a layer for work.
pub struct Lens<'a> {
    pub device: &'a Device,
    /// Queue writes precede every pass in the next submission. For a value
    /// that differs between lenses use [Self::stage_uniform] or distinct buffers.
    pub queue: &'a Queue,
    pub camera: Camera,
    pub view_projection: glam::Mat4,
    pub sun: crate::Sun,
    pub medium: crate::MediumProfile,
    /// Internal extent. It can differ from the output under a GPU budget.
    pub size: [u32; 2],
    /// Greater depth is nearer. Pipelines must match this per lens.
    pub reversed: bool,
    /// Original world attachments during a requesting resolve. These precede
    /// every post effect, even when the colour input has already been edited.
    pub samples: WorldSamples<'a>,
    /// First lens of a prepared snapshot. Use snapshot for view-independent work.
    pub first: bool,
    pub frame: &'a BindGroup,
    pub lit: &'a BindGroup,
    pub(super) water: Option<(&'a Buffer, &'a Buffer, [u32; 2])>,
}

impl Lens<'_> {
    /// Draw the prepared mesh's water triangles again with a layer pipeline.
    /// Slot zero uses [crate::Vertex] in mesh coordinates, before any course
    /// deformation. Only the dynamic sheet is included. Resident assemblies
    /// and procedural oceans outside this range are not part of this draw.
    /// Returns false without changing bindings if the sheet is absent.
    pub fn draw_water(&self, pass: &mut RenderPass<'_>) -> bool {
        let Some((vertices, indices, [start, end])) = self.water else {
            return false;
        };
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(start..end, 0, 0..1);
        true
    }
}

/// Command encoder that names every pass for the optional pass clock.
pub struct LayerEncoder<'a> {
    // The frame meter needs just the opening edge. Do not spend one pair
    // per mip or bloom pass. A stock pass supplies the end of the interval.
    pub(super) opening: Option<&'a mut adaptive::Adaptive>,
    #[cfg(feature = "pass-timing")]
    pub(super) secondary: bool,
    pub encoder: &'a mut CommandEncoder,
    #[cfg(feature = "pass-timing")]
    pub(super) timing: Option<&'a mut crate::timing::Timing>,
}

impl LayerEncoder<'_> {
    pub fn compute(&mut self, label: &'static str) -> ComputePass<'_> {
        let timestamp_writes = self.opening.take().and_then(|a| a.mark(label));
        #[cfg(feature = "pass-timing")]
        let timestamp_writes = timestamp_writes.or_else(|| {
            self.timing
                .as_mut()
                .map(|t| t.mark(label, self.secondary, false, None))
        });
        let timestamp_writes = timestamp_writes.map(|w| ComputePassTimestampWrites {
            query_set: w.query_set,
            beginning_of_pass_write_index: w.beginning_of_pass_write_index,
            end_of_pass_write_index: w.end_of_pass_write_index,
        });
        self.encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some(label),
            timestamp_writes,
        })
    }

    /// One colour target without depth. `clear` replaces its content.
    pub fn draw(
        &mut self,
        label: &'static str,
        view: &TextureView,
        clear: Option<Color>,
    ) -> RenderPass<'_> {
        let timestamp_writes = self.opening.take().and_then(|a| a.mark(label));
        #[cfg(feature = "pass-timing")]
        let timestamp_writes = timestamp_writes.or_else(|| {
            self.timing
                .as_mut()
                .map(|t| t.mark(label, self.secondary, false, None))
        });
        self.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some(label),
            timestamp_writes,
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: clear.map_or(LoadOp::Load, LoadOp::Clear),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        })
    }
}

/// Indexed Prism vertices rendered by the stock pipeline, including shadow
/// and planar passes. The renderer owns clipping and restores both buffers.
pub struct Solid<'a> {
    pub vertices: &'a Buffer,
    pub indices: &'a Buffer,
    pub count: u32,
}

/// A single-sample stock water capture. Positions and heights are in world
/// space. Use the capture fields or clip_plane() with the compact lens.
/// Only the full frame contains waterPlane.xy (level and crest allowance).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlanarCapture {
    /// Reflect vertex Y and the shading eye about level (2 * level - y).
    /// Reflection flips winding. Write linear HDR with opaque alpha.
    Reflection { level: f32 },
    /// Project normally. Write linear HDR with signed depth (level - y)
    /// in alpha. The upper clip limit includes the configured crest allowance.
    Refraction { level: f32, limit: f32 },
}

impl PlanarCapture {
    /// Keep fragments where dot(plane, float4(original_world_position, 1)) >= 0.
    pub fn clip_plane(self) -> glam::Vec4 {
        match self {
            Self::Reflection { level } => Vec3::Y.extend(-level),
            Self::Refraction { limit, .. } => (-Vec3::Y).extend(limit),
        }
    }
}

/// One token per cacheable layer instance. Moving a layer preserves its
/// identity. A replacement starts with a distinct token even at the same address.
#[derive(Default, Debug)]
pub struct LayerGeneration {
    identity: std::sync::Arc<()>,
    revision: u64,
}

impl LayerGeneration {
    /// Call before composing after any change to the layer's output.
    pub fn advance(&mut self) {
        if let Some(next) = self.revision.checked_add(1) {
            self.revision = next;
        } else {
            *self = Self::default();
        }
    }
}

#[derive(Default)]
struct Entry {
    // Retaining the allocation prevents address reuse after a layer is dropped.
    generation: Option<(std::sync::Arc<()>, u64)>,
    resolve: Option<ResolvePlan>,
    sky: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ResolvePlan {
    pub display_linear: bool,
    pub samples: SampleInputs,
    pub axial: bool,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: Vec<Entry>,
}

impl Cache {
    // Freeze attachment requests even for unversioned layers. A later compute
    // or draw must not change which images are read or swapped this lens.
    pub fn update(&mut self, layers: &mut [&mut dyn Layer]) -> bool {
        let mut changed = self.entries.len() != layers.len();
        self.entries.resize_with(layers.len(), Entry::default);
        for (slot, layer) in self.entries.iter_mut().zip(layers) {
            let resolve = layer.resolver().map(|pass| ResolvePlan {
                display_linear: pass.display_linear_output(),
                samples: pass.sample_inputs(),
                axial: pass.axial_depth(),
            });
            let sky = layer.fills_sky();
            changed |= slot.resolve != resolve || slot.sky != sky;
            slot.resolve = resolve;
            slot.sky = sky;
            let Some(generation) = layer.generation() else {
                changed |= slot.generation.take().is_some();
                continue;
            };
            if slot
                .generation
                .as_ref()
                .is_some_and(|(identity, revision)| {
                    std::sync::Arc::ptr_eq(identity, &generation.identity)
                        && *revision == generation.revision
                })
            {
                continue;
            }
            slot.generation = Some((generation.identity.clone(), generation.revision));
            changed = true;
        }
        changed
    }

    pub fn resolves(&self) -> impl Iterator<Item = (usize, ResolvePlan)> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| slot.resolve.map(|plan| (i, plan)))
    }

    pub fn cacheable(&self) -> bool {
        self.entries.iter().all(|slot| slot.generation.is_some())
    }
}

/// One vehicle flank in the stock facing atlas. The projection maps a
/// 5 m × 2.5 m rectangle to a 640 × 320 viewport. Depth runs from zero
/// 2 m towards the other lane to one 2 m behind this lane's centre.
#[derive(Clone, Copy, Debug)]
pub struct FacingCapture {
    /// Index in the prepared scene's facing pairs.
    pub pair: usize,
    /// Zero or one, in the pair's lateral order.
    pub lane: usize,
    pub view_projection: glam::Mat4,
}

/// Every method defaults to no work. Use solid for geometry that needs the
/// stock material and capture passes. Custom shadow and world draws follow
/// stock geometry, before the sky. Use planar to opt into water captures.
pub trait Layer {
    /// Return false only when this layer supplies no additional consumers
    /// of the stock planar textures (including solids and instances) and
    /// allows planar callbacks to be omitted when all receivers are hidden.
    fn may_sample_water(&self) -> bool {
        true
    }

    /// Opt into reuse of the final HDR image on a held snapshot. Every layer
    /// must opt in. A hit skips compute, draw and resolve. Snapshot still runs
    /// once per preparation. Return a dedicated token and advance it before
    /// composition when inputs change, including external textures and clocks.
    /// Output must depend only on the versioned inputs, camera and frame,
    /// never on lens.first or invocation count. Keep the stack and its version
    /// stable through a composition. Reprepare for new snapshot work.
    fn generation(&self) -> Option<&LayerGeneration> {
        None
    }
    /// Once per new snapshot, before the first lens. Keep the same layers
    /// attached through all observers of that snapshot.
    fn snapshot(&mut self, _queue: &Queue, _e: &mut LayerEncoder<'_>) {}
    fn solid(&self) -> Option<Solid<'_>> {
        None
    }
    /// Submit stock solids after the surface, with a pose buffer (13 floats
    /// per instance, see render/parts.rs) and an instance range. The renderer
    /// binds the pipeline for shadow, water and colour. During refraction
    /// (submerged) omit geometry known to be entirely above the water.
    fn instances(
        &self,
        _submerged: bool,
        _submit: &mut dyn FnMut(Solid<'_>, &Buffer, std::ops::Range<u32>),
    ) {
    }
    /// Correct a reveal's incoming view on the GPU before any layer computes.
    /// Write only the view-projection and inverse (first 128 bytes of frame).
    /// The first layer accepting the anchor owns this correction.
    fn aim(
        &mut self,
        _d: &Device,
        _q: &Queue,
        _e: &mut CommandEncoder,
        _frame: &Buffer,
        _anchor: crate::ShellAnchor,
    ) -> bool {
        false
    }
    /// Before any pass of this lens. A split or reveal can call this twice
    /// before submission. Use [Lens::stage_uniform] for per-lens constants.
    fn compute(&mut self, _lens: &Lens<'_>, _e: &mut LayerEncoder<'_>) {}
    /// Depth only. Runs once per snapshot, so casters can't depend on a lens.
    fn shadow(&self, _lens: &Lens<'_>, _pass: &mut RenderPass<'_>) {}
    /// Called after stock solids for each active water capture, including
    /// open sea (level zero). Select variants and clip in the shader per
    /// [PlanarCapture::clip_plane].
    /// Bind the ordinary lens frame and use its current camera after any GPU
    /// corrections. Match lens.reversed and use one sample for colour and depth.
    /// The facing atlas is separate. Supplying a Solid already captures it in water.
    fn planar(&self, _lens: &Lens<'_>, _capture: PlanarCapture, _pass: &mut RenderPass<'_>) {}
    /// Opt into the facing atlas. Active casters refresh it on every
    /// uncached draw, even for a held snapshot. Keep stable during a draw.
    fn casts_facing(&self) -> bool {
        false
    }
    /// After stock geometry, once per active flank if [Layer::casts_facing].
    /// Select the pair and lane that own the caster. Use snapshot geometry
    /// independent of lens visibility. Bind a single-sample pipeline with
    /// forward LessEqual depth writes and LAYER_FORMATS colour and depth.
    /// Write linear radiance in RGB and 4 * (1 - fragment depth) in alpha.
    /// The lower atlas stores wave normals, height and foam for hull shading.
    /// To reflect an object in the sea, implement [Layer::planar].
    fn facing(&self, _capture: FacingCapture, _pass: &mut RenderPass<'_>) {}
    /// Multisampled HDR colour and depth.
    fn world(&self, _lens: &Lens<'_>, _pass: &mut RenderPass<'_>) {}
    /// The layer fills all background samples in its world draw. Suppress
    /// the final stock sky so this layer can preserve the clear depth.
    fn fills_sky(&self) -> bool {
        false
    }
    /// Supply a complete image replacement for this lens. Return `Some(self)`
    /// for a layer implementing [Resolve], or delegate to a contained pass.
    /// This query must be side-effect free and stable through the draw.
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        None
    }
}

/// Optional final pass supplied by [Layer::resolver]. Prism plans attachment
/// storage before drawing and swaps the lit image after each active pass.
pub trait Resolve {
    /// The last active resolve may supply finished, display-linear RGB.
    /// This bypasses lighting effects, grading and tone mapping in develop.
    /// Crop, aperture, MSAA resolve and target encoding still apply. An
    /// intermediate resolve always feeds the next layer as-is.
    fn display_linear_output(&self) -> bool {
        false
    }
    /// Request original samples for resolve. Each stored attachment can
    /// incur an additional tile write. Keep this stable for the whole draw.
    fn sample_inputs(&self) -> SampleInputs {
        SampleInputs::default()
    }
    /// Request [WorldSamples::axial] during resolve. One pass serves all
    /// requesters for a lens, independently of colour and raw sample access.
    fn axial_depth(&self) -> bool {
        false
    }
    /// Read the lit image, write a complete replacement.
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    );
}

/// Bindings that live as long as the renderer's frame and primary sun map.
pub(super) struct Groups {
    layouts: LayerLayouts,
    pub frame: BindGroup,
    lit: BindGroup,
}

impl Groups {
    pub fn new(d: &Device, frame: &Buffer, map: &TextureView, sampler: &Sampler) -> Self {
        let layouts = LayerLayouts::new(d);
        Self {
            frame: d.create_bind_group(&BindGroupDescriptor {
                label: Some("Prism layer frame"),
                layout: &layouts.frame,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                }],
            }),
            lit: Self::light(d, &layouts, frame, map, sampler),
            layouts,
        }
    }

    fn light(
        d: &Device,
        layouts: &LayerLayouts,
        frame: &Buffer,
        map: &TextureView,
        sampler: &Sampler,
    ) -> BindGroup {
        d.create_bind_group(&BindGroupDescriptor {
            label: Some("Prism layer light"),
            layout: &layouts.lit,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: frame.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(map),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// An alternate station owns a different sun map for this lens only.
    pub fn lit(
        &self,
        d: &Device,
        frame: &Buffer,
        alternate: Option<&TextureView>,
        sampler: &Sampler,
    ) -> BindGroup {
        alternate.map_or_else(
            || self.lit.clone(),
            |map| Self::light(d, &self.layouts, frame, map, sampler),
        )
    }
}

/// Orthographic sun frustum for scenes away from the stock stage. The centre
/// snaps to the shadow texel grid, so a travelling focus doesn't shimmer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowVolume {
    pub center: Vec3,
    /// Half width, half height and half depth along the light, in metres.
    pub half: Vec3,
}

impl ShadowVolume {
    pub(super) fn matrix(self, sun: Vec3, side: u32) -> glam::Mat4 {
        let basis = Space::Left.view(sun, Vec3::ZERO);
        let texel = 2. * self.half.truncate() / side as f32;
        let mut c = basis.transform_point3(self.center);
        c.x = (c.x / texel.x).round() * texel.x;
        c.y = (c.y / texel.y).round() * texel.y;
        let center = basis.inverse().transform_point3(c);
        lh::proj::directx::orthographic(
            -self.half.x,
            self.half.x,
            -self.half.y,
            self.half.y,
            1.,
            1. + 2. * self.half.z,
        ) * Space::Left.view(center + sun * (1. + self.half.z), center)
    }
}

#[test]
fn polar_sun_keeps_both_shadow_maps_centered() {
    let center = Vec3::new(2., -40., 7.);
    let volume = ShadowVolume {
        center,
        half: Vec3::splat(16.),
    };
    for sun in [Vec3::Y, -Vec3::Y] {
        // Stock eye distance is 42 with near/far 1 and 85.
        for (matrix, depth) in [
            (stock_shadow(center, sun), 41. / 84.),
            (volume.matrix(sun, MAP), 0.5),
        ] {
            assert!(matrix.inverse().is_finite());
            assert!(matrix
                .project_point3(center)
                .abs_diff_eq(Vec3::Z * depth, 1e-5));
            assert!(matrix.project_point3(center + sun).z < depth);
        }
    }
}

#[test]
fn shadow_volume_contains_its_centre_and_moves_in_whole_texels() {
    let sun = Vec3::new(-0.4, 0.7, 0.3).normalize();
    let at = |x: f32| ShadowVolume {
        center: Vec3::new(x, -40., 7.),
        half: Vec3::new(24., 24., 40.),
    };
    let fixed = Vec3::new(3., -42., 5.);
    for side in [512, 1024, MAP, 4096] {
        let mut last = at(0.).matrix(sun, side).project_point3(fixed);
        assert!((at(0.).matrix(sun, side).project_point3(at(0.).center).z - 0.5).abs() < 0.01);
        for i in 1..50 {
            let m = at(i as f32 * 0.137).matrix(sun, side);
            let p = m.project_point3(fixed);
            let step = (p - last).truncate() * side as f32 * 0.5;
            assert!((step - step.round()).abs().max_element() < 0.03, "{step}");
            last = p;
        }
    }
}

#[test]
#[ignore = "needs GPU timestamp queries"]
fn layer_work_opens_one_budget_interval_even_with_many_passes() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))
    .unwrap();
    let image = d
        .create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: HDR,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());
    for (draw_first, scope, expected) in [
        (true, None, 2),
        (false, None, 2),
        (false, Some(crate::MeterScope::World), 0),
    ] {
        let mut budget = adaptive::Adaptive::new(&d, &q, 60, scope, false).unwrap();
        let mut e = d.create_command_encoder(&Default::default());
        budget.begin(&d, &mut e);
        {
            let mut passes = LayerEncoder {
                encoder: &mut e,
                opening: Some(&mut budget),
                #[cfg(feature = "pass-timing")]
                secondary: false,
                #[cfg(feature = "pass-timing")]
                timing: None,
            };
            if draw_first {
                drop(passes.draw("first draw", &image, Some(Color::BLACK)));
            }
            for _ in 0..70 {
                drop(passes.compute("layer compute"));
            }
        }
        let next = budget.mark("Prism world").unwrap();
        assert_eq!(next.beginning_of_pass_write_index, Some(expected));
        q.submit([e.finish()]);
        d.poll(PollType::wait_indefinitely()).unwrap();
    }
}

// Translate the legacy mesh submission into layers. An external host may
// supply these directly instead. Keep GPU allocations across empty frames.
#[derive(Default)]
pub(super) struct Builtins {
    pub rails: crate::RailLayer,
    gravel: Option<grit::GravelLayer>,
}

impl Builtins {
    pub fn prepare(&mut self, d: &Device, q: &Queue, mesh: &Mesh) {
        if !mesh.environment.gravel.anchors.is_empty() || self.gravel.is_some() {
            self.gravel
                .get_or_insert_with(|| grit::GravelLayer::new(d, q))
                .prepare(q, &mesh.environment.gravel);
        }
    }

    pub fn active(&mut self) -> impl Iterator<Item = &mut dyn Layer> {
        self.gravel
            .iter_mut()
            .filter(|g| g.count > 0)
            .map(|g| g as &mut dyn Layer)
            .chain(
                self.rails
                    .active()
                    .then_some(&mut self.rails as &mut dyn Layer),
            )
    }
}

#[cfg(test)]
mod planar_test;

#[cfg(test)]
mod authored_depth;
#[cfg(test)]
mod cache_test;
#[cfg(test)]
mod motion_test;

#[test]
#[ignore = "needs GPU timestamp queries"]
fn retained_camera_opens_a_new_primary_interval_without_new_geometry() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))
    .unwrap();
    let format = TextureFormat::Rgba8Unorm;
    let target = target_view(&d, 64, 32, format, 1, TextureUsages::COPY_SRC);
    let mut renderer = Renderer::new(&d, format);
    let sun = crate::Sun {
        direction: Vec3::Y,
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mesh = Mesh::default();
    for scope in [crate::MeterScope::World, crate::MeterScope::Primary] {
        renderer.meter_only = Some(scope);
        assert!(renderer.set_budget(&d, &q, Some(60)));
        let before = renderer.prepare_count();
        let mut sampled = false;
        for tick in 1..=12 {
            let mut e = d.create_command_encoder(&Default::default());
            if tick == 1 {
                renderer.prepare(&d, &q, &mut e, &mesh, sun);
            }
            renderer.begin_retained_budget(&d, &mut e);
            let camera = Camera {
                eye: Vec3::new(tick as f32 * 0.1, 3., -5.),
                target: Vec3::ZERO,
                fov_y: 0.9,
            };
            assert!(renderer.redraw(&d, &q, &mut e, &target, [64, 32], camera, false));
            // The next observer in this same group must still be excluded.
            assert!(renderer
                .adaptive
                .as_mut()
                .unwrap()
                .mark("Prism world")
                .is_none());
            sampled |= renderer.tag_budget(tick) > 1;
            renderer.finish_observers();
            q.submit([e.finish()]);
            d.poll(PollType::wait_indefinitely()).unwrap();
        }
        assert_eq!(renderer.prepare_count(), before + 1);
        assert!(sampled, "no retained camera timing for {scope:?}");
    }
}
