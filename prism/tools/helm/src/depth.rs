//! An independently drawn opaque cover is invisible to the host's cap and rail test.
mod pearl;
use super::*;
use prism_world::{gpu, Layer, LayerEncoder, Lens, Resolve, Solid};

pub(super) struct Cover {
    vertices: Buffer,
    indices: Buffer,
}

impl Cover {
    pub(super) fn new(device: &Device, point: Vec3, eye: Vec3) -> Self {
        Self::quad(device, point.lerp(eye, 0.3), eye - point, 0.025)
    }

    fn quad(device: &Device, center: Vec3, direction: Vec3, radius: f32) -> Self {
        let normal = direction.normalize();
        let u = normal.cross(Vec3::Y).normalize() * radius;
        let v = normal.cross(u);
        let mut mesh = Mesh::default();
        for offset in [-u - v, u - v, u + v, -u + v] {
            mesh.vertex(center + offset, normal, vec3(1., 0.25, 0.01), 0.4, 0.4, 0.);
        }
        Self {
            vertices: gpu::filled(
                device,
                "Cover",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&mesh.geometry.vertices),
            ),
            indices: gpu::filled(
                device,
                "Cover",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&[0u32, 1, 2, 0, 2, 3]),
            ),
        }
    }
}

struct Receipt {
    camera: Camera,
    reversed: bool,
    pixel: usize,
    ray: Vec3,
    corners: [Vec3; 4],
    buffer: Buffer,
}

pub(super) struct Probe {
    film: dawn::Film,
    point: Vec3,
    pipeline: ComputePipeline,
    layout: BindGroupLayout,
    readings: Vec<Receipt>,
}

impl Layer for Cover {
    fn solid(&self) -> Option<Solid<'_>> {
        Some(Solid {
            vertices: &self.vertices,
            indices: &self.indices,
            count: 6,
        })
    }
}

impl Probe {
    pub(super) fn into_film(self) -> dawn::Film {
        self.film
    }
    pub(super) fn new(d: &Device, film: dawn::Film, point: Vec3) -> Self {
        let layout = gpu::layout(
            d,
            "Pick",
            ShaderStages::COMPUTE,
            &[(0, gpu::Slot::Image), (1, gpu::Slot::Write)],
        );
        let shader = gpu::module(
            d,
            "Pick",
            r#"
        @group(0) @binding(0) var axial: texture_2d<f32>;
        struct Probe { pixel: vec2u, inverse: f32 }
        @group(0) @binding(1) var<storage,read_write> probe: Probe;
        @compute @workgroup_size(1) fn pick() {
            probe.inverse = textureLoad(axial,vec2i(probe.pixel),0).r;
        }
    "#,
        );
        Self {
            film,
            point,
            pipeline: gpu::compute(d, &shader, "pick", &[Some(&layout)]),
            layout,
            readings: vec![],
        }
    }
    pub(super) fn contacts(&mut self, d: &Device, mount: Mount, frame: &Frame) -> Vec<bool> {
        self.readings
            .drain(..)
            .map(|r| visible(d, r, mount, frame))
            .collect()
    }
}

