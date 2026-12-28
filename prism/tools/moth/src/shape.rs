use glam::vec2;
pub use prism_outlines::*;
pub fn preset(n: u8) -> Wax {
    if n >= 3 {
        return LIBRARY[(n - 3) as usize].draw();
    }
    let mut s = Wax::blank();
    if n == 1 {
        for sign in [-1f32, 1.] {
            let mut line = |a, b, c, d, r| s.dab(vec2(sign * a, b), vec2(sign * c, d), r, false);
            line(0., 0., 4.35, 2.32, 1.57);
            line(1.9, 0., 4.2, 1.25, 1.42);
            line(3., 1.9, 5.64, 3.37, 0.8);
            line(0., 0., 2.86, -1.82, 1.69);
            line(2.34, -1.63, 3.84, -3.65, 0.54);
            line(0., -2.38, 0., 2.2, 0.65);
            line(0., 1.98, 1.26, 3.76, 0.105);
            line(1.26, 3.76, 1.26, 3.76, 0.21);
        }
    } else if n == 2 {
        s.dab(vec2(-4., 0.), vec2(4., 0.), 2.45, false);
        s.dab(vec2(-4., 0.), vec2(4., 0.), 1.18, true);
        s.dab(vec2(-2., 0.), vec2(2., 0.), 1.9, false);
    }
    s
}
