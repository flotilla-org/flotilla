//! Small Hours. One creature drawn at five scales, each on the tongue of the
//! next. The camera never moves. The worlds shrink.
mod act;
mod hours_grid;
pub use act::{voices, zoom, VoiceCue, SECONDS};
use glam::{vec3, Vec3};
use hours_grid::*;
use prism_world::{
    gpu::{self, Slot, Stage},
    Camera, ClipRange, Composition, Layer, LayerEncoder, LayerLayouts, Lens, Mesh, RendererOptions,
    Resolve, ShadowVolume, Sun, ViewRole,
};
use wgpu::*;

/// Matches K and SEAT in hours.slang.
const K: f32 = 10.;
const SEAT: Vec3 = vec3(0., 0.30, -0.02);
const FLOATS: usize = 28;

/// The only camera. Everything below is relative to the point every nested
/// world shrinks towards, so this framing is the same at every scale.
pub fn seat() -> Camera {
    Camera {
        eye: vec3(0., 0.40, 3.55),
        target: vec3(0., 0.42, 0.),
        fov_y: 0.72,
    }
}

/// How closed, inward-wound grids choose the far side of the pen.
#[derive(Clone, Copy, Default)]
pub enum Pen {
    #[default]
    Normal,
    Hull,
}

impl std::str::FromStr for Pen {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "normal" => Ok(Self::Normal),
            "hull" => Ok(Self::Hull),
            _ => Err("expected pen=normal or pen=hull"),
        }
    }
}

struct Part {
    indices: gpu::GridIndices,
    copies: u32,
    casters: u32,
    passes: [RenderPipeline; 2],
    outline: Option<RenderPipeline>,
}

struct Page {
    state: Buffer,
    group: BindGroup,
    parts: [Part; 5],
    /// Levels whose skin is small enough to cast without shading its passenger.
    casting: u32,
    press: RenderPipeline,
    plate: BindGroupLayout,
}

impl Page {
    fn new(d: &Device, pen: Pen) -> Self {
        let lens = LayerLayouts::new(d);
        let m = gpu::module(d, "Small Hours", include_str!("hours.wgsl"));
        let layout = gpu::layout(
            d,
            "Levels",
            ShaderStages::VERTEX_FRAGMENT,
            &[(0, Slot::Read)],
        );
        let state = gpu::buffer(
            d,
            "Levels",
            u64::from(LEVELS + 1) * FLOATS as u64 * 4,
            BufferUsages::STORAGE,
        );
        let group = gpu::group(d, &layout, &[(0, state.as_entire_binding())]);
        let part = |name: &str, columns, rows, copies| {
            let split = match (name, pen) {
                ("limb", Pen::Hull) => Some(("tubeFill", "tubePen")),
                ("tooth", Pen::Hull) => Some(("toothFill", "toothPen")),
                _ => None,
            };
            Part {
                outline: split.map(|(_, pen)| {
                    gpu::draw_with_raster(
                        d,
                        &m,
                        pen,
                        Some("outline"),
                        Stage::World,
                        None,
                        &[Some(&lens.lit), Some(&layout)],
                        gpu::Raster {
                            cull: Some(Face::Back),
                            ..Default::default()
                        },
                    )
                }),
                indices: gpu::GridIndices::new(d, columns, rows, gpu::SecondCorner::BottomLeft),
                copies,
                casters: if name == "tooth" {
                    2 * MOLARS_PER_SIDE
                } else {
                    copies
                },
                passes: [
                    gpu::draw(
                        d,
                        &m,
                        split.map_or(name, |(fill, _)| fill),
                        Some("ink"),
                        Stage::World,
                        None,
                        &[Some(&lens.lit), Some(&layout)],
                    ),
                    gpu::draw(
                        d,
                        &m,
                        &format!("{name}Sun"),
                        None,
                        Stage::Sun(DepthBiasState::default()),
                        None,
                        &[Some(&lens.frame), Some(&layout)],
                    ),
                ],
            }
        };
        let plate = gpu::layout(d, "Plate", ShaderStages::FRAGMENT, &[(1, Slot::Image)]);
        Self {
            parts: [
                part("skin", SKIN_COLS, SKIN_OUTER + SKIN_LIP + SKIN_INNER + 2, 1),
                part("limb", LIMB_COLS, LIMB_ROWS, LIMBS),
                part("tongue", TONGUE_COLS, TONGUE_ROWS, 1),
                part("tooth", TOOTH_COLS, TOOTH_ROWS, TEETH),
                part("bud", BUD_COLS, BUD_ROWS, BUDS),
            ],
            press: gpu::draw(
                d,
                &m,
                "cover",
                Some("press"),
                Stage::Cover,
                None,
                &[Some(&lens.lit), Some(&plate)],
            ),
            casting: LEVELS,
            state,
            group,
            plate,
        }
    }

