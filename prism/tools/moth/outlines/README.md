# prism-outlines

Experimental CPU library for fixed-size signed fields. Depends only on
glam. No GPU, clock, application, controls or font dependencies.

* `LIBRARY` holds six generated symbols. Call `Symbol::draw` or use
  `Wax::blank` and paint additive or subtractive capsule strokes.
* `contours(&[&[Vec2]])` accepts closed polygons. Paths close implicitly
  and even-odd filling preserves holes. Flatten curves and centre them in
  the board first. Keep a margin of at least 0.35 board units on all
  sides. A future font adapter can supply glyph paths here.
* Board coordinates span 16 × 12 units around the origin with positive Y
  up. One unit spans 64 samples. Negative values are inside. `distances`
  rebuilds a field from its sign mask with two approximate chamfer sweeps.
  Use it on narrow brush fields before blending widely separated shapes.
* Reuse one `Morph::default()` and a separate destination `Wax::blank()`.
  Call `sample(&mut destination, &a, &b, Transition::Ripple, amount)`
  with an amount from zero to one. Blend and Sweep are also available.
  Positive output distances saturate at one unit. Interpolated fields
  approximate distance and can split into islands. Keep the destination
  buffer at its original extent.

The host owns sequencing, easing, transforms, colour, display and input.
See Moth's src/flight.rs for one example. This is a local experiment
outside the shared Prism engine workspace.
