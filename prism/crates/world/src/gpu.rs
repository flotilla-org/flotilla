//! Short forms for the wgpu objects that host layers build. Pipelines get
//! Prism's formats, vertex layout and sample counts from their [Stage].
//! Layouts are explicit, so one group serves every pipeline that reads the
//! same resources. Anything unusual can still use wgpu directly.
use crate::{Vertex, LAYER_FORMATS};
use wgpu::*;

/// What one binding holds.
#[derive(Clone, Copy, Debug)]
pub enum Slot {
    Uniform,
    /// Storage buffer, read only.
    Read,
    /// Storage buffer, read and write.
    Write,
    /// Filterable 2D image.
    Image,
    /// Filterable 2D array.
    Images,
    /// Multisampled image, such as those in [crate::WorldSamples].
    Samples(TextureSampleType),
    /// Single-sample 2D texture, including depth and unfilterable data.
    Texel(TextureSampleType),
    /// Rgba16Float storage image, write only.
    Store,
    /// Filtering sampler.
    Filter,
}

pub fn layout(
    d: &Device,
    label: &str,
    stages: ShaderStages,
    slots: &[(u32, Slot)],
) -> BindGroupLayout {
    let buffer = |ty| BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let image = |view_dimension| BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension,
        multisampled: false,
    };
    let entries: Vec<_> = slots
        .iter()
        .map(|&(binding, slot)| BindGroupLayoutEntry {
            binding,
            visibility: stages,
            count: None,
            ty: match slot {
                Slot::Uniform => buffer(BufferBindingType::Uniform),
                Slot::Read => buffer(BufferBindingType::Storage { read_only: true }),
                Slot::Write => buffer(BufferBindingType::Storage { read_only: false }),
                Slot::Samples(sample_type) | Slot::Texel(sample_type) => BindingType::Texture {
                    sample_type,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: matches!(slot, Slot::Samples(_)),
                },
                Slot::Image => image(TextureViewDimension::D2),
                Slot::Images => image(TextureViewDimension::D2Array),
                Slot::Store => BindingType::StorageTexture {
                    access: StorageTextureAccess::WriteOnly,
                    format: TextureFormat::Rgba16Float,
                    view_dimension: TextureViewDimension::D2,
                },
                Slot::Filter => BindingType::Sampler(SamplerBindingType::Filtering),
            },
        })
        .collect();
    d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

pub fn group(
    d: &Device,
    layout: &BindGroupLayout,
    entries: &[(u32, BindingResource<'_>)],
) -> BindGroup {
    let entries: Vec<_> = entries
        .iter()
        .map(|(binding, resource)| BindGroupEntry {
            binding: *binding,
            resource: resource.clone(),
        })
        .collect();
    d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

pub fn view(v: &TextureView) -> BindingResource<'_> {
    BindingResource::TextureView(v)
}

pub fn module(d: &Device, label: &str, source: &'static str) -> ShaderModule {
    d.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(source.into()),
    })
}

fn pipeline_layout(d: &Device, label: &str, groups: &[Option<&BindGroupLayout>]) -> PipelineLayout {
    d.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: groups,
        immediate_size: 0,
    })
}

pub fn compute(
    d: &Device,
    module: &ShaderModule,
    entry: &str,
    groups: &[Option<&BindGroupLayout>],
) -> ComputePipeline {
    d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(entry),
        layout: Some(&pipeline_layout(d, entry, groups)),
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

/// Depth bias that suits metre-scale casters.
pub const SUN_BIAS: DepthBiasState = DepthBiasState {
    constant: 2,
    slope_scale: 1.4,
    clamp: 0.,
};

/// Where a pipeline draws, and how it combines with what is there. Use
/// [draw_with_lens_depth] for World and Glaze on a [crate::Lens::reversed] lens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// Opaque, on Prism's multisampled colour and depth.
    World,
    /// Single-sample geometry in a reflection or refraction with the lens depth convention.
    Planar,
    /// Premultiplied over [Stage::World]. Tests depth without writing it and
    /// keeps the inverse depth already in alpha.
    Glaze,
    /// Forward sun map. Use [sun_cutout] for coverage without a colour attachment.
    Sun(DepthBiasState),
    /// Replaces a whole single-sample HDR image. No depth.
    Cover,
    /// Replace a single-sample data attachment with a specific format.
    CoverTo(TextureFormat),
    /// Premultiplied over a single-sample HDR image. Keeps its alpha.
    Over,
    /// Adds to the chosen channels.
    Add(ColorWrites),
    /// Weighs source against target by the pass's blend constant.
    Mix,
}

