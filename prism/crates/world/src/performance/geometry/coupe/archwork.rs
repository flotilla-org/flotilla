use super::*;

const LINER: Finish = Shading::Plain.finish(v(0.006, 0.008, 0.011), 0.86, 0.);
const SEAL: Finish = Shading::Plain.finish(v(0.024, 0.026, 0.032), 0.58, 0.);
const ENAMEL: Finish = Shading::Plain.finish(v(0.71, 0.038, 0.014), 0.235, 0.);

pub(super) fn housing(m: &mut Model, s: f32, axle: f32, paint: Finish) {
    // The tub and folded returns close against both ends of the sill.
    let start = m.mesh.geometry.vertices.len();
    m.block(v(0.569 * s, 0.452, axle), v(0.079, 0.706, 0.94), LINER);
    for direction in [-1., 1.] {
        let z = axle + direction * LINER_SPAN;
        m.skin(1, 8, LINER, |u, t| {
            v(
                s * (0.57 + (width(z) - 0.57) * u),
                0.153 + 0.193 * t,
                z + direction * 0.012 * (1. - t).powi(2),
            )
        });
    }
    let arc = |t: f32| surface::sin_cos(t * TAU * 0.5);
    m.skin(6, 64, LINER, |u, t| {
        let (sin, cos) = arc(t);
        let z = axle + LINER_SPAN * cos;
        v(
            s * (0.56 + (width(z) - 0.56) * u),
            LINER_BASE + LINER_RISE * sin,
            z,
        )
    });
    // Approximate the unoccluded sky as the disc spanning the free
    // gap above the tread. Store the projected solid angle fraction in
    // the unused emission channel, with a dedicated wheel tub tag.
    for vertex in &mut m.mesh.geometry.vertices[start..] {
        let [x, _, z, _] = vertex.position;
        let depth = (width(z) - x.abs()).max(0.);
        let gap = LINER_RISE - crate::tyre::RADIUS;
        vertex.position[3] = 23.;
        vertex.color[3] = gap * gap / (gap * gap + depth * depth);
    }
    // Vary the rolled lip's projection toward the crown. The outer
    // shoulder returns to the original body inside the shut line.
    let rim = |t: f32, r: f32, offset: f32| {
        let (sin, cos) = arc(t);
        let z = axle + r * cos;
        v(
            s * (width(z) + offset * (0.55 + 0.45 * sin)),
            0.345 + r * sin,
            z,
        )
    };
    for (r0, x0, r1, x1, finish) in [
        (0.430, -0.036, 0.430, 0.016, LINER),
        (0.430, 0.016, 0.434, 0.021, SEAL),
        (0.434, 0.021, 0.439, 0.025, paint),
        (0.439, 0.025, 0.457, 0.025, paint),
        (0.457, 0.025, 0.462, 0.022, paint),
        (0.462, 0.022, 0.477, 0.002, paint),
        (0.477, 0.002, 0.481, 0.001, BLACK),
    ] {
        let strip = |u, t| rim(t, r0 + (r1 - r0) * u, x0 + (x1 - x0) * u);
        m.skin(1, 64, finish, strip);
        for t in [0., 1.] {
            let end = if t == 0. { 1. } else { -1. };
            m.skin(1, 4, finish, |u, k| {
                strip(u, t) + v(-s * 0.034 * k * k, -0.188 * k, end * 0.012 * k * k)
            });
        }
    }
    for i in 0..9 {
        let t = (i as f32 + 0.5) / 9.;
        m.lathe(
            rim(t, 0.448, 0.025),
            s * X,
            10,
            &[
                (-0.002, 0.007, BLACK),
                (0.002, 0.006, ALLOY),
                (0.003, 0.003, BLACK),
                (0.003, 0.0005, BLACK),
            ],
        );
    }
}

pub(super) fn caliper(m: &mut Model, s: f32) {
    // Fixed to the upright. Follow the drilled rotor inside the spokes.
    let section = |angle: f32| {
        let (sn, cs) = surface::sin_cos(angle);
        let radial = v(0., sn, -cs);
        let point = |x, r| X * (s * x) + radial * r;
        [
            point(0.086, 0.154),
            point(0.102, 0.154),
            point(0.110, 0.161),
            point(0.110, 0.203),
            point(0.103, 0.214),
            point(0.086, 0.214),
        ]
    };
    for i in 0..10 {
        m.loft(
            section(-0.49 + i as f32 * 0.098),
            section(-0.49 + (i + 1) as f32 * 0.098),
            [ENAMEL; 6],
        );
    }
    for end in [-0.49, 0.49] {
        let [a, b, c, d, e, f] = section(end);
        m.face([a, b, c, f], ENAMEL);
        m.face([c, d, e, f], ENAMEL);
    }
    for angle in [-0.32f32, 0., 0.32] {
        let (sn, cs) = surface::sin_cos(angle);
        let p = v(0.11 * s, 0.183 * sn, -0.183 * cs);
        m.lathe(
            p,
            X * s,
            12,
            &[
                (-0.002, 0.021, ENAMEL),
                (0.004, 0.017, LENS),
                (0.004, 0.006, METAL),
                (0.0045, 0.001, BLACK),
            ],
        );
    }
}
