//! Vesper. The camera and shadow passes deform the same indexed flower grids.
mod flower_grid;
use flower_grid::*;
use glam::vec3;
use prism_world::{
    gpu::{self, Slot, Stage},
    Camera, ClipRange, Composition, HdrOptics, HdrSettings, Layer, LayerEncoder, LayerLayouts,
    Lens, Mesh, RendererOptions, Resolve, ShadowVolume, Sun, ViewRole,
};
use wgpu::*;
pub const SECONDS: f32 = 24.;

fn ease(t: f32, a: f32, b: f32) -> f32 {
    let u = ((t - a) / (b - a)).clamp(0., 1.);
    u * u * (3. - 2. * u)
}

// Integrate a linear brake over two seconds to avoid an angular jerk.
fn brake(t: f32) -> f32 {
    let u = t.clamp(0., 2.);
    u * u * 0.25 + (t - 2.).max(0.)
}

/// The moth's path, around the lip and up over the crown.
pub fn moth(t: f32) -> Camera {
    let rise = ease(t, 2., 16.);
    let wide = ease(t, 12., 20.);
    let yaw = -0.85 + 0.14 * t - 0.12 * brake(t - 15.);
    let pitch = 0.10 + 1.38 * rise - 0.61 * wide + 0.20 * ease(t, 20., 24.);
    let radius = 7.4 + 1.2 * ease(t, 0., 6.) - 4.6 * ease(t, 6., 12.) + 10.6 * ease(t, 12., 18.8)
        - 6.2 * ease(t, 18.8, 24.);
    let follow = ease(t, 16., 24.);
    let lead = ease(t, 14., 18.) - ease(t, 18., 23.);
    let target = vec3(
        -5.68 * follow - 0.68 * lead,
        1.48 - 0.99 * rise + 4.98 * follow + 1.35 * lead,
        0.,
    );
    Camera {
        eye: target
            + radius
                * vec3(
                    yaw.sin() * pitch.cos(),
                    pitch.sin(),
                    yaw.cos() * pitch.cos(),
                ),
        target,
        fov_y: 0.72,
    }
}

struct Grid {
    indices: gpu::GridIndices,
    copies: u32,
    passes: [RenderPipeline; 2],
}
impl Grid {
    fn draw(&self, pass: &mut RenderPass<'_>, cast: usize) {
        pass.set_pipeline(&self.passes[cast]);
        self.indices.draw(pass, 0..self.copies);
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDepth {
    MaterialAlpha,
    World,
    Grains,
}

impl FocusDepth {
    pub fn from_args(args: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        for arg in args {
            match arg.as_ref() {
                "depth=grains" => return Self::Grains,
                "depth=world" => return Self::World,
                _ => {}
            }
        }
        Self::MaterialAlpha
    }
}

struct Flower {
    depth: FocusDepth,
    seconds: f32,
    petals: Grid,
    heart: Grid,
    sky: RenderPipeline,
    pollen: RenderPipeline,
    focused: Option<RenderPipeline>,
    focus: RenderPipeline,
    layout: BindGroupLayout,
}
impl Flower {
    fn new(d: &Device, depth: FocusDepth) -> Self {
        let lens = LayerLayouts::new(d);
        let m = gpu::module(d, "Vesper", include_str!("flower.wgsl"));
        let draw = |vs, fs, stage| gpu::draw(d, &m, vs, Some(fs), stage, None, &[Some(&lens.lit)]);
        let grid = |name, cast, n: u32, h: u32, copies| Grid {
            indices: gpu::GridIndices::new(d, n, h, gpu::SecondCorner::BottomLeft),
            copies,
            passes: [
                draw(name, "shade", Stage::World),
                gpu::draw(
                    d,
                    &m,
                    cast,
                    None,
                    Stage::Sun(DepthBiasState::default()),
                    None,
                    &[Some(&lens.frame)],
                ),
            ],
        };
        let slots = [(0, Slot::Image), (1, Slot::Image)];
        let shared = depth != FocusDepth::MaterialAlpha;
        let layout = gpu::layout(
            d,
            "Focus",
            ShaderStages::FRAGMENT,
            &slots[..if shared { 2 } else { 1 }],
        );
        let focus = shared.then(|| gpu::module(d, "World focus", include_str!("focus-depth.wgsl")));
        Self {
            depth,
            seconds: 0.,
            petals: grid("leaf", "leafSun", PETAL_COLS, PETAL_ROWS, 70),
            heart: grid("pin", "pinSun", PIN_COLS, STEM_ROWS + HEAD_ROWS, PINS),
            sky: if let Some(module) = &focus {
                gpu::draw(
                    d,
                    module,
                    "cover",
                    Some("night"),
                    Stage::World,
                    None,
                    &[Some(&lens.lit)],
                )
            } else {
                draw("cover", "night", Stage::World)
            },
            focused: (depth == FocusDepth::Grains).then(|| {
                gpu::draw(
                    d,
                    focus.as_ref().unwrap(),
                    "grain",
                    Some("focusedGlow"),
                    Stage::Over,
                    None,
                    &[Some(&lens.lit), Some(&layout)],
                )
            }),
            pollen: draw("grain", "glow", Stage::Glaze),
            focus: gpu::draw(
                d,
                focus.as_ref().unwrap_or(&m),
                "cover",
                Some("focus"),
                Stage::Cover,
                None,
                &[Some(&lens.lit), Some(&layout)],
            ),
            layout,
        }
    }

    fn grains(&self, p: &mut RenderPass<'_>, pipeline: &RenderPipeline) {
        p.set_pipeline(pipeline);
        let count = if self.seconds < 11.8 { 1300 } else { 16200 };
        p.draw(0..6, 0..count);
    }
}
impl Layer for Flower {
    fn shadow(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.frame, &[]);
        self.petals.draw(p, 1);
        self.heart.draw(p, 1);
    }
    fn world(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.lit, &[]);
        self.heart.draw(p, 0);
        self.petals.draw(p, 0);
        p.set_pipeline(&self.sky);
        p.draw(0..3, 0..1);
        if self.focused.is_none() {
            self.grains(p, &self.pollen);
        }
    }
    fn fills_sky(&self) -> bool {
        self.depth != FocusDepth::MaterialAlpha
    }
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        // Keep particle coverage stable through the focus pull. The opaque
        // kernel becomes a single load after the moth takes flight.
        (self.focused.is_some() || self.seconds < 17.).then_some(self)
    }
}

