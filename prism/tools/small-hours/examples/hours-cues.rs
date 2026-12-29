//! Sample the actual scene clock for the offline sound pass.
use small_hours::{voices, zoom, SECONDS};
fn main() {
    println!("{SECONDS}");
    for cue in voices() {
        println!(
            "voice {} {} {} {} {}",
            cue.level, cue.start, cue.part, cue.full, cue.close
        );
    }
    // Sampling a whole number of milliseconds includes the final hold.
    for ms in 0..(SECONDS * 1000.) as u32 {
        let t = ms as f32 / 1000.;
        println!("zoom {t} {}", zoom(t));
    }
}
