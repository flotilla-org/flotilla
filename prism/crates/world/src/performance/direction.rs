//! Adapter for the original performance bank. Simulation never chooses the lens.
use super::*;

pub enum Shot {
    Default,
    #[cfg(feature = "boats")]
    Swell,
    #[cfg(feature = "soundstage")]
    Booth,
    #[cfg(feature = "racing")]
    Race(RaceDrive),
}

impl Shot {
    pub fn camera(&self, index: u8) -> Camera {
        match self {
            #[cfg(feature = "boats")]
            Self::Swell => swell::camera(index),
            #[cfg(feature = "soundstage")]
            Self::Booth => soundstage::lens(index),
            #[cfg(feature = "racing")]
            Self::Race(drive) if index == 0 => dynamics::chase(drive.seconds, drive.lead),
            #[cfg(feature = "racing")]
            Self::Race(_) if index == 1 => Camera {
                eye: Vec3::new(4.33, 3.62, -0.26),
                target: Vec3::new(1.38, 0.45, 0.),
                fov_y: 1.44,
            },
            _ => camera(index),
        }
    }
}

#[cfg(feature = "racing")]
fn drive(state: [f32; 8]) -> RaceDrive {
    RaceDrive {
        seconds: state[0],
        lead: state[3],
    }
}

#[cfg(feature = "racing")]
pub(super) fn inertial_race(input: &Input, out: &mut Output) {
    let command = drive(input.state);
    let pose = out
        .memory
        .edit::<super::lead::Lead>()
        .sample(command.seconds, command.lead);
    command.place(&input.ground, out, pose.into());
}

#[cfg(feature = "racing")]
pub(super) fn race(input: &Input, out: &mut Output) {
    drive(input.state).advance(&input.ground, out)
}

#[cfg(feature = "boats")]
pub(crate) fn boat_drive(state: [f32; 8]) -> BoatDrive {
    BoatDrive {
        seconds: state[0],
        lead: state[3],
    }
}

#[cfg(feature = "boats")]
pub(crate) fn hulls(input: &Input, out: &mut Output) {
    boat_drive(input.state).advance(&input.ground, out)
}

/// Place both boats using the original performance bank.
#[cfg(feature = "boats")]
pub fn fleet(pool: &Pool, mesh: &mut Mesh, state: [f32; 8]) -> [VehiclePose; 2] {
    boat_drive(state).fleet(pool, mesh)
}

#[cfg(feature = "bells")]
pub(super) fn chimes(input: &Input, out: &mut Output) {
    bells::BellDrive {
        seconds: input.state[0],
        accent: input.state[5],
        levels: std::array::from_fn(|j| input.ground.wave[60 + j * 7]),
    }
    .advance(out);
}

fn shot(state: [f32; 8]) -> Shot {
    match state[6] {
        #[cfg(feature = "racing")]
        6. => Shot::Race(drive(state)),
        #[cfg(feature = "soundstage")]
        8. => Shot::Booth,
        #[cfg(feature = "boats")]
        15. => Shot::Swell,
        _ => Shot::Default,
    }
}

pub fn viewpoint(index: u8, state: [f32; 8]) -> Camera {
    shot(state).camera(index)
}

#[cfg(feature = "performance")]
impl Sun {
    pub fn performance(state: [f32; 8]) -> Self {
        let level = if state[4] < 0. {
            0.32
        } else {
            state[4].min(1.)
        };
        let elevation = 0.138 + 0.13 * level + 0.04 * state[5].clamp(0., 1.);
        Self {
            bend: Bend::default(),
            shaft: [0.; 4],
            time: state[0],
            speed: if matches!(shot(state), Shot::Race(_)) {
                RACE.speed
            } else {
                0.
            },
            direction: Vec3::new(-0.4, elevation, 1.).normalize(),
        }
    }
}
