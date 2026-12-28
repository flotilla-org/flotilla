//! A second host. Shot Viewer supplies the device, lens overrides, time and target.
mod dawn;
mod instrument;
#[allow(
    dead_code,
    reason = "Film export has no pointer events or depth picking"
)]
mod relationship;
mod transport;
use glam::{vec3, Mat3, Vec3};
use instrument::{signal, Mount, Sample, MM};
use prism_panels::study::{self, Port};
use prism_world::{Camera, Composition, Mesh, Sun, ViewRole};
use relationship::Relationship;
use transport::Poses;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if transport::dispatch()? {
        return Ok(());
    }
    prism_shot_viewer::export("joints", 6., Default::default(), |device, args| {
        let mut poses = match args.iter().find_map(|v| v.strip_prefix("worker=")) {
            Some(path) => Poses::from_worker(std::fs::canonicalize(path)?)?,
            None => Poses::new()?,
        };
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
        let mut last = None;
        let mut epoch = 1;
        let off = args.iter().any(|v| v == "off");
        poses.prefetch(epoch, 114);
        Ok(Box::new(move |desk, seconds, fixed| {
            let frame = (seconds as f64 * 60. + 1e-5).floor() as u64;
            let tick = if frame < 200 { 114 + frame } else { frame - 56 };
            if last.is_some_and(|previous| tick < previous) {
                epoch += 1;
            }
            last = Some(tick);
            let sample = transport::wait_for_export(&mut poses, epoch, tick)
                .expect("film requires the requested source");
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
        }))
    })
}
