//! The deck and course share the ring generator. Only the visible span
//! is converted to world vertices, once for every view of a scene tick.
use std::sync::Arc;
use wgpu::{util::DeviceExt, *};
/// One column per 4 ms in both views. Bound each strip to its world footprint.
#[derive(Clone, Copy, PartialEq)]
pub enum Course {
    Swell,
    Wake,
}
impl Course {
    fn span(self) -> (u32, u32, f32) {
        match self {
            Self::Swell => (1288, 304, SWELL_SPEED),
            Self::Wake => (512, 64, crate::rail::WAKE_SPEED),
        }
    }
}

pub(crate) const WAKE_SPEED: f32 = 22.;
pub(crate) const SWELL_SPEED: f32 = 10.;
const HEIGHT: f32 = 1.05;

fn rail_poses(offset: f32) -> [crate::render::parts::Pose; 2] {
    [-offset, offset].map(|x| crate::render::parts::translated([x, HEIGHT, 0.]))
}

const ROWS: u32 = 192;
pub const TILE_BYTES: usize = (8192 + 1230 * 3) * 8;

#[derive(Clone)]
pub struct Matter {
    pub bins: Arc<[u8]>,
    pub start: f32,
    pub controls: [f32; 5], // profile, deck, brightness, twist, stereo roll
}
/// A point along an edge of the swept shell at a fractional world station.
#[derive(Clone, Copy)]
pub struct ShellAnchor {
    pub z: f32,
    pub weight: f32,
    pub row: u32,
}
/// GPU-swept matter. Update once before preparation and keep this layer
/// attached for every lens. A single bank is mirrored to both sides.
#[derive(Default)]
pub struct RailLayer {
    rails: [Option<Rail>; 2],
}
impl RailLayer {
    pub(crate) fn active(&self) -> bool {
        self.rails[0].is_some()
    }

