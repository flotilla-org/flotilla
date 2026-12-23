use super::*;

const GRAPHITE: Finish = Shading::Plain.finish(v(0.062, 0.073, 0.103), 0.26, 0.);
const BRONZE: Finish = Shading::Plain.finish(v(0.49, 0.28, 0.12), 0.29, 0.);
const TITANIUM: Finish = Shading::Plain.finish(v(0.14, 0.22, 0.48), 0.17, 0.);

pub(super) fn exhaust(m: &mut Model, p: Vec3, i: usize) {
    // Staggered double-wall outlets. The rolled lip curls into a second
    // sleeve with a gap for the cooling air and a recessed soot-dark bore.
    let p = p - Z * (0.012 * (1 - i) as f32);
    m.lathe(
        p,
        -Z,
        64,
        &[
            (-0.021, 0.076, GRAPHITE),
            (0.006, 0.079, ALLOY),
            (0.010, 0.079, BRONZE),
            (0.024, 0.076, TITANIUM),
            (0.044, 0.076, METAL),
            (0.048, 0.075, METAL),
            (0.050, 0.073, ALLOY),
            (0.050, 0.071, GRAPHITE),
            (0.047, 0.070, BLACK),
            (0.008, 0.070, BLACK),
            (0.008, 0.062, ALLOY),
            (0.039, 0.062, BRONZE),
            (0.041, 0.060, METAL),
            (0.040, 0.058, GRAPHITE),
            (0.03, 0.058, BLACK),
            (-0.006, 0.054, BLACK),
            (-0.006, 0.001, BLACK),
        ],
    );
    for n in 0..24 {
        let (s, c) = surface::sin_cos(TAU * n as f32 / 24.);
        let radial = v(c, s, 0.);
        let root = p + radial * 0.066;
        m.blade(
            root - Z * 0.013,
            root - Z * 0.034,
            radial * 0.004,
            v(-s, c, 0.) * 0.0016,
            GRAPHITE,
        );
    }
}

pub(super) fn rear_aero(m: &mut Model, side: usize, trim: Finish) {
    // Small return faces on each opening catch the track lights. The
    // staggered rows stop short of the sloping inboard lamp edges.
    for row in 0..9 {
        let last = if side == 0 { 6 } else { 6 + row / 4 };
        for col in -last..=last - row % 2 {
            let x = (col as f32 + 0.5 * (row % 2) as f32) * 0.036;
            let y = 0.482 + row as f32 * 0.03118;
            let p = v(x, y, -2.069);
            let ring = |r| {
                std::array::from_fn::<_, 6, _>(|i| {
                    let (s, c) = surface::sin_cos(TAU * i as f32 / 6.);
                    p + v(s, c, 0.) * r
                })
            };
            let outer = ring(0.02078);
            let lip = ring(0.0177).map(|q| q - Z * 0.0016);
            let inner = ring(0.016).map(|q| q + Z * 0.026);
            m.loft(outer, lip, [ALLOY; 6]);
            m.loft(lip, inner, [GRAPHITE; 6]);
        }
    }
    for (y, span) in [(0.462, 0.254), (0.753, 0.254 + 0.07 * side as f32)] {
        m.block(v(0., y, -2.061), v(span * 2., 0.014, 0.037), GRAPHITE);
    }
    for s in [-1., 1.] {
        m.blade(
            v(s * 0.254, 0.466, -2.064),
            v(s * (0.254 + 0.07 * side as f32), 0.759, -2.061),
            X * 0.006,
            Z * 0.016,
            GRAPHITE,
        );
        for x in [0.33, 0.83] {
            m.lathe(
                v(s * x, 0.37, -2.07),
                -Z,
                24,
                &[
                    (0., 0.019, ALLOY),
                    (0.006, 0.017, METAL),
                    (0.008, 0.009, BLACK),
                    (0.008, 0.001, BLACK),
                ],
            );
        }
    }
    // Concave carbon undertray with a rising exit and swept vertical strakes.
    let edge = |u: f32| 0.086 + 0.050 * u.powi(4);
    m.skin(48, 12, CARBON, |u, t| {
        let x = 2. * u - 1.;
        v(
            x * (0.37 + 0.127 * t),
            edge(x) + 0.14 * (1. - t).powi(2),
            -1.94 - 0.236 * t,
        )
    });
    for j in -4..=4 {
        let x = j as f32 / 4.;
        let section = |t: f32| {
            let centre = v(
                x * (0.353 + 0.127 * t),
                edge(x) + 0.14 * (1. - t).powi(2),
                -1.94 - 0.236 * t,
            );
            let tip = centre + v(-0.051 * x, 0.235 - 0.056 * x * x - 0.067 * t * t, 0.038 * t);
            [
                centre - X * 0.006,
                centre + X * 0.006,
                tip + X * 0.004,
                tip - X * 0.004,
            ]
        };
        for k in 0..12 {
            m.loft(
                section(k as f32 / 12.),
                section((k + 1) as f32 / 12.),
                [BLACK, GRAPHITE, CARBON, GRAPHITE],
            );
        }
        m.face(section(1.), ALLOY);
    }
    m.skin(48, 1, trim, |u, t| {
        let x = 2. * u - 1.;
        v(x * 0.497, edge(x) - 0.009 * t, -2.176 + 0.005 * t)
    });
    m.block(v(0., 0.394, -2.077), v(0.233, 0.092, 0.024), GRAPHITE);
    for row in -1..=1 {
        for col in -4..=4 {
            let p = v(col as f32 * 0.023, 0.394 + row as f32 * 0.023, -2.09);
            m.lathe(
                p,
                -Z,
                12,
                &[
                    (0., 0.011, LENS),
                    (0.006, 0.009, TAIL),
                    (0.009, 0.001, TAIL),
                ],
            );
        }
    }
}
