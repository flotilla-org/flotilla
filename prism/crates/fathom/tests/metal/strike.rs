//! Isolate raster variation at the strike without advancing the school or
//! rebuilding its shadows. The director's first draw fills the indirect lists.
use super::{gpu, pixels_at, school, Composition, Fathom, Layer, Renderer, ViewRole};
use prism_world::Lens;
use wgpu::RenderPass;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Passes {
    Full,
    FixedList,
    ShadowsOnly,
    WithoutMedium,
}

struct Empty;
impl Layer for Empty {}

struct School<'a> {
    source: &'a prism_fathom::Shoal,
    passes: Passes,
}

impl Layer for School<'_> {
    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        if self.passes != Passes::ShadowsOnly {
            self.source.world(lens, pass);
        }
    }
}

#[test]
#[ignore = "requires GPU, 1080p readbacks"]
fn held_strike() {
    const SIZE: [u32; 2] = [1920, 1080];
    let (d, q) = gpu();
    let mut renderer = Renderer::with_options(&d, super::FORMAT, Fathom::options());
    let mut scene = Fathom::new(&d, &q, 120_000);
    scene.advance(&d, &q, 31.);
    let director = pixels_at(&d, &q, SIZE, |e, view| {
        assert!(scene.compose(&mut renderer, &d, &q, e, view, SIZE));
    });
    let initial = school(&d, &q, &scene);
    let shadows = renderer.shadow_passes();
    assert!(shadows > 0);
    for passes in [
        Passes::Full,
        Passes::FixedList,
        Passes::ShadowsOnly,
        Passes::WithoutMedium,
    ] {
        let mut draw = || {
            pixels_at(&d, &q, SIZE, |e, view| {
                let mut frozen = School {
                    source: &scene.shoal,
                    passes,
                };
                let fish: &mut dyn Layer = if passes == Passes::Full {
                    &mut scene.shoal
                } else {
                    &mut frozen
                };
                // Removing a slot would invalidate the prepared sun map.
                let mut empty = Empty;
                let medium: &mut dyn Layer = if passes == Passes::WithoutMedium {
                    &mut empty
                } else {
                    &mut scene.medium
                };
                let mut layers: [&mut dyn Layer; 5] = [
                    &mut scene.ocean,
                    fish,
                    medium,
                    &mut scene.living,
                    &mut scene.optics,
                ];
                assert!(renderer.compose_layered(
                    &d,
                    &q,
                    e,
                    view,
                    SIZE,
                    None,
                    Composition::Single {
                        camera: scene.camera,
                        original: false
                    },
                    ViewRole::Primary,
                    &mut layers
                ));
            })
        };
        let mut previous = draw();
        let changed = director
            .iter()
            .zip(&previous)
            .filter(|(a, b)| a != b)
            .count();
        match passes {
            Passes::Full | Passes::FixedList => assert!(changed < director.len() / 100),
            _ => assert!(changed > director.len() / 100),
        }
        let mut varying = 0;
        let mut peak = 0;
        let mut largest = 0;
        for _ in 0..40 {
            let mut channels = 0;
            let image = draw();
            for (&a, &b) in previous.iter().zip(&image) {
                if a != b {
                    peak = peak.max(a.abs_diff(b));
                    channels += 1;
                }
            }
            varying += usize::from(channels != 0);
            largest = largest.max(channels);
            previous = image;
        }
        eprintln!(
            "{passes:?}: {varying}/40 adjacent pairs differ, max {largest} channels, peak {peak}"
        );
        assert_eq!(renderer.resolved_reuses(), 0);
        assert_eq!(renderer.shadow_passes(), shadows);
        assert_eq!(renderer.prepare_count(), 1);
        assert!(initial == school(&d, &q, &scene));
    }
}
