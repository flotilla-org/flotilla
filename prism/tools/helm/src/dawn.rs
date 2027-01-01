//! Independent sky and final-colour owners share the same layer stack.
use prism_world::{
    gpu::{self, Stage},
    Layer, LayerEncoder, LayerLayouts, Lens, PlanarCapture, Resolve,
};
use std::cell::Cell;
use wgpu::*;

pub struct Dawn {
    skies: [Option<RenderPipeline>; 2],
    pub reflections: Cell<usize>,
}
pub struct Film(RenderPipeline, BindGroupLayout);

#[cfg(feature = "window")]
pub fn layers(device: &Device) -> (Dawn, Film) {
    layers_for_depth(device, prism_world::DepthPolicy::Forward)
}
pub fn layers_for_depth(device: &Device, depth: prism_world::DepthPolicy) -> (Dawn, Film) {
    use prism_world::ViewRole::{Observer, Primary};
    let module = gpu::module(device, "Dawn", include_str!("dawn.wgsl"));
    let frame = LayerLayouts::new(device);
    let skies = [false, true].map(|reversed| {
        [Primary, Observer]
            .iter()
            .any(|role| depth.reversed(*role) == reversed)
            .then(|| {
                gpu::draw_with_lens_depth(
                    device,
                    &module,
                    if reversed { "reverse_sky" } else { "full" },
                    Some(if reversed { "reverse_horizon" } else { "sky" }),
                    Stage::World,
                    None,
                    &[Some(&frame.frame)],
                    Default::default(),
                    reversed,
                )
            })
    });
    let layout = gpu::layout(
        device,
        "Negative",
        ShaderStages::FRAGMENT,
        &[(0, gpu::Slot::Image)],
    );
    let film = gpu::draw(
        device,
        &module,
        "full",
        Some("film"),
        Stage::Cover,
        None,
        &[Some(&layout)],
    );
    (
        Dawn {
            skies,
            reflections: Cell::default(),
        },
        Film(film, layout),
    )
}

impl Layer for Dawn {
    fn fills_sky(&self) -> bool {
        true
    }
    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        pass.set_pipeline(
            self.skies[lens.reversed as usize]
                .as_ref()
                .expect("sky for configured lens"),
        );
        pass.set_bind_group(0, lens.frame, &[]);
        pass.draw(0..3, 0..1);
    }
    fn planar(&self, _: &Lens<'_>, capture: PlanarCapture, _: &mut RenderPass<'_>) {
        if matches!(capture, PlanarCapture::Reflection { .. }) {
            self.reflections.set(self.reflections.get() + 1);
        }
    }
}
impl Layer for Film {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Film {
    fn display_linear_output(&self) -> bool {
        true
    }
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let group = gpu::group(lens.device, &self.1, &[(0, gpu::view(source))]);
        let mut pass = e.draw("Dawn film", target, Some(Color::BLACK));
        pass.set_pipeline(&self.0);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}
