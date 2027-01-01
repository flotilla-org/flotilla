use crate::{cast, game::*, paint::Paint, village};
use glam::{vec3, Vec3};
use prism_shot_viewer::Desk;
use prism_world::{
    gpu::{self, Slot, Stage},
    Camera, ClipRange, Composition, Layer, LayerEncoder, LayerLayouts, Lens, Mesh, RendererOptions,
    Resolve, ShadowVolume, Sun, ViewRole,
};
use wgpu::*;

pub fn options() -> RendererOptions {
    RendererOptions {
        host_halo: true,
        defer_effects: true,
        shadow_size: Some(2048),
        ..Default::default()
    }
}

const LH: Vec3 = vec3(1., 1., -1.);
pub fn tiller(g: &Game) -> Camera {
    let speed = g.velocity.length().min(24.);
    let f = dir(g.pan);
    Camera {
        eye: point(
            g.pos - f * (7.45 + speed * 0.069),
            3.84 + g.height * 1.05 + speed * 0.036,
        ) * LH,
        target: point(g.pos + f * 4., 2.25 + g.height * 0.97) * LH,
        fov_y: 0.86 + speed * 0.004,
    }
}

pub struct Bay {
    sky: RenderPipeline,
    shade: RenderPipeline,
    sun: RenderPipeline,
    still: Buffer,
    count: u32,
    moving: Buffer,
    models: Paint,
    uniform: Buffer,
    group: BindGroup,
    paper: BindGroupLayout,
    finish: RenderPipeline,
    light_layout: BindGroupLayout,
    extract: RenderPipeline,
    glow: Option<gpu::Image>,
    filter: Sampler,
    mesh: Mesh,
    pub chart: crate::chart::Chart,
    pen: RenderPipeline,
    letters: Buffer,
}
const fn vertices() -> VertexBufferLayout<'static> {
    const ATTR: &[VertexAttribute] = &vertex_attr_array![0=>Float32x3,1=>Uint32];
    VertexBufferLayout {
        array_stride: 16,
        step_mode: VertexStepMode::Vertex,
        attributes: ATTR,
    }
}
impl Bay {
    pub fn new(d: &Device) -> Self {
        let lens = LayerLayouts::new(d);
        let module = gpu::module(d, "Bellwake", include_str!("bay.wgsl"));
        let inputs = gpu::layout(
            d,
            "Weather",
            ShaderStages::VERTEX_FRAGMENT,
            &[(0, Slot::Uniform)],
        );
        let uniform = gpu::buffer(d, "Sky and tide", 32, BufferUsages::UNIFORM);
        let group = gpu::group(d, &inputs, &[(0, uniform.as_entire_binding())]);
        let light_layout = gpu::layout(d, "Emitters", ShaderStages::FRAGMENT, &[(0, Slot::Image)]);
        let paper = gpu::layout(
            d,
            "Bay",
            ShaderStages::FRAGMENT,
            &[(0, Slot::Image), (1, Slot::Image), (2, Slot::Filter)],
        );
        let town = village::shore();
        let count = town.vertices.len() as u32;
        let still = gpu::filled(
            d,
            "Village",
            BufferUsages::VERTEX,
            bytemuck::cast_slice(&town.vertices),
        );
        let moving = gpu::buffer(d, "Cast", 8 * 1024 * 1024, BufferUsages::VERTEX);
        let lit = &[Some(&lens.lit), Some(&inputs)];
        Self {
            sky: gpu::draw(d, &module, "cover", Some("sky"), Stage::World, None, lit),
            shade: gpu::draw(
                d,
                &module,
                "place",
                Some("gouache"),
                Stage::World,
                Some(vertices()),
                lit,
            ),
            sun: gpu::draw(
                d,
                &module,
                "castSun",
                None,
                Stage::Sun(gpu::SUN_BIAS),
                Some(vertices()),
                &[Some(&lens.frame)],
            ),
            filter: d.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
            extract: gpu::draw(
                d,
                &module,
                "cover",
                Some("lights"),
                Stage::Cover,
                None,
                &[Some(&lens.lit), Some(&inputs), Some(&light_layout)],
            ),
            light_layout,
            glow: None,
            finish: gpu::draw(
                d,
                &module,
                "cover",
                Some("tide"),
                Stage::Cover,
                None,
                &[Some(&lens.lit), Some(&inputs), Some(&paper)],
            ),
            chart: Default::default(),
            letters: gpu::buffer(d, "Logbook", 256 * 1024, BufferUsages::VERTEX),
            pen: gpu::draw(
                d,
                &module,
                "rule",
                Some("letter"),
                Stage::Over,
                Some(VertexBufferLayout {
                    array_stride: 32,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0=>Float32x4,1=>Float32,2=>Uint32],
                }),
                &[Some(&lens.lit)],
            ),
            still,
            count,
            moving,
            models: Paint::default(),
            uniform,
            group,
            paper,
            mesh: Mesh::default(),
        }
    }
    pub fn draw(&mut self, desk: &mut Desk<'_>, g: &Game, camera: Camera) {
        let Desk {
            renderer,
            device,
            queue,
            target,
            size,
        } = desk;
        let mut e = device.create_command_encoder(&Default::default());
        cast::moving(&mut self.models, g);
        queue.write_buffer(&self.moving, 0, bytemuck::cast_slice(&self.models.vertices));
        self.chart.layout(g, *size);
        if !self.chart.lines.is_empty() {
            queue.write_buffer(&self.letters, 0, bytemuck::cast_slice(&self.chart.lines));
        }
        let values = [
            g.pos.x,
            g.height,
            -g.pos.y,
            g.night,
            g.time(),
            g.finale(),
            g.boost,
            g.landed,
        ];
        queue.write_buffer(&self.uniform, 0, bytemuck::cast_slice(&values));
        renderer.clip[0] = ClipRange::new(0.10, 510.);
        renderer.prepare_with_shadow(
            device,
            queue,
            &mut e,
            &self.mesh,
            Sun {
                direction: vec3(-0.48, 0.74, 0.56).normalize(),
                time: g.time(),
                speed: 0.,
                shaft: [0.; 4],
                bend: Default::default(),
            },
            Some(ShadowVolume {
                center: point(g.pos, 3.) * LH,
                half: vec3(39., 39., 65.),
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
                camera,
                original: false
            },
            ViewRole::Primary,
            &mut [self]
        ));
        queue.submit([e.finish()]);
    }
    fn geometry(&self, p: &mut RenderPass<'_>, copies: u32) {
        p.set_vertex_buffer(0, self.still.slice(..));
        p.draw(0..self.count, 0..copies);
        p.set_vertex_buffer(0, self.moving.slice(..));
        p.draw(0..self.models.vertices.len() as u32, 0..copies);
    }
}
impl Layer for Bay {
    fn fills_sky(&self) -> bool {
        true
    }
    fn shadow(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.frame, &[]);
        p.set_pipeline(&self.sun);
        self.geometry(p, 1);
    }
    fn world(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &self.group, &[]);
        p.set_pipeline(&self.shade);
        self.geometry(p, 2);
        p.set_pipeline(&self.sky);
        p.draw(0..3, 0..1);
    }
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Bay {
    fn display_linear_output(&self) -> bool {
        true
    }
    fn resolve(
        &mut self,
        l: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let size = l.size.map(|x| x.div_ceil(4));
        if self
            .glow
            .as_ref()
            .is_none_or(|im| [im.texture.width(), im.texture.height()] != size)
        {
            self.glow = Some(gpu::image(
                l.device,
                "Lantern light",
                size,
                1,
                1,
                TextureUsages::RENDER_ATTACHMENT,
            ));
        }
        let glow = &self.glow.as_ref().unwrap().view;
        {
            let group = gpu::group(l.device, &self.light_layout, &[(0, gpu::view(source))]);
            let mut p = e.draw("Lanterns", glow, Some(Color::TRANSPARENT));
            p.set_pipeline(&self.extract);
            p.set_bind_group(0, l.lit, &[]);
            p.set_bind_group(1, &self.group, &[]);
            p.set_bind_group(2, &group, &[]);
            p.draw(0..3, 0..1);
        }
        let group = gpu::group(
            l.device,
            &self.paper,
            &[
                (0, gpu::view(source)),
                (1, gpu::view(glow)),
                (2, BindingResource::Sampler(&self.filter)),
            ],
        );
        let mut p = e.draw("Ripple", target, Some(Color::TRANSPARENT));
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &self.group, &[]);
        p.set_bind_group(2, &group, &[]);
        p.set_pipeline(&self.finish);
        p.draw(0..3, 0..1);
        p.set_pipeline(&self.pen);
        p.set_vertex_buffer(0, self.letters.slice(..));
        p.draw(0..6, 0..self.chart.lines.len() as u32);
    }
}
