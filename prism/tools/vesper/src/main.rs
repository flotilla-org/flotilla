use prism_shot_viewer::Film;
use vesper::{Vesper, SECONDS};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let focus = vesper::FocusDepth::from_args(&args);
    Film {
        title: "Vesper",
        duration: SECONDS,
        restart_resumes: false,
        options: Vesper::options(),
    }
    .run(&args, move |device| {
        let mut scene = Vesper::with_focus(device, focus);
        Box::new(move |desk, seconds, camera| {
            scene.render(desk, seconds, camera);
            scene.camera
        })
    });
}
