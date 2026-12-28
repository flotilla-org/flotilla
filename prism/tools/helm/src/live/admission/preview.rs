//! A separate world on the host device. No window, input ownership or shared simulation.
use super::*;
use prism_world::{Effect, RendererOptions};

pub(super) struct Preview {
    renderer: Renderer,
    format: TextureFormat,
    sky: dawn::Dawn,
    film: dawn::Film,
    device: Device,
    queue: Queue,
    tickets: usize,
}

pub(super) fn builder(stage: &Stage, share: bool) -> impl Fn() -> Preview + Send + 'static {
    let device = stage.device.clone();
    let queue = stage.queue.clone();
    let shared = share.then(|| stage.renderer.companion_builder());
    move || {
        let (format, renderer) = match &shared {
            Some((format, build)) => (*format, build()),
            None => {
                let format = TextureFormat::Rgba8UnormSrgb;
                let renderer = Renderer::with_options(
                    &device,
                    format,
                    RendererOptions {
                        defer_effects: true,
                        ..Default::default()
                    },
                );
                (format, renderer)
            }
        };
        let (sky, film) = dawn::layers(&device);
        let mut tickets = 0;
        for effect in [
            Effect::Facing,
            Effect::Water,
            Effect::Glass,
            Effect::ReflectedGlass,
        ] {
            for job in renderer.pending_pipelines(effect) {
                tickets += usize::from(job.prepare());
            }
        }
        Preview {
            renderer,
            format,
            sky,
            film,
            device: device.clone(),
            queue: queue.clone(),
            tickets,
        }
    }
}

impl Preview {
    pub(super) fn render(
        &mut self,
        candidate: &mut Candidate,
        within_budget: impl Fn() -> Result<(), String>,
    ) -> Result<Vec<TextureView>, String> {
        within_budget()?;
        let mut sea = Sea::default();
        let mut targets = Vec::with_capacity(2);
        for [width, height] in [SIZE, [320, 180]] {
            let texture = self.device.create_texture(&TextureDescriptor {
                label: Some("Helm rehearsal"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: self.format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            targets.push(texture.create_view(&Default::default()));
        }
        let mut last = None;
        for tick in [114, 122, 138] {
            let mount = sea.at(tick);
            let input = signal(tick);
            let output = candidate.relationship.apply("orbiting", input);
            let mesh = &mut sea.world.output.mesh;
            mount.attach(mesh, &output.playback());
            candidate
                .relationship
                .append("orbiting", input, mount, mesh);
            for (i, target) in targets.iter().enumerate() {
                within_budget()?;
                let mut encoder = self.device.create_command_encoder(&Default::default());
                if !self.renderer.compose_layered(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    target,
                    [SIZE, [320, 180]][i],
                    (i == 0).then(|| (&sea.world.output.mesh, lighting(&sea))),
                    Composition::Single {
                        camera: mount.cameras()[1 - i],
                        original: false,
                    },
                    [ViewRole::Primary, ViewRole::Observer][i],
                    &mut [&mut self.sky, &mut self.film],
                ) {
                    return Err("preview rejected by renderer".into());
                }
                last = self.queue.submit([encoder.finish()]);
            }
            self.renderer.finish_observers();
        }
        self.device
            .poll(PollType::Wait {
                submission_index: last,
                timeout: Some(Duration::from_secs(2)),
            })
            .map_err(|e| e.to_string())?;
        candidate.pipelines = self.tickets;
        self.tickets = 0;
        Ok(targets)
    }
}
