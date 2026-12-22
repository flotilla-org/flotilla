//! An external host selects two producers authored for separate patches.
#![cfg(all(feature = "bells", feature = "soundstage"))]
use prism_world::{Ground, Input, World, CHIMES, STRIKES, STUDIO_POOL};

#[test]
fn chimes_and_waveform_share_one_interference_field() {
    let mut both = World::default();
    let mut bells = World::default();
    let mut strip = World::default();
    both.select(&STUDIO_POOL, &[&CHIMES, &STRIKES]).unwrap();
    bells.select(&STUDIO_POOL, &[&CHIMES]).unwrap();
    strip.select(&STUDIO_POOL, &[&STRIKES]).unwrap();
    let mut wave = [0.; 256];
    wave[60] = 1.;
    let mut overlap = 0;
    // Follow a complete stroke and the wake after the near hammer lands.
    for n in 0..96 {
        let i = Input {
            state: [n as f32 / 60., 0., 0., 0., 0., 0., 0., 0.],
            ground: Ground::road(&wave),
            fingers: [None; 2],
        };
        both.extract(&STUDIO_POOL, &i);
        bells.extract(&STUDIO_POOL, &i);
        strip.extract(&STUDIO_POOL, &i);
        assert_eq!(both.output.contacts.len(), 13);
        let combined = both.pool.as_ref().unwrap().height(0., -3.9);
        // Halfway between the hammer and strike, compare both solos at this same tick.
        if [&bells, &strip].iter().all(|solo| {
            let height = solo.pool.as_ref().unwrap().height(0., -3.9);
            (combined - height).abs() > 1e-5
        }) {
            overlap += 1;
        }
    }
    assert!(overlap > 0);
    eprintln!("{overlap} of 96 ticks differ from both solo fields at the same sample");
}