/// Position and normal of a [Vertex].
pub const VERTICES: VertexBufferLayout<'static> = VertexBufferLayout {
    array_stride: size_of::<Vertex>() as u64,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32x4],
};

/// A render pipeline for `stage`. Without `vertices` the vertex entry
/// generates its own positions.
pub fn draw(
    d: &Device,
    module: &ShaderModule,
    vs: &str,
    fs: Option<&str>,
    stage: Stage,
    vertices: Option<VertexBufferLayout<'_>>,
    groups: &[Option<&BindGroupLayout>],
) -> RenderPipeline {
    draw_with_raster(
        d,
        module,
        vs,
        fs,
        stage,
        vertices,
        groups,
        Raster::default(),
    )
}

/// Triangle rasterization for a layer pipeline. Default matches [draw].
#[derive(Clone, Copy, Debug, Default)]
pub struct Raster {
    pub cull: Option<Face>,
    /// Only applied to the World depth target. Sun supplies its own bias.
    pub world_bias: DepthBiasState,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_with_raster(
    d: &Device,
    module: &ShaderModule,
    vs: &str,
    fs: Option<&str>,
    stage: Stage,
    vertices: Option<VertexBufferLayout<'_>>,
    groups: &[Option<&BindGroupLayout>],
    raster: Raster,
) -> RenderPipeline {
    draw_with_lens_depth(d, module, vs, fs, stage, vertices, groups, raster, false)
}

/// Create the World or Glaze variant matching a lens's reversed flag.
/// Supply any raster bias in the chosen depth convention. The sun map
/// always uses forward depth, independent of camera projections.
#[allow(clippy::too_many_arguments)]
pub fn draw_with_lens_depth(
    d: &Device,
    module: &ShaderModule,
    vs: &str,
    fs: Option<&str>,
    stage: Stage,
    vertices: Option<VertexBufferLayout<'_>>,
    groups: &[Option<&BindGroupLayout>],
    raster: Raster,
    reversed: bool,
) -> RenderPipeline {
    pipeline(
        d,
        module,
        vs,
        fs.map(Fragment::Color),
        stage,
        vertices,
        groups,
        raster,
        reversed,
    )
}

/// Sun depth with alpha testing and no colour target. The fragment entry
/// must return no colour and discard the uncovered samples.
pub fn sun_cutout(
    d: &Device,
    module: &ShaderModule,
    vs: &str,
    coverage: &str,
    vertices: Option<VertexBufferLayout<'_>>,
    groups: &[Option<&BindGroupLayout>],
    bias: DepthBiasState,
) -> RenderPipeline {
    pipeline(
        d,
        module,
        vs,
        Some(Fragment::Coverage(coverage)),
        Stage::Sun(bias),
        vertices,
        groups,
        Raster::default(),
        false,
    )
}

enum Fragment<'a> {
    Color(&'a str),
    Coverage(&'a str),
}

#[allow(clippy::too_many_arguments)]
fn pipeline(
    d: &Device,
    module: &ShaderModule,
    vs: &str,
    fs: Option<Fragment<'_>>,
    stage: Stage,
    vertices: Option<VertexBufferLayout<'_>>,
    groups: &[Option<&BindGroupLayout>],
    raster: Raster,
    reversed: bool,
) -> RenderPipeline {
    let over = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::OneMinusSrcAlpha,
        operation: BlendOperation::Add,
    };
    let sum = BlendComponent {
        dst_factor: BlendFactor::One,
        ..over
    };
    let mix = BlendComponent {
        src_factor: BlendFactor::Constant,
        dst_factor: BlendFactor::OneMinusConstant,
        operation: BlendOperation::Add,
    };
    let (blend, write_mask) = match stage {
        Stage::Over | Stage::Glaze => (
            Some(BlendState {
                color: over,
                alpha: over,
            }),
            ColorWrites::COLOR,
        ),
        Stage::Add(mask) => (
            Some(BlendState {
                color: sum,
                alpha: sum,
            }),
            mask,
        ),
        Stage::Mix => (
            Some(BlendState {
                color: mix,
                alpha: mix,
            }),
            ColorWrites::ALL,
        ),
        Stage::World | Stage::Planar | Stage::Sun(_) | Stage::Cover | Stage::CoverTo(_) => {
            (None, ColorWrites::ALL)
        }
    };
    let depth = match stage {
        Stage::World | Stage::Planar => Some((true, raster.world_bias)),
        Stage::Glaze => Some((false, DepthBiasState::default())),
        Stage::Sun(bias) => Some((true, bias)),
        Stage::Cover | Stage::CoverTo(_) | Stage::Over | Stage::Add(_) | Stage::Mix => None,
    };
    let targets = [Some(ColorTargetState {
        format: if let Stage::CoverTo(format) = stage {
            format
        } else {
            LAYER_FORMATS.color
        },
        blend,
        write_mask,
    })];
    let buffers = [vertices.clone()];
    d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(vs),
        layout: Some(&pipeline_layout(d, vs, groups)),
        vertex: VertexState {
            module,
            entry_point: Some(vs),
            buffers: vertices.as_ref().map_or(&[], |_| &buffers),
            compilation_options: Default::default(),
        },
        primitive: PrimitiveState {
            cull_mode: raster.cull,
            ..Default::default()
        },
        depth_stencil: depth.map(|(write, bias)| DepthStencilState {
            format: LAYER_FORMATS.depth,
            depth_write_enabled: Some(write),
            depth_compare: Some(
                if reversed && matches!(stage, Stage::World | Stage::Glaze | Stage::Planar) {
                    CompareFunction::GreaterEqual
                } else {
                    CompareFunction::LessEqual
                },
            ),
            stencil: Default::default(),
            bias,
        }),
        multisample: MultisampleState {
            count: if matches!(stage, Stage::World | Stage::Glaze) {
                LAYER_FORMATS.samples
            } else {
                1
            },
            ..Default::default()
        },
        fragment: fs.map(|kind| {
            let (entry, outputs) = match kind {
                Fragment::Color(entry) => (entry, targets.as_slice()),
                Fragment::Coverage(entry) => (entry, &[][..]),
            };
            FragmentState {
                module,
                entry_point: Some(entry),
                targets: outputs,
                compilation_options: Default::default(),
            }
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// An empty buffer that the queue can write.
pub fn buffer(d: &Device, label: &str, size: u64, usage: BufferUsages) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: usage | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// A buffer created with its contents.
pub fn filled(d: &Device, label: &str, usage: BufferUsages, contents: &[u8]) -> Buffer {
    use util::DeviceExt;
    d.create_buffer_init(&util::BufferInitDescriptor {
        label: Some(label),
        usage,
        contents,
    })
}

pub struct Image {
    pub texture: Texture,
    pub view: TextureView,
}

/// A linear HDR image that shaders can sample.
pub fn image(
    d: &Device,
    label: &str,
    size: [u32; 2],
    layers: u32,
    mips: u32,
    usage: TextureUsages,
) -> Image {
    let texture = d.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: layers,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba16Float,
        usage: usage | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&TextureViewDescriptor {
        dimension: Some(if layers > 1 {
            TextureViewDimension::D2Array
        } else {
            TextureViewDimension::D2
        }),
        ..Default::default()
    });
    Image { texture, view }
}

/// One mip of one array layer.
pub fn slice(texture: &Texture, layer: u32, mip: u32) -> TextureView {
    texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2),
        base_array_layer: layer,
        array_layer_count: Some(1),
        base_mip_level: mip,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// First vertex of a cell's second triangle. A cyclic rotation keeps
/// winding but can change flat interpolation and raster precision.
#[derive(Clone, Copy)]
pub enum SecondCorner {
    TopRight,
    BottomLeft,
}

/// Row-major indexed quads for a procedural vertex shader. The shader
/// maps vertex ID to (id % (columns + 1), id / (columns + 1)).
pub struct GridIndices {
    index: Buffer,
    count: u32,
}

impl GridIndices {
    pub fn new(d: &Device, columns: u32, rows: u32, corner: SecondCorner) -> Self {
        let indices = grid_indices(columns, rows, corner);
        Self {
            index: filled(
                d,
                "Grid",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&indices),
            ),
            count: indices.len() as u32,
        }
    }

    /// Bind once when several pipelines draw the same grid in one pass.
    pub fn bind(&self, pass: &mut RenderPass<'_>) -> std::ops::Range<u32> {
        pass.set_index_buffer(self.index.slice(..), IndexFormat::Uint32);
        0..self.count
    }

    pub fn draw(&self, pass: &mut RenderPass<'_>, instances: std::ops::Range<u32>) {
        let indices = self.bind(pass);
        pass.draw_indexed(indices, 0, instances);
    }
}

fn grid_indices(columns: u32, rows: u32, corner: SecondCorner) -> Vec<u32> {
    assert!(columns > 0 && rows > 0, "grid needs at least one cell");
    let count = columns
        .checked_mul(rows)
        .and_then(|n| n.checked_mul(6))
        .expect("grid exceeds indexed draw range");
    let mut indices = Vec::with_capacity(count as usize);
    for y in 0..rows {
        for x in 0..columns {
            let a = y * (columns + 1) + x;
            let b = a + columns + 1;
            indices.extend_from_slice(&[a, a + 1, b]);
            indices.extend_from_slice(&match corner {
                SecondCorner::TopRight => [a + 1, b + 1, b],
                SecondCorner::BottomLeft => [b, a + 1, b + 1],
            });
        }
    }
    indices
}

#[test]
fn grid_preserves_row_stride_and_provoking_vertices() {
    use SecondCorner::*;
    let a = grid_indices(2, 3, TopRight);
    let b = grid_indices(2, 3, BottomLeft);
    assert_eq!(&a[6..18], &[1, 2, 4, 2, 5, 4, 3, 4, 6, 4, 7, 6]);
    assert_eq!(&b[6..18], &[1, 2, 4, 4, 2, 5, 3, 4, 6, 6, 4, 7]);
    assert_eq!(a.len(), 36);
    assert_eq!(&b[30..], &[7, 8, 10, 10, 8, 11]);
}

/// Reusable per-extent scratch, shared sequentially across lenses. This is
/// transient storage, not camera history. Overwrite before every read.
/// With two different sizes, preserve the first while drawing the second.
/// The second slot expires after a prepared frame with no other size.
pub struct LensScratch<T> {
    primary: Option<([u32; 2], T)>,
    other: Option<([u32; 2], T)>,
    used_other: bool,
}

impl<T> Default for LensScratch<T> {
    fn default() -> Self {
        Self {
            primary: None,
            other: None,
            used_other: false,
        }
    }
}

impl<T> LensScratch<T> {
    /// Immediately drop slots for all sizes except the surviving extent,
    /// even when that lens was drawn second. Returns the number dropped.
    pub fn retain_extent(&mut self, size: [u32; 2]) -> usize {
        let count = usize::from(self.primary.is_some()) + usize::from(self.other.is_some());
        self.primary = self
            .primary
            .take()
            .filter(|v| v.0 == size)
            .or_else(|| self.other.take().filter(|v| v.0 == size));
        self.other = None;
        self.used_other = false;
        count - usize::from(self.primary.is_some())
    }

    /// Pass Lens::first and the actual attachment extent. Use a separate
    /// cache per device and format. Drop the cache to release both slots.
    pub fn get(&mut self, first: bool, size: [u32; 2], create: impl FnOnce() -> T) -> &T {
        let matches = |v: &([u32; 2], T)| v.0 == size;
        if first {
            if self.other.as_ref().is_some_and(matches) {
                std::mem::swap(&mut self.primary, &mut self.other);
            }
            if !std::mem::take(&mut self.used_other) {
                self.other = None;
            }
        }
        let slot = if first || self.primary.is_none() || self.primary.as_ref().is_some_and(matches)
        {
            &mut self.primary
        } else {
            self.used_other = true;
            &mut self.other
        };
        if !slot.as_ref().is_some_and(matches) {
            *slot = Some((size, create()));
        }
        &slot.as_ref().unwrap().1
    }
}

#[test]
fn mixed_extents_keep_two_slots_then_release_the_unused_one() {
    let mut scratch = LensScratch::default();
    let mut allocations = 0;
    let a = [1920, 1080];
    let b = [640, 360];
    for sizes in [[a, b], [b, a], [a, b], [a, a]] {
        for (i, size) in sizes.into_iter().enumerate() {
            assert_eq!(
                *scratch.get(i == 0, size, || {
                    allocations += 1;
                    size
                }),
                size
            );
        }
    }
    assert_eq!(allocations, 2);
    scratch.get(true, a, || panic!());
    assert!(scratch.other.is_none());
    scratch.get(true, b, || b);
    assert!(scratch.other.is_none());
}

#[test]
fn retiring_scratch_follows_the_surviving_extent() {
    let mut scratch = LensScratch::default();
    let a = [768, 432];
    let b = [384, 256];
    scratch.get(true, a, || 1);
    scratch.get(false, b, || 2);
    assert_eq!(scratch.retain_extent(b), 1);
    assert!(scratch.other.is_none());
    assert!(!scratch.used_other);
    assert_eq!(*scratch.get(true, b, || panic!()), 2);
    assert_eq!(scratch.retain_extent(b), 0);
    // Neither slot matches the resized output. Drop both while idle.
    scratch.get(false, a, || 3);
    assert_eq!(scratch.retain_extent([640, 360]), 2);
    assert!(scratch.primary.is_none() && scratch.other.is_none());
    assert_eq!(scratch.retain_extent(a), 0);
}
