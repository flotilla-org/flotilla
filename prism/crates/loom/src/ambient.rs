//! The ambient exposure and its display-space finish. Presentation belongs to the caller.
use crate::{Desk, Loom};
use prism_world::Renderer;
use std::num::NonZeroU32;
use wgpu::*;

/// Independent shuttle position and sunlight/dust clock.
#[derive(Clone, Copy)]
pub struct AmbientTime {
    shuttle_seconds: f32,
    phase: f32,
}

impl AmbientTime {
    /// The light repeats every twelve seconds. Reduce integer ticks before
    /// converting to float so even a long-running nanosecond clock keeps phase.
    pub fn new(shuttle_seconds: f32, ticks: u64, ticks_per_second: NonZeroU32) -> Self {
        let period = 12 * u64::from(ticks_per_second.get());
        Self {
            shuttle_seconds,
            phase: (ticks % period) as f32 * std::f32::consts::TAU / period as f32,
        }
    }
}

struct Exposure {
    size: [u32; 2],
    color: TextureView,
    bytes: TextureView,
}

impl Exposure {
    fn new(device: &Device, size: [u32; 2]) -> Self {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("Ambient exposure"),
            size: Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[TextureFormat::Rgba8Unorm],
            texture_binding_view_dimension: None,
        });
        Self {
            size,
            color: texture.create_view(&Default::default()),
            // Apply the scrim to display bytes without decoding sRGB again.
            bytes: texture.create_view(&TextureViewDescriptor {
                format: Some(TextureFormat::Rgba8Unorm),
                usage: Some(TextureUsages::TEXTURE_BINDING),
                ..Default::default()
            }),
        }
    }
}

/// One device's pipelines and reusable intermediate image. Recreate on device loss.
pub struct Ambient {
    renderer: Renderer,
    loom: Loom,
    finish: ComputePipeline,
    exposure: Option<Exposure>,
}

impl Ambient {
    pub fn new(device: &Device) -> Self {
        let mut options = Loom::options();
        options.shadow_size = Some(2048);
        let renderer = Renderer::with_options(device, TextureFormat::Rgba8UnormSrgb, options);
        let loom = Loom::new(device);
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Ambient scrim"),
            source: ShaderSource::Wgsl(
                r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba8unorm,write>;
@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) id:vec3u) {
    if any(id.xy >= textureDimensions(dst)) { return; }
    let rgb=vec3u(round(textureLoad(src,id.xy,0).rgb*255.0));
    textureStore(dst,id.xy,vec4f(vec3f(vec3u(6,12,20)+rgb/3u)/255.0,1.0));
}"#
                .into(),
            ),
        });
        let finish = device.create_compute_pipeline(&ComputePipelineDescriptor {
            module: &shader,
            label: Some("Ambient scrim"),
            layout: None,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            renderer,
            loom,
            finish,
            exposure: None,
        }
    }

    /// Encode one opaque, top-left RGBA8 image with sRGB-encoded RGB.
    /// Supply a single-sample 2D Rgba8Unorm texture with one mip and layer.
    /// The writer needs STORAGE_BINDING, no attachment. Add TEXTURE_BINDING
    /// for a sampler on the same texture, or COPY_SRC for readback.
    ///
    /// The target determines the size. Submit this encoder on the supplied queue
    /// before encoding another moment on this instance (uniform writes use the
    /// queue). No submission, polling or retention of the output here.
    pub fn encode(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        target: &Texture,
        time: AmbientTime,
    ) -> Result<(), &'static str> {
        if target.format() != TextureFormat::Rgba8Unorm
            || target.dimension() != TextureDimension::D2
            || target.depth_or_array_layers() != 1
            || target.sample_count() != 1
            || target.mip_level_count() != 1
            || !target.usage().contains(TextureUsages::STORAGE_BINDING)
        {
            return Err(
                "expected a storage-writable 2D RGBA8Unorm target with one sample, layer and mip",
            );
        }
        let size = [target.width(), target.height()];
        if self.exposure.as_ref().is_none_or(|e| e.size != size) {
            self.exposure = Some(Exposure::new(device, size));
        }
        let exposure = self.exposure.as_ref().unwrap();
        let (dust, sun) = time.phase.sin_cos();
        self.loom.seek(time.shuttle_seconds);
        self.loom.moment.haze *= 1.0 + 0.28 * dust;
        self.renderer.light_colors.direct = [6.0 + 2.5 * sun, 3.8 + 1.7 * sun, 2.3 + 0.5 * sun];
        let mut desk = Desk {
            renderer: &mut self.renderer,
            device,
            queue,
            target: &exposure.color,
            size,
        };
        self.loom.prepare(&mut desk, encoder);
        if !self.loom.draw(&mut desk, encoder, self.loom.camera) {
            return Err("Loom draw failed");
        }
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &self.finish.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&exposure.bytes),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(
                        &target.create_view(&Default::default()),
                    ),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.finish);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), 1);
        }
        Ok(())
    }
}
