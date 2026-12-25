//! A game controller through SDL. SDL opens no window here and winit keeps the
//! event loop, so the state is polled once a frame.
use crate::hands::Held;
use prism_lampway::ride::{Event, Ride};
use sdl3::{
    gamepad::{Axis, Button, Gamepad},
    sys::events::{SDL_FlushEvents, SDL_EVENT_FINGER_DOWN, SDL_EVENT_JOYSTICK_AXIS_MOTION},
    GamepadSubsystem,
};
use std::time::Instant;

/// Pressed since the last poll, for what the keyboard has letters for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Camera,
    Slow,
    Pause,
    Restart,
    /// Switched off, out of reach or out of charge.
    Gone,
}

const PRESSES: [(Button, Press); 4] = [
    (Button::North, Press::Camera),
    (Button::LeftShoulder, Press::Slow),
    (Button::Start, Press::Pause),
    (Button::Back, Press::Restart),
];

pub struct Pad {
    sdl: GamepadSubsystem,
    open: Option<Gamepad>,
    down: [bool; PRESSES.len()],
    looked: Option<Instant>,
    felt: Felt,
}

impl Pad {
    pub fn new() -> Result<Self, sdl3::Error> {
        // SDL would take Ctrl-C, and drop input because it has no window.
        sdl3::hint::set("SDL_NO_SIGNAL_HANDLERS", "1");
        sdl3::hint::set("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1");
        Ok(Self {
            sdl: sdl3::init()?.gamepad()?,
            open: None,
            down: Default::default(),
            looked: None,
            felt: Felt::default(),
        })
    }

    /// What is held, and what was just pressed. Finds a controller that is
    /// switched on or comes back during the ride.
    pub fn poll(&mut self) -> (Held, Vec<Press>) {
        self.sdl.update();
        // Nobody reads the queue. SAFETY: SDL is initialised while `sdl` lives.
        unsafe {
            SDL_FlushEvents(
                SDL_EVENT_JOYSTICK_AXIS_MOTION.0,
                SDL_EVENT_FINGER_DOWN.0 - 1,
            )
        };
        if self.open.as_ref().is_some_and(|p| !p.connected()) {
            println!("controller gone");
            self.open = None;
            self.down = Default::default();
            return (Held::default(), vec![Press::Gone]);
        }
        if self.open.is_none() && self.looked.is_none_or(|t| t.elapsed().as_secs_f32() > 0.5) {
            self.looked = Some(Instant::now());
            if let Some(&id) = self.sdl.gamepads().unwrap_or_default().first() {
                match self.sdl.open(id) {
                    Ok(p) => {
                        println!("controller: {}", p.name().unwrap_or_default());
                        self.open = Some(p);
                    }
                    Err(e) => eprintln!("controller: {e}"),
                }
            }
        }
        let Some(p) = &self.open else {
            return Default::default();
        };
        let mut pressed = Vec::new();
        for ((button, press), was) in PRESSES.iter().zip(&mut self.down) {
            let now = p.button(*button);
            if now && !*was {
                pressed.push(*press);
            }
            *was = now;
        }
        let pulled = |axis| p.axis(axis) > 8000;
        let held = Held {
            left: p.button(Button::DPadLeft),
            right: p.button(Button::DPadRight),
            tuck: pulled(Axis::TriggerRight) || p.button(Button::DPadUp),
            brake: pulled(Axis::TriggerLeft) || p.button(Button::DPadDown),
            slide: p.button(Button::South) || p.button(Button::RightShoulder),
            stick: steer(p.axis(Axis::LeftX)),
        };
        (held, pressed)
    }

    /// Let the hands feel slides, landings, the bank, and each lamp.
    pub fn feel(&mut self, ride: &Ride, live: bool) {
        let [low, high] = self.felt.next(ride, live);
        let Some(p) = &mut self.open else { return };
        let stale = self
            .felt
            .sent_at
            .is_none_or(|t| t.elapsed().as_millis() > 100);
        let now = [low, high].map(|x| (x.clamp(0., 1.) * 16.).round() as u16 * 4095);
        // Bluetooth cannot take a message every frame.
        if now != self.felt.sent || (stale && now != [0, 0]) {
            // Some controllers have no motors.
            let _ = p.set_rumble(now[0], now[1], 250);
            self.felt.sent = now;
            self.felt.sent_at = Some(Instant::now());
        }
    }
}

/// A worn stick rests off centre and may never reach its end.
fn steer(raw: i16) -> f32 {
    let x = f32::from(raw) / 32767.;
    let t = ((x.abs() - 0.12) / (0.92 - 0.12)).clamp(0., 1.);
    // Finer near the middle, where most of a ride is steered.
    t.powf(1.4) * x.signum()
}

