use vesper::{Vesper, SECONDS};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    prism_shot_viewer::export("vesper", SECONDS, Vesper::options(), |device, args| {
        let mut scene = Vesper::with_focus(device, vesper::FocusDepth::from_args(args));
        Ok(Box::new(move |desk, time, camera| {
            scene.render(desk, time, camera);
            scene.camera
        }))
    })
}
