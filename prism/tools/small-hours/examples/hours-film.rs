use small_hours::{Hours, SECONDS};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    prism_shot_viewer::export("hours", SECONDS, Hours::options(), |device, args| {
        let mut scene = Hours::with_pen(
            device,
            args.iter()
                .rev()
                .find_map(|a| a.strip_prefix("pen="))
                .unwrap_or("normal")
                .parse()?,
        );
        Ok(Box::new(move |desk, time, camera| {
            scene.render(desk, time, camera);
            scene.camera
        }))
    })
}