#[derive(Default)]
struct Felt {
    heard: usize,
    kick: [f32; 2],
    at: f32,
    sent: [u16; 2],
    sent_at: Option<Instant>,
}

impl Felt {
    /// Strength of the heavy and the light motor.
    fn next(&mut self, ride: &Ride, live: bool) -> [f32; 2] {
        // A restart begins a new list.
        if ride.events.len() < self.heard || ride.seconds() < self.at {
            *self = Self {
                sent: self.sent,
                sent_at: self.sent_at,
                ..Default::default()
            };
        }
        let fade = (-(ride.seconds() - self.at) * 11.).exp();
        self.at = ride.seconds();
        self.kick = self.kick.map(|k| k * fade);
        for (_, e) in &ride.events[self.heard..] {
            let hit = match e {
                Event::Lit { .. } => [0.10, 0.55],
                Event::Struck { speed } => [0.45 + speed * 0.05, 0.6],
                Event::Landed { speed } => [0.25 + speed * 0.12, 0.2],
                Event::Missed { .. } | Event::Finished => continue,
            };
            self.kick = [0, 1].map(|i| self.kick[i].max(hit[i]));
        }
        self.heard = ride.events.len();
        if !live {
            return [0.; 2];
        }
        let grind = if ride.sliding() {
            ride.speed() / 25.
        } else {
            0.
        };
        [
            self.kick[0].max(grind * 0.16),
            self.kick[1].max(grind * 0.32),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hands::Hands;
    use sdl3::sys::{gamepad::*, joystick::*};

    #[test]
    fn a_resting_stick_is_still_and_a_worn_one_reaches_full_lock() {
        assert_eq!(steer(3500), 0.);
        assert_eq!(steer(-3500), 0.);
        assert_eq!(steer(30500), 1.);
        assert_eq!(steer(i16::MIN), -1.);
        assert!((0.15..0.45).contains(&steer(16000)), "{}", steer(16000));
    }

    /// From SDL's own virtual controller to the input that a take stores.
    #[test]
    fn a_controller_steers_slides_and_presses_once() {
        let mut pad = Pad::new().unwrap();
        let buttons = [SDL_GAMEPAD_BUTTON_SOUTH, SDL_GAMEPAD_BUTTON_NORTH].map(|b| b.0);
        let axes = [SDL_GAMEPAD_AXIS_LEFTX, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER].map(|a| a.0);
        let desc = SDL_VirtualJoystickDesc {
            version: size_of::<SDL_VirtualJoystickDesc>() as u32,
            r#type: SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16,
            naxes: SDL_GAMEPAD_AXIS_COUNT.0 as u16,
            nbuttons: SDL_GAMEPAD_BUTTON_COUNT.0 as u16,
            ..Default::default()
        };
        // SAFETY: SDL is initialised, and the description outlives the call.
        let id = unsafe { SDL_AttachVirtualJoystick(&desc) };
        assert_ne!(id.0, 0, "{}", sdl3::get_error());
        // A real controller may be connected too, so open this one by name.
        pad.open = Some(pad.sdl.open(id.into()).unwrap());
        // SAFETY: opened above and closed when `pad` drops.
        let set = |stick: i16, trigger: i16, south: bool, north: bool| unsafe {
            let j = SDL_GetJoystickFromID(id);
            assert!(!j.is_null());
            SDL_SetJoystickVirtualAxis(j, axes[0], stick);
            SDL_SetJoystickVirtualAxis(j, axes[1], trigger);
            SDL_SetJoystickVirtualButton(j, buttons[0], south);
            SDL_SetJoystickVirtualButton(j, buttons[1], north);
        };
        set(0, i16::MIN, false, false);
        assert_eq!(pad.poll(), (Held::default(), vec![]));

        set(i16::MIN, i16::MAX, true, true);
        let (held, pressed) = pad.poll();
        assert_eq!(pressed, [Press::Camera]);
        assert!(held.slide && held.tuck && !held.brake);
        let mut hands = Hands::default();
        hands.pad = held;
        assert_eq!((0..20).map(|_| hands.input().steer).last(), Some(-100));
        // Still held, so no second press.
        assert_eq!(pad.poll(), (held, vec![]));

        // SAFETY: the id came from SDL.
        assert!(unsafe { SDL_DetachVirtualJoystick(id) });
        pad.looked = Some(Instant::now());
        assert_eq!(pad.poll(), (Held::default(), vec![Press::Gone]));
        assert!(pad.open.is_none());
    }
}