impl Layer for Probe {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Probe {
    fn display_linear_output(&self) -> bool {
        true
    }
    fn axial_depth(&self) -> bool {
        true
    }

    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let d = lens.device;
        let p = lens.view_projection.project_point3(self.point);
        let [w, h] = lens.size;
        let x = ((0.5 + p.x * 0.5) * w as f32) as u32;
        let y = ((0.5 - p.y * 0.5) * h as f32) as u32;
        assert!(p.x >= -1. && p.y <= 1. && x < w && y < h);
        let sample = gpu::filled(
            d,
            "Pick pixel",
            BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            bytemuck::cast_slice(&[x, y, 0u32, 0]),
        );
        let group = gpu::group(
            d,
            &self.layout,
            &[
                (0, gpu::view(lens.samples.axial.unwrap())),
                (1, sample.as_entire_binding()),
            ],
        );
        {
            let mut pass = e.compute("Helm pick");
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        let result = gpu::buffer(d, "Pick receipt", 4, BufferUsages::MAP_READ);
        e.encoder.copy_buffer_to_buffer(&sample, 8, &result, 0, 4);
        assert_eq!(lens.size, SIZE);
        let ndc = vec3(
            (2. * x as f32 + 1.) / w as f32 - 1.,
            1. - (2. * y as f32 + 1.) / h as f32,
            0.5,
        );
        let inverse = lens.view_projection.inverse();
        let ray = |p| inverse.project_point3(p) - lens.camera.eye;
        let dx = Vec3::X / w as f32;
        let dy = Vec3::Y / h as f32;
        self.readings.push(Receipt {
            camera: lens.camera,
            reversed: lens.reversed,
            pixel: ((y * w + x) * 4) as usize,
            ray: ray(ndc),
            corners: [ndc - dx - dy, ndc + dx - dy, ndc - dx + dy, ndc + dx + dy].map(ray),
            buffer: result,
        });
        self.film.resolve(lens, e, source, target);
    }
}

fn visible(d: &Device, reading: Receipt, mount: Mount, frame: &Frame) -> bool {
    let Receipt {
        camera,
        ray,
        corners,
        buffer,
        ..
    } = reading;
    let eye = camera.eye;
    let hit = mount
        .pick(frame, 1, eye, ray)
        .expect("host cap and rail hit");
    assert_eq!(hit.resolve(&1, frame).unwrap().0, "strip-2");
    buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    let bytes = buffer.slice(..).get_mapped_range().unwrap();
    let inverse = f32::from_ne_bytes(bytes[..].try_into().unwrap());
    assert!(inverse.is_finite() && inverse > 0.);
    exposed(inverse, camera, mount, ray, corners, &hit)
}

pub(super) fn exposed(
    inverse: f32,
    camera: Camera,
    mount: Mount,
    ray: Vec3,
    corners: [Vec3; 4],
    hit: &CapHit<u64>,
) -> bool {
    let eye = camera.eye;
    // Axial red stores the nearest MSAA sample, which need not be at
    // the pixel centre. Bound the whole pixel on the displayed cap plane
    // including the raised rubber ridges in panels/src/parts.rs.
    let top = ray * hit.t() + mount.axes.y_axis * (hit.relief_mm() * MM);
    let up = mount.axes.y_axis;
    let forward = (camera.target - eye).normalize();
    let nearest = corners
        .into_iter()
        .map(|dir| {
            let t = top.dot(up) / dir.dot(up);
            if !t.is_finite() || t <= 0. {
                return f32::INFINITY;
            }
            t * dir.dot(forward)
        })
        .fold(f32::INFINITY, f32::min);
    // Allow one binary16 relative step for the reciprocal in RG16Float.
    inverse > 0. && inverse * nearest <= 1. + 1. / 1024.
}

pub(super) fn verify(
    depth: prism_world::DepthPolicy,
    d: &Device,
    sky: &mut dawn::Dawn,
    film: dawn::Film,
    capture: &mut impl FnMut(&str, &Sea, &[Camera], &mut [&mut dyn Layer]) -> Vec<Vec<u8>>,
) {
    let mut sea = Sea::default();
    let mount = sea.at(114);
    let frame = signal(114).playback();
    mount.attach(&mut sea.world.output.mesh, &frame);
    let cameras = mount.cameras();
    let point = mount.point(frame.anchor("strip-2").unwrap().cap_mm(&frame).unwrap());
    let mut probe = Probe::new(d, film, point);
    let clear = capture("clear", &sea, &cameras, &mut [sky, &mut probe]);
    let mut cover = Cover::new(d, point, cameras[1].eye);
    let covered = capture(
        "covered",
        &sea,
        &cameras,
        &mut [sky, &mut cover, &mut probe],
    );
    for (i, reading) in probe.readings[..2].iter().enumerate() {
        let start = reading.pixel;
        assert_eq!(start, probe.readings[i + 2].pixel);
        let pixel = start..start + 4;
        assert_eq!(clear[i][pixel.clone()] == covered[i][pixel], i == 0);
    }
    let reversed = capture(
        "swapped",
        &sea,
        &[cameras[1], cameras[0]],
        &mut [sky, &mut cover, &mut probe],
    );
    // Mixed roles change the projection on swap. The matrix runner
    // compares those against the same lens in a uniform-depth run.
    if depth.reversed(ViewRole::Primary) == depth.reversed(ViewRole::Observer) {
        assert!(covered[0] == reversed[1] && covered[1] == reversed[0]);
    }
    drop(cover);
    assert!(capture("restored", &sea, &cameras, &mut [sky, &mut probe]) == clear);
    // A small plate sits within the rail height, above the moving cap.
    // The shallow ray passes under it while the close camera sees the plate.
    let up = mount.axes.y_axis;
    let mut plate = Cover::quad(d, point + up * (9. * MM), up, 14. * MM);
    let near = capture("plate", &sea, &cameras, &mut [sky, &mut plate, &mut probe]);
    let start = probe.readings[1].pixel;
    assert_ne!(&clear[1][start..start + 4], &near[1][start..start + 4]);
    if std::env::var_os("HELM_PEARL").is_some() {
        let mut object = pearl::Pearl::new(d, depth, point.lerp(cameras[1].eye, 0.3));
        let images = capture("pearl", &sea, &cameras, &mut [sky, &mut object, &mut probe]);
        for (i, (baseline, image)) in clear.iter().zip(&images).enumerate() {
            let pixel = probe.readings[i].pixel;
            assert_eq!(
                baseline[pixel..pixel + 4] == image[pixel..pixel + 4],
                i == 0
            );
            assert_eq!(baseline[..4], image[..4]);
        }
        let behind = point + (point - cameras[1].eye).normalize() * 0.06;
        let mut hidden = pearl::Pearl::new(d, depth, behind);
        let under = capture("under", &sea, &cameras, &mut [sky, &mut hidden, &mut probe]);
        let pixel = probe.readings[1].pixel;
        assert_eq!(&under[1][pixel..pixel + 4], &clear[1][pixel..pixel + 4]);
        let extra: Vec<_> = probe
            .readings
            .drain(10..)
            .map(|r| visible(d, r, mount, &frame))
            .collect();
        assert_eq!(extra, [true, false, true, true]);
        println!("Analytic depth accepted three exposed contacts and rejected the occluded one.");
    }
    for pair in probe.readings.as_chunks::<2>().0 {
        assert_eq!(pair[0].reversed, depth.reversed(ViewRole::Primary));
        assert_eq!(pair[1].reversed, depth.reversed(ViewRole::Observer));
    }
    let hits: Vec<_> = probe
        .readings
        .into_iter()
        .map(|r| visible(d, r, mount, &frame))
        .collect();
    assert_eq!(
        hits,
        [true, true, true, false, false, true, true, true, true, false]
    );
    println!("The host alone picks all ten. Depth accepts only the seven exposed contacts.");
}
