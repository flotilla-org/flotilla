//! Per-occurrence colour bindings for the spatial overview. See SPATIAL-COMPOSITION.md.
use glam::{vec3, Vec3};
use prism_core::mapping::Mapping;
#[cfg(any(test, feature = "rehearsal"))]
use prism_core::signal::Unit;
use wheelhouse_core::overview::spatial::Tile;

#[cfg_attr(not(any(test, feature = "rehearsal")), allow(dead_code))]
enum Input {
    Activity,
    Attention,
    Current,
}

pub(super) struct Accent(Mapping<Input>);

impl Accent {
    #[cfg(any(test, feature = "rehearsal"))]
    pub fn compile(text: &str) -> Result<Self, String> {
        Mapping::compile(
            text,
            |name| {
                Some((
                    match name {
                        "activity" => Input::Activity,
                        "attention" => Input::Attention,
                        "current" => Input::Current,
                        _ => return None,
                    },
                    Unit::Scalar,
                ))
            },
            &["print.dye", "palette.cool"],
        )
        .map(Self)
    }

    pub fn tint(&mut self, tile: &Tile, base: Vec3) -> Vec3 {
        let mut values = [None; 2];
        self.0.sample(
            |input| {
                Some(match input {
                    Input::Activity => (tile.status == 1) as u8 as f32,
                    Input::Attention => (tile.attention != 0) as u8 as f32,
                    Input::Current => (tile.current != 0) as u8 as f32,
                })
            },
            &mut values,
        );
        let [Some(strength), temperature] = values else { return base };
        let ink = vec3(1., 0.16, 0.04).lerp(vec3(0.07, 0.28, 1.), temperature.unwrap_or_default());
        base.lerp(ink, strength)
    }
}