    fn pose(&mut self, q: &Queue, t: f32) {
        let z = zoom(t);
        let first = z.floor() as i32 - 2;
        // Each world leans on the one that holds it. The point they all shrink
        // towards then solves p = seat + roll(p) / K.
        let lean = act::lean(t);
        let (a, b) = (1. - lean.cos() / K, lean.sin() / K);
        let d = a * a + b * b;
        let limit = vec3(
            (a * SEAT.x - b * SEAT.y) / d,
            (b * SEAT.x + a * SEAT.y) / d,
            SEAT.z * K / (K - 1.),
        );
        let mut bytes = Vec::with_capacity((LEVELS as usize + 1) * FLOATS * 4);
        self.casting = 0;
        for n in first..=first + LEVELS as i32 {
            let scale = K.powf(n as f32 - z);
            self.casting += u32::from(scale < 2.5);
            let at = -limit * scale;
            let place = [at.x, at.y, at.z, scale];
            let turn = lean * (z - n as f32);
            let spin = [turn.cos(), turn.sin(), lean.cos(), lean.sin()];
            for v in place.into_iter().chain(act::level(n, t)).chain(spin) {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        q.write_buffer(&self.state, 0, &bytes);
    }
}

impl Layer for Page {
    fn shadow(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.frame, &[]);
        p.set_bind_group(1, &self.group, &[]);
        for (i, part) in self.parts.iter().enumerate() {
            let levels = if i < 2 { self.casting } else { LEVELS };
            p.set_pipeline(&part.passes[1]);
            part.indices.draw(p, 0..part.casters * levels);
        }
    }
    fn world(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &self.group, &[]);
        for part in &self.parts {
            p.set_pipeline(&part.passes[0]);
            let count = part.copies * LEVELS;
            if let Some(outline) = &part.outline {
                part.indices.draw(p, 0..count);
                p.set_pipeline(outline);
                part.indices.draw(p, 0..count);
            } else {
                part.indices.draw(p, 0..2 * count);
            }
        }
    }
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Page {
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
        let group = gpu::group(l.device, &self.plate, &[(1, gpu::view(source))]);
        let mut p = e.draw("Press", target, Some(Color::TRANSPARENT));
        p.set_pipeline(&self.press);
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &group, &[]);
        p.draw(0..3, 0..1);
    }
}

pub use prism_shot_viewer::{block_on, Desk};

pub struct Hours {
    pub camera: Camera,
    page: Page,
    mesh: Mesh,
}

impl Hours {
    pub fn options() -> RendererOptions {
        RendererOptions {
            host_halo: true,
            defer_effects: true,
            shadow_size: Some(4096),
            ..Default::default()
        }
    }

    pub fn with_pen(d: &Device, pen: Pen) -> Self {
        Self {
            camera: seat(),
            page: Page::new(d, pen),
            mesh: Mesh::default(),
        }
    }

    /// Draw one instant. No state survives between calls.
    pub fn render(&mut self, desk: &mut Desk<'_>, t: f32, fixed: Option<Camera>) {
        let t = t.rem_euclid(SECONDS);
        self.camera = fixed.unwrap_or_else(seat);
        let Desk {
            renderer,
            device,
            queue,
            target,
            size,
        } = desk;
        let mut e = device.create_command_encoder(&Default::default());
        self.page.pose(queue, t);
        renderer.clip[0] = ClipRange::new(0.05, 400.);
        renderer.prepare_with_shadow(
            device,
            queue,
            &mut e,
            &self.mesh,
            Sun {
                direction: vec3(0.45, 0.62, 0.64).normalize(),
                time: t,
                speed: 0.,
                shaft: [0.; 4],
                bend: Default::default(),
            },
            Some(ShadowVolume {
                center: Vec3::ZERO,
                half: vec3(5., 5., 8.),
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
            &mut [&mut self.page]
        ));
        queue.submit([e.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn molars_keep_the_original_shadow_cutoff() {
        let lower = TEETH / 2;
        for j in 0..lower {
            let angle = ((j as f32 + 0.5) / lower as f32 * 2. - 1.) * 2.35;
            let casts = !(MOLARS_PER_SIDE..lower - MOLARS_PER_SIDE).contains(&j);
            assert_eq!(casts, angle.abs() >= 1.5);
        }
    }

    #[test]
    fn the_shader_agrees_on_the_loop_and_the_seat() {
        let source = include_str!("hours.slang");
        let literal = |name: &str| {
            let rest = source.split_once(name).expect(name).1;
            rest[..rest.find(';').expect("end")].trim().to_owned()
        };
        assert_eq!(literal("float SECONDS=").parse(), Ok(SECONDS));
        assert_eq!(literal("float K=").parse(), Ok(K));
        let seat = literal("float3 SEAT=float3(");
        let seat: Vec<f32> = seat
            .trim_end_matches(')')
            .split(',')
            .map(|v| v.parse().expect("number"))
            .collect();
        assert_eq!(seat, SEAT.to_array());
    }
}
