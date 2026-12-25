//! trace TAKE [TICKS]     print speed, bend and input along a take, for tuning the built-in rider
use prism_lampway::{
    course::Course,
    ride::{Ride, Take},
};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let take = Take::parse(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let step: u64 = a.get(2).map_or(120, |s| s.parse().unwrap());
    let mut r = Ride::new(std::sync::Arc::new(Course::new()));
    for i in take.0.iter() {
        if r.tick.is_multiple_of(step) {
            let k = r.course.at(r.distance()).curvature;
            println!(
                "{:5.1}s {:5.0}m v{:5.1} d{:5.2} R{:5.0} g{:4.1} {:4} {} slip {:.2}",
                r.seconds(),
                r.distance(),
                r.speed(),
                r.lateral(),
                (1. / k).clamp(-999., 999.),
                k.abs() * r.speed().powi(2),
                i.steer,
                i.flags(),
                r.now.slip
            );
        }
        r.step(*i);
    }
}