    /// Banks supply matter, source seconds and scale. A missing left bank
    /// or invalid tile clears both sides and returns false.
    pub fn update(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        course: Course,
        offset: f32,
        banks: [Option<(&Matter, f32, f32)>; 2],
    ) -> bool {
        if banks[0].is_none()
            || banks
                .iter()
                .flatten()
                .any(|(m, _, _)| m.bins.len() != crate::TILE_BYTES)
        {
            self.rails = [None, None];
            return false;
        }
        for (slot, source) in self.rails.iter_mut().zip(banks) {
            if let Some((m, sec, scale)) = source {
                if slot.as_ref().is_some_and(|r| r.course != course) {
                    *slot = None;
                }
                slot.get_or_insert_with(|| Rail::new(d, course))
                    .update(q, e, m, sec, scale, offset);
            } else {
                *slot = None;
            }
        }
        true
    }
}
impl crate::Layer for RailLayer {
    fn aim(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        frame: &Buffer,
        anchor: ShellAnchor,
    ) -> bool {
        let Some(left) = self.rails[0].as_mut().filter(|r| r.visible) else {
            return false;
        };
        left.aim(d, q, e, frame, anchor);
        true
    }
    fn instances(
        &self,
        submerged: bool,
        submit: &mut dyn FnMut(crate::Solid<'_>, &Buffer, std::ops::Range<u32>),
    ) {
        for (i, rail) in self.rails.iter().flatten().enumerate() {
            if !rail.visible || (submerged && rail.dry) {
                continue;
            }
            let (columns, _, _) = rail.course.span();
            let start = i as u32;
            let end = if self.rails[1].is_none() {
                2
            } else {
                start + 1
            };
            submit(
                crate::Solid {
                    vertices: &rail.vertices,
                    indices: &rail.indices,
                    count: 6 * rail.rows * (columns - 1),
                },
                &rail.offsets,
                start..end,
            );
        }
    }
}
struct Rail {
    aim: ComputePipeline,
    lens: Option<(Buffer, BindGroup)>,
    anchor: Buffer,
    pub course: Course,
    visible: bool,
    dry: bool,
    uniform: Buffer,
    bins: Buffer,
    vertices: Buffer,
    indices: Buffer,
    offsets: Buffer,
    form: (ComputePipeline, BindGroup),
    sweep: (ComputePipeline, BindGroup),
    cached: Option<Matter>,
    rows: u32,
}
impl Rail {
    pub fn new(d: &Device, course: Course) -> Self {
        let (columns, _, _) = course.span();
        use BufferUsages as U;
        let shader = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("Matter in Prism"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("shaders/types.wgsl"),
                    "\n",
                    include_str!("shaders/solid.wgsl"),
                    "\n",
                    include_str!("rail.wgsl")
                )
                .into(),
            ),
        });
        let buf = |size, usage| {
            d.create_buffer(&BufferDescriptor {
                label: Some("Prism Matter"),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let uniform = buf(104 * 4, U::UNIFORM | U::COPY_DST);
        let bins = buf(TILE_BYTES as u64, U::STORAGE | U::COPY_DST);
        let rings = buf(6144 * 192 * 16, U::STORAGE);
        let vertices = buf(
            u64::from(columns * ROWS) * 48,
            U::STORAGE | U::VERTEX | if cfg!(test) { U::COPY_SRC } else { U::empty() },
        );
        let pipeline = |name| {
            d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(name),
                layout: None,
                module: &shader,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let pass = |name, bindings: &[(u32, &Buffer)]| {
            let pipeline = pipeline(name);
            let group = d.create_bind_group(&BindGroupDescriptor {
                label: Some(name),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &bindings
                    .iter()
                    .map(|&(binding, buffer)| BindGroupEntry {
                        binding,
                        resource: buffer.as_entire_binding(),
                    })
                    .collect::<Vec<_>>(),
            });
            (pipeline, group)
        };
        let form = pass("form", &[(0, &uniform), (1, &bins), (2, &rings)]);
        let sweep = pass(
            "sweep",
            &[(0, &uniform), (1, &bins), (3, &rings), (5, &vertices)],
        );
        let mut ix = Vec::new();
        // Draw adjacent faces together for reuse in the vertex cache.
        for block in (0..ROWS).step_by(8) {
            for i in 0..columns - 1 {
                for j in block..block + 8 {
                    let next = if j < 96 {
                        (j + 1) % 96
                    } else {
                        j / 4 * 4 + (j + 1) % 4
                    };
                    let a = i * ROWS + j;
                    let b = i * ROWS + next;
                    ix.extend([a, b, a + ROWS, b, b + ROWS, a + ROWS]);
                }
            }
        }
        let indices = d.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&ix),
            usage: U::INDEX,
        });
        let offsets = d.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&rail_poses(5.1)),
            usage: U::VERTEX | U::COPY_DST | U::STORAGE,
        });
        let anchor = buf(16, U::UNIFORM | U::COPY_DST);
        Self {
            aim: pipeline("aim"),
            lens: None,
            anchor,
            course,
            visible: false,
            dry: false,
            uniform,
            bins,
            vertices,
            indices,
            offsets,
            form,
            sweep,
            cached: None,
            rows: 96,
        }
    }
    pub fn update(
        &mut self,
        q: &Queue,
        e: &mut CommandEncoder,
        m: &Matter,
        sec: f32,
        scale: f32,
        offset: f32,
    ) {
        // solid.wgsl bounds the rotated shell and strands to radii .96
        // and .98. Course bends leave Y unchanged. Allow for rounding.
        self.dry = scale * 0.98 < HEIGHT - 0.001;
        self.visible = scale > 0.001;
        if !self.visible {
            return;
        }
        let (columns, behind, speed) = self.course.span();
        let fresh = self
            .cached
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(&old.bins, &m.bins));
        if fresh {
            q.write_buffer(&self.bins, 0, &m.bins);
            self.rows = if m.bins[9422 * 8..].iter().any(|&b| b != 0) {
                ROWS
            } else {
                96
            };
        }
        let mut state = [0f32; 104];
        state[3..8].copy_from_slice(&m.controls);
        state[8] = (sec - m.start) * 250.;
        state[9] = speed / 250.;
        q.write_buffer(&self.offsets, 0, bytemuck::cast_slice(&rail_poses(offset)));
        state[10] = scale;
        state[11] = behind as f32;
        q.write_buffer(&self.uniform, 0, bytemuck::cast_slice(&state));
        let mut run = |(pipeline, group): &(ComputePipeline, BindGroup), x, y| {
            let mut pass = e.begin_compute_pass(&ComputePassDescriptor::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(x, y, 1);
        };
        if fresh
            || self
                .cached
                .as_ref()
                .is_some_and(|old| old.controls != m.controls)
        {
            run(&self.form, 768, 15);
            self.cached = Some(m.clone());
        }
        run(&self.sweep, columns / 8, self.rows / 8);
    }
    fn aim(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        frame: &Buffer,
        anchor: ShellAnchor,
    ) {
        // The sweep can serve several renderers on one device. Never
        // correct a previous observer's frame after switching targets.
        if self.lens.as_ref().is_none_or(|(old, _)| old != frame) {
            let entries = [
                (0, &self.uniform),
                (5, &self.vertices),
                (6, frame),
                (7, &self.anchor),
                (8, &self.offsets),
            ]
            .map(|(binding, b)| BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            });
            let group = d.create_bind_group(&BindGroupDescriptor {
                label: Some("aim"),
                layout: &self.aim.get_bind_group_layout(0),
                entries: &entries,
            });
            self.lens = Some((frame.clone(), group));
        }
        q.write_buffer(
            &self.anchor,
            0,
            bytemuck::cast_slice(&[anchor.z, anchor.weight, anchor.row as f32, 0.]),
        );
        let mut pass = e.begin_compute_pass(&ComputePassDescriptor::default());
        pass.set_pipeline(&self.aim);
        pass.set_bind_group(0, &self.lens.as_ref().unwrap().1, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
}

