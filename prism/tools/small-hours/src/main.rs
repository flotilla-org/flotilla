use prism_shot_viewer::Film;
use small_hours::{Hours, SECONDS};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let pen = args
        .iter()
        .find_map(|a| a.strip_prefix("pen="))
        .unwrap_or("normal")
        .parse()
        .unwrap_or_else(|message| {
            eprintln!("{message}");
            std::process::exit(2);
        });
    Film {
        title: "Small Hours",
        duration: SECONDS,
        restart_resumes: true,
        options: Hours::options(),
    }
    .run(&args, move |device| {
        let mut scene = Hours::with_pen(device, pen);
        Box::new(move |desk, seconds, camera| {
            scene.render(desk, seconds, camera);
            scene.camera
        })
    });
}
