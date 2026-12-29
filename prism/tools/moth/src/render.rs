use crate::{instrument::*, layout::*, rotor::*, shape::*};
use glam::{vec3, Vec2, Vec3};
use prism_world::{
    gpu::{self, Slot, Stage},
    Camera, ClipRange, Composition, Layer, LayerLayouts, Lens, Mesh, Renderer, RendererOptions,
    Sun, ViewRole,
};
use wgpu::*;
pub struct View {
    pub pose: crate::flight::Pose,
    pub yaw: f32,
    pub pitch: f32,
    pub range: f32,
    pub rich: bool,
    pub pulse: bool,
    pub pen: [f32; 4],
}
impl Default for View {
    fn default() -> Self {
        Self {
            pose: Default::default(),
            yaw: 0.12,
            pitch: 1.06,
            range: 18.,
            rich: true,
            pulse: false,
            pen: [0.; 4],
        }
    }
}
pub fn clip() -> ClipRange {
    ClipRange::new(0.1, 100.).unwrap()
}
impl View {
    pub fn camera(&self, aspect: f32) -> Camera {
        let (s, c) = self.pitch.sin_cos();
        Camera {
            eye: vec3(self.yaw.sin() * c, s, -self.yaw.cos() * c)
                * self.range
                * self.pose.zoom
                * if self.pulse { 1.17 } else { 1. }
                * (1.5 / aspect).max(1.),
            target: Vec3::ZERO,
            fov_y: 0.55,
        }
    }
    pub fn point(&self, uv: Vec2, aspect: f32, y: f32) -> Vec2 {
        let cam = self.camera(aspect);
        let inv = clip().matrix(cam, aspect, 0., false).inverse();
        let d = inv.project_point3(vec3(2. * uv.x - 1., 1. - 2. * uv.y, 0.5)) - cam.eye;
        let p = cam.eye + d * ((y * self.pose.scale() - cam.eye.y) / d.y);
        self.pose.local(Vec2::new(p.x, p.z))
    }
}
pub struct Stagecraft {
    renderer: Renderer,
    layer: Bench,
    mesh: Mesh,
}
pub(crate) struct Bench {
    forward: [RenderPipeline; 2],
    reverse: Option<[RenderPipeline; 2]>,
    water: Option<[[RenderPipeline; 2]; 2]>,
    casters: Option<[RenderPipeline; 2]>,
    group: BindGroup,
    wax: Buffer,
    tiles: Buffer,
    state: Buffer,
    vertices: Buffer,
    geometry: Vec<Vertex>,
    revision: u64,
}
impl Layer for Bench {
    fn fills_sky(&self) -> bool {
        self.reverse.is_none()
    }
    fn shadow(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        let Some([plate, rotor]) = &self.casters else {
            return;
        };
        p.set_bind_group(0, l.frame, &[]);
        p.set_bind_group(1, &self.group, &[]);
        p.set_pipeline(plate);
        p.draw(0..6, 0..1);
        p.set_pipeline(rotor);
        p.set_vertex_buffer(0, self.vertices.slice(..));
        p.draw(0..self.geometry.len() as u32, 0..1);
    }
    fn planar(&self, l: &Lens<'_>, capture: prism_world::PlanarCapture, p: &mut RenderPass<'_>) {
        let Some(water) = &self.water else { return };
        let mode = match capture {
            prism_world::PlanarCapture::Reflection { .. } => 1,
            prism_world::PlanarCapture::Refraction { .. } => 2,
        };
        self.paint(l, p, &water[usize::from(l.reversed)], mode);
    }
    fn world(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        let pair = if l.reversed {
            self.reverse.as_ref().expect("reversed guest")
        } else {
            &self.forward
        };
        self.paint(l, p, pair, 0);
    }
}
impl Bench {
    fn paint(
        &self,
        l: &Lens<'_>,
        p: &mut RenderPass<'_>,
        [shell, metal]: &[RenderPipeline; 2],
        mode: u32,
    ) {
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &self.group, &[]);
        p.set_pipeline(shell);
        p.draw(0..3, mode..mode + 1);
        p.set_pipeline(metal);
        p.set_vertex_buffer(0, self.vertices.slice(..));
        p.draw(0..self.geometry.len() as u32, mode..mode + 1);
    }
}
impl Stagecraft {
    pub fn new(d: &Device, format: TextureFormat) -> Self {
        let renderer = Renderer::with_options(
            d,
            format,
            RendererOptions {
                defer_effects: true,
                shadow_size: Some(256),
                ..Default::default()
            },
        );
        Self {
            renderer,
            mesh: Mesh::default(),
            layer: Bench::new(d, false),
        }
    }
    pub fn draw(
        &mut self,
        d: &Device,
        q: &Queue,
        target: &TextureView,
        size: [u32; 2],
        s: &Instrument,
        view: &View,
    ) {
        let b = &mut self.layer;
        b.upload(q, s, view, [[0.; 4]; 4]);
        let camera = view.camera(size[0] as f32 / size[1] as f32);
        let mut e = d.create_command_encoder(&Default::default());
        self.renderer.clip[0] = Some(clip());
        self.renderer.prepare_with_shadow(
            d,
            q,
            &mut e,
            &self.mesh,
            Sun {
                direction: vec3(-0.55, 0.78, 0.30).normalize(),
                time: s.time,
                speed: 0.,
                shaft: [0.; 4],
                bend: Default::default(),
            },
            None,
        );
        assert!(self.renderer.compose_layered(
            d,
            q,
            &mut e,
            target,
            size,
            None,
            Composition::Single {
                camera,
                original: false
            },
            ViewRole::Primary,
            &mut [b]
        ));
        q.submit([e.finish()]);
    }
}