#[test]
fn trips_cover_the_same_horizon_at_deck_resolution() {
    for course in [Course::Swell, Course::Wake] {
        let (width, behind, speed) = course.span();
        assert_eq!(width % 8, 0);
        assert!((width - behind - 2) as f32 * speed / 250. >= 39.);
        if course == Course::Wake {
            assert!(((behind + 1) as f32 * speed / 250.) < 6.);
        }
    }
}

#[test]
#[ignore = "requires Metal"]
fn lens_tracks_a_fractional_shell_edge() -> Result<(), Box<dyn std::error::Error>> {
    use crate::block_on;
    use glam::{vec3, Mat4, Vec3};
    use BufferUsages as U;
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, q) = block_on(adapter.request_device(&Default::default()))?;
    let make = |size, usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let frame = make(128, U::STORAGE | U::COPY_DST | U::COPY_SRC);
    let read = make(160, U::COPY_DST | U::MAP_READ);
    let mut rail = Rail::new(&device, Course::Wake);
    let m = Matter {
        bins: vec![144; TILE_BYTES].into(),
        start: 0.,
        controls: [8., 0., 0.36, 0.35, 0.],
    };
    let camera = crate::Camera {
        eye: vec3(-2., 2., -3.),
        target: vec3(-3., 1., 5.),
        fov_y: 0.57,
    };
    for (aspect, weight) in [(1.78, 1.), (0.6, 1.), (1., 0.35)] {
        let view = camera.matrix(aspect);
        q.write_buffer(
            &frame,
            0,
            bytemuck::cast_slice(&[view.to_cols_array(), view.inverse().to_cols_array()]),
        );
        let mut e = device.create_command_encoder(&Default::default());
        let sec = 4.001;
        rail.update(&q, &mut e, &m, sec, 0.67, 3.75);
        assert!(rail.dry);
        let anchor = ShellAnchor {
            z: 5.32,
            row: 36,
            weight,
        };
        rail.aim(&device, &q, &mut e, &frame, anchor);
        e.copy_buffer_to_buffer(&frame, 0, &read, 0, 128);
        // Recover the two actual swept endpoints independently of the lens.
        let at = 64. + (sec * 250.).fract() + anchor.z * 250. / crate::rail::WAKE_SPEED;
        for j in 0..2 {
            let vertex = (at as u64 + j) * 192 + 36;
            e.copy_buffer_to_buffer(&rail.vertices, vertex * 48, &read, 128 + 16 * j, 16);
        }
        q.submit([e.finish()]);
        read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        device.poll(PollType::wait_indefinitely())?;
        {
            let raw = read.slice(..).get_mapped_range()?;
            let f = bytemuck::cast_slice::<u8, f32>(&raw);
            let projected = Mat4::from_cols_slice(&f[..16]);
            let inverse = Mat4::from_cols_slice(&f[16..32]);
            let point = Vec3::from_slice(&f[32..]).lerp(Vec3::from_slice(&f[36..]), at.fract())
                + vec3(-3.75, 1.05, 0.);
            assert!((point.z - anchor.z).abs() < 1e-4);
            let before = view.project_point3(point).truncate();
            let after = projected.project_point3(point).truncate();
            assert!(before.length() > 0.05);
            assert!((after - before * (1. - weight)).length() < 1e-4);
            assert!((projected * inverse).abs_diff_eq(Mat4::IDENTITY, 0.0002));
        }
        read.unmap();
    }
    // A larger bank may cross the waterline and must still refract.
    let mut e = device.create_command_encoder(&Default::default());
    rail.update(&q, &mut e, &m, 4.001, 1.2, 3.75);
    assert!(!rail.dry);
    q.submit([e.finish()]);
    Ok(())
}
