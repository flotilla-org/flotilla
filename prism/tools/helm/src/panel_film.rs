use super::{
    dawn, relationship, vec3, Camera, Composition, Mat3, Mesh, Mount, Relationship, Sample, Sun,
    Vec3, ViewRole, MM,
};
use prism_shot_viewer::Desk;

pub(super) struct Exposure {
    pub seconds: f32,
    pub fixed: Option<Camera>,
    pub frame: u64,
    pub sample: Sample,
    pub off: bool,
}

pub(super) fn scene(
    device: &wgpu::Device,
) -> Result<impl FnMut(&mut Desk<'_>, Exposure) -> Camera, Box<dyn std::error::Error>> {
    let recipes = relationship::recipes();
    let mut recipes = [
        Relationship::compile(&recipes[0])?,
        Relationship::compile(&recipes[1])?,
    ];
    let occurrence = "orbiting";
    if recipes.iter().any(|r| r.occurrence() != occurrence) {
        return Err("film host offers only the orbiting placement".into());
    }
    let mut mesh = Mesh::default();
    let base = mesh.geometry_mark();
    let mount = Mount {
        at: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    #[cfg(feature = "window")]
    let (mut sky, mut film) = dawn::layers(device);
    #[cfg(not(feature = "window"))]
    let (mut sky, mut film) = dawn::layers_for_depth(device, Default::default());
    Ok(
        move |desk: &mut Desk<'_>,
              Exposure {
                  seconds,
                  fixed,
                  frame,
                  sample,
                  off,
              }: Exposure| {
            mesh.rewind_geometry(base);
            let map = &mut recipes[usize::from(frame >= 180)];
            let active = !off && frame < 300;
            let mapped = if active {
                map.apply(occurrence, sample)
            } else {
                sample
            };
            mapped.playback().append(&mut mesh, Vec3::ZERO, 360. * MM);
            if active {
                map.append(occurrence, sample, mount, &mut mesh);
            }
            let camera = fixed.unwrap_or(Camera {
                eye: vec3(0.29 * (seconds * 0.86).sin(), 0.60, -0.54),
                target: vec3(0., 0.018, 0.),
                fov_y: 0.75,
            });
            let sun = Sun {
                direction: vec3(-0.65, 0.6, -0.32).normalize(),
                time: seconds,
                speed: 0.,
                shaft: [0.; 4],
                bend: Default::default(),
            };
            let mut encoder = desk.device.create_command_encoder(&Default::default());
            assert!(desk.renderer.compose_layered(
                desk.device,
                desk.queue,
                &mut encoder,
                desk.target,
                desk.size,
                Some((&mesh, sun)),
                Composition::Single {
                    camera,
                    original: false
                },
                ViewRole::Primary,
                &mut [&mut sky, &mut film]
            ));
            desk.queue.submit([encoder.finish()]);
            camera
        },
    )
}