impl Bench {
    pub(crate) fn new(d: &Device, guest: bool) -> Self {
        Self::build(d, guest, guest)
    }
    pub(crate) fn mounted(d: &Device, cast: bool) -> Self {
        Self::build(d, true, cast)
    }
    fn build(d: &Device, guest: bool, cast: bool) -> Self {
        let lens = LayerLayouts::new(d);
        let module = gpu::module(d, "Moth", include_str!("moth.wgsl"));
        let inputs = gpu::layout(
            d,
            "Bench",
            ShaderStages::VERTEX_FRAGMENT,
            &[(0, Slot::Uniform), (1, Slot::Read), (2, Slot::Read)],
        );
        let wax = gpu::buffer(d, "Wax", (W * H * 4) as u64, BufferUsages::STORAGE);
        let tiles = gpu::buffer(
            d,
            "Seats",
            (WIDTH * HEIGHT * 48) as u64,
            BufferUsages::STORAGE,
        );
        let state = gpu::buffer(d, "Clock", 160, BufferUsages::UNIFORM);
        let group = gpu::group(
            d,
            &inputs,
            &[
                (0, state.as_entire_binding()),
                (1, wax.as_entire_binding()),
                (2, tiles.as_entire_binding()),
            ],
        );
        let layouts = &[Some(&lens.lit), Some(&inputs)];
        let build = |reversed, stage| {
            let shell = gpu::draw_with_lens_depth(
                d,
                &module,
                "cover",
                Some("studio"),
                stage,
                None,
                layouts,
                Default::default(),
                reversed,
            );
            let metal = gpu::draw_with_lens_depth(
                d,
                &module,
                "place",
                Some("jewellery"),
                stage,
                Some(VertexBufferLayout {
                    array_stride: 36,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x3],
                }),
                layouts,
                Default::default(),
                reversed,
            );
            [shell, metal]
        };
        let vertices = gpu::buffer(d, "Orrery", STREAM_BYTES, BufferUsages::VERTEX);
        Self {
            forward: build(false, Stage::World),
            reverse: guest.then(|| build(true, Stage::World)),
            water: guest.then(|| [false, true].map(|r| build(r, Stage::Planar))),
            casters: cast.then(|| {
                let groups = &[Some(&lens.frame), Some(&inputs)];
                let bias = DepthBiasState {
                    constant: 2,
                    slope_scale: 1.,
                    clamp: 0.,
                };
                [
                    gpu::sun_cutout(d, &module, "wing", "outline", None, groups, bias),
                    gpu::draw(
                        d,
                        &module,
                        "mechanism",
                        None,
                        Stage::Sun(bias),
                        Some(VertexBufferLayout {
                            array_stride: 36,
                            step_mode: VertexStepMode::Vertex,
                            attributes: &vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x3],
                        }),
                        groups,
                    ),
                ]
            }),
            group,
            wax,
            tiles,
            state,
            vertices,
            geometry: vec![],
            revision: 0,
        }
    }
    pub(crate) fn upload(
        &mut self,
        q: &Queue,
        s: &Instrument,
        view: &View,
        mount: [[f32; 4]; 4],
    ) -> Rotor {
        let b = self;
        if b.revision != s.revision {
            q.write_buffer(&b.wax, 0, bytemuck::cast_slice(&s.wax.0));
            b.revision = s.revision;
        }
        let mut tiles = [[0f32; 12]; (WIDTH * HEIGHT) as usize];
        for (&k, p) in &s.layout {
            let Id(x, y, w, h) = k;
            for j in y..y + h {
                for i in x..x + w {
                    tiles[((j + HEIGHT / 2) * WIDTH + i + WIDTH / 2) as usize] = [
                        p.centre.x,
                        p.centre.y,
                        p.half.x,
                        p.half.y,
                        p.kind as u32 as f32,
                        s.value(k),
                        (p.seed % 101) as f32 / 100.,
                        if s.selected == Some(k) {
                            2.
                        } else if s.routes.contains(&Some(k)) {
                            1.
                        } else {
                            0.
                        },
                        s.size(k),
                        0.,
                        0.,
                        0.,
                    ];
                }
            }
        }
        q.write_buffer(&b.tiles, 0, bytemuck::cast_slice(&tiles));
        q.write_buffer(
            &b.state,
            0,
            bytemuck::cast_slice(&[
                [
                    if s.preset == 2 { 1. } else { 0. },
                    s.phase,
                    s.channel(2),
                    view.rich as u8 as f32,
                ],
                view.pen,
                s.bands.extend(s.time).to_array(),
                [
                    view.pose.offset.x,
                    view.pose.offset.y,
                    view.pose.axis.x,
                    view.pose.axis.y,
                ],
                view.pose
                    .tint
                    .extend(view.pose.tint.max_element())
                    .to_array(),
                [view.pose.extent, 0., 0., 0.],
                mount[0],
                mount[1],
                mount[2],
                mount[3],
            ]),
        );
        let points = rotor(&mut b.geometry, s);
        q.write_buffer(&b.vertices, 0, bytemuck::cast_slice(&b.geometry));
        points
    }
}
