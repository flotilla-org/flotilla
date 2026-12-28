//! A second host. Shot Viewer supplies the device, lens overrides, time and target.
mod dawn;
mod instrument;
mod panel_film;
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
        let mut scene = panel_film::scene(device)?;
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
            scene(
                desk,
                panel_film::Exposure {
                    seconds,
                    fixed,
                    frame,
                    sample,
                    off,
                },
            )
        }))
    })
}