impl Resolve for Flower {
    fn axial_depth(&self) -> bool {
        self.depth != FocusDepth::MaterialAlpha
    }
    fn resolve(
        &mut self,
        l: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let group = match self.depth {
            FocusDepth::MaterialAlpha => {
                gpu::group(l.device, &self.layout, &[(0, gpu::view(source))])
            }
            FocusDepth::World | FocusDepth::Grains => gpu::group(
                l.device,
                &self.layout,
                &[
                    (0, gpu::view(source)),
                    (
                        1,
                        gpu::view(l.samples.axial.expect("requested axial depth")),
                    ),
                ],
            ),
        };
        let mut p = e.draw("Focus", target, Some(Color::TRANSPARENT));
        p.set_pipeline(&self.focus);
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &group, &[]);
        p.draw(0..3, 0..1);
        if let Some(pipeline) = &self.focused {
            self.grains(&mut p, pipeline);
        }
    }
}
pub use prism_shot_viewer::{block_on, Desk};
pub struct Vesper {
    pub camera: Camera,
    flower: Flower,
    optics: HdrOptics,
    settings: HdrSettings,
    mesh: Mesh,
}
impl Vesper {
    pub fn options() -> RendererOptions {
        RendererOptions {
            dither: true,
            host_halo: true,
            defer_effects: true,
            shadow_size: Some(2048),
            ..Default::default()
        }
    }
    pub fn with_focus(d: &Device, depth: FocusDepth) -> Self {
        let settings = HdrSettings::new(d);
        Self {
            camera: moth(0.),
            flower: Flower::new(d, depth),
            optics: HdrOptics::new(d, &settings),
            settings,
            mesh: Mesh::default(),
        }
    }
    pub fn render(&mut self, desk: &mut Desk<'_>, t: f32, fixed: Option<Camera>) {
        self.flower.seconds = t;
        self.camera = fixed.unwrap_or_else(|| moth(t));
        let Desk {
            renderer,
            device,
            queue,
            target,
            size,
        } = desk;
        let mut e = device.create_command_encoder(&Default::default());
        self.settings.update(queue, 0.46, 0.10, 0.61);
        renderer.clip[0] = ClipRange::new(0.04, 100.);
        let sun = Sun {
            direction: vec3(-0.7, 0.58, -0.48).normalize(),
            time: t,
            speed: 0.,
            shaft: [0.; 4],
            bend: Default::default(),
        };
        renderer.prepare_with_shadow(
            device,
            queue,
            &mut e,
            &self.mesh,
            sun,
            Some(ShadowVolume {
                center: vec3(0., 0.6, 0.),
                half: vec3(5.5, 5.5, 7.),
            }),
        );
        assert!(renderer.compose_layered(
            device,
            queue,
            &mut e,
            target,
            *size,
            None,
            Composition::Single {
                camera: self.camera,
                original: false
            },
            ViewRole::Primary,
            &mut [&mut self.flower, &mut self.optics]
        ));
        queue.submit([e.finish()]);
    }
}

#[test]
fn camera_stays_clear_of_poles_and_cuts() {
    let mut previous = moth(0.);
    for i in 1..=2400 {
        let now = moth(i as f32 * 0.01);
        let ahead = (now.target - now.eye).normalize();
        assert!(ahead.y.abs() < 0.999);
        assert!(now.eye.distance(previous.eye) < 0.065);
        assert!(ahead.angle_between((previous.target - previous.eye).normalize()) < 0.006);
        previous = now;
    }
}
