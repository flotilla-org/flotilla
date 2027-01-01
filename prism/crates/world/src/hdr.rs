//! Seven-level bloom, exposure, edge smoothing and vignette before develop.
use crate::{Layer, LayerEncoder, LayerLayouts, Lens, Resolve, LAYER_FORMATS};
use wgpu::{util::DeviceExt, *};

/// Lens settings shared by any passes reading the same exposure.
/// Clones point to the same uniform. Starts at unit exposure, no bloom or vignette.
#[derive(Clone)]
pub struct HdrSettings(Buffer);

impl HdrSettings {
    pub fn new(device: &Device) -> Self {
        Self(device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("HDR lens settings"),
            contents: bytemuck::cast_slice(&[1.0f32, 0., 0., 0.]),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        }))
    }

    /// Linear exposure multiplier and two blend weights in [0, 1].
    /// Queue writes apply to a whole submission. Use separate settings for
    /// differently exposed views encoded together.
    pub fn update(&self, queue: &Queue, exposure: f32, bloom: f32, vignette: f32) {
        queue.write_buffer(
            &self.0,
            0,
            bytemuck::cast_slice(&[exposure, bloom, vignette, 0.]),
        );
    }
}

const LEVELS: usize = 7;

/// Optional final HDR layer. Reuses pyramids for up to two internal lens sizes.
/// Set [crate::RendererOptions::host_halo] to skip the stock glow and
/// [crate::RendererOptions::dither] to dither after the output transform.
/// This layer also smooths high-contrast edges and rolls off saturated highlights.
pub struct HdrOptics {
    settings: HdrSettings,
    sampler: Sampler,
    layout: BindGroupLayout,
    shrink: RenderPipeline,
    widen: RenderPipeline,
    expose: RenderPipeline,
    blank: TextureView,
    pyramid: crate::gpu::LensScratch<Vec<TextureView>>,
}

fn image(d: &Device, [width, height]: [u32; 2]) -> TextureView {
    d.create_texture(&TextureDescriptor {
        label: Some("Halo"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: LAYER_FORMATS.color,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
    .create_view(&Default::default())
}

impl HdrOptics {
    /// Retain scratch only for this internal lens size. Returns the number
    /// of discarded extent slots, regardless of textures per slot.
    pub fn retain_extent(&mut self, size: [u32; 2]) -> usize {
        self.pyramid.retain_extent(size)
    }

    pub fn new(d: &Device, settings: &HdrSettings) -> Self {
        let module = d.create_shader_module(include_wgsl!("hdr.wgsl"));
        let lens = LayerLayouts::new(d);
        let slot = |binding, ty| BindGroupLayoutEntry {
            binding,
            ty,
            visibility: ShaderStages::FRAGMENT,
            count: None,
        };
        let texture = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("HDR images"),
            entries: &[
                slot(0, texture),
                slot(1, texture),
                slot(
                    2,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                slot(3, BindingType::Sampler(SamplerBindingType::Filtering)),
            ],
        });
        let pipeline = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("HDR optics"),
            bind_group_layouts: &[Some(&lens.lit), Some(&layout)],
            immediate_size: 0,
        });
        let make = |fs, blend| {
            d.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&pipeline),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("cover"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    targets: &[Some(ColorTargetState {
                        format: LAYER_FORMATS.color,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let sum = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        Self {
            settings: settings.clone(),
            sampler: d.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                ..Default::default()
            }),
            shrink: make("shrink", None),
            widen: make(
                "widen",
                Some(BlendState {
                    color: sum,
                    alpha: sum,
                }),
            ),
            expose: make("expose", None),
            blank: image(d, [1; 2]),
            layout,
            pyramid: Default::default(),
        }
    }
}

impl Layer for HdrOptics {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for HdrOptics {
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let d = lens.device;
        let pyramid = self.pyramid.get(lens.first, lens.size, || {
            (1..=LEVELS)
                .map(|i| image(d, lens.size.map(|n| (n >> i).max(1))))
                .collect()
        });
        let step = |e: &mut LayerEncoder<'_>,
                    label,
                    pipeline: &RenderPipeline,
                    a: &TextureView,
                    b: &TextureView,
                    to: &TextureView,
                    clear| {
            let bind = |binding, resource| BindGroupEntry { binding, resource };
            let images = d.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout: &self.layout,
                entries: &[
                    bind(0, BindingResource::TextureView(a)),
                    bind(1, BindingResource::TextureView(b)),
                    bind(2, self.settings.0.as_entire_binding()),
                    bind(3, BindingResource::Sampler(&self.sampler)),
                ],
            });
            let mut pass = e.draw(label, to, clear);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, lens.lit, &[]);
            pass.set_bind_group(1, &images, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = Some(Color::TRANSPARENT);
        let mut from = source;
        for level in pyramid {
            step(e, "HDR halo", &self.shrink, from, &self.blank, level, clear);
            from = level;
        }
        for i in (0..LEVELS - 1).rev() {
            step(
                e,
                "HDR halo",
                &self.widen,
                &pyramid[i + 1],
                &self.blank,
                &pyramid[i],
                None,
            );
        }
        step(
            e,
            "HDR expose",
            &self.expose,
            source,
            &pyramid[0],
            target,
            clear,
        );
    }
}

#[cfg(test)]
mod tests;
