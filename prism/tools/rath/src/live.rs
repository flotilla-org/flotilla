//! The window. It turns keys and pads into Input, and time into ticks.
use crate::{
    duel::*,
    rival::{Rival, Style},
    scene::{options, Scene, View},
    sound::output::Output,
    tape::Tape,
    Result,
};
use prism_native_surface::WindowSurface;
use prism_shot_viewer::{block_on, Desk};
use prism_world::Renderer;
use sdl2::{
    controller::{Axis, Button, GameController},
    GameControllerSubsystem,
};
use std::{collections::HashSet, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

pub enum Source {
    Person(Style),
    Tape(Tape),
}

#[derive(Default)]
struct Pads {
    all: Option<GameControllerSubsystem>,
    one: Option<GameController>,
    menu: bool,
    scan: u32,
}
impl Pads {
    fn poll(&mut self) -> (Input, bool) {
        let Some(all) = &self.all else {
            return Default::default();
        };
        all.update();
        if self.one.as_ref().is_some_and(|p| !p.attached()) {
            self.one = None;
        }
        if self.one.is_none() && self.scan == 0 {
            self.one = (0..all.num_joysticks().unwrap_or(0)).find_map(|i| all.open(i).ok());
            if let Some(p) = &self.one {
                eprintln!("Controller · {}", p.name());
            }
        }
        self.scan = (self.scan + 1) % 90;
        let Some(p) = &self.one else {
            return Default::default();
        };
        let axis = |a| {
            let v = p.axis(a) as f32 / 32768.;
            ((v.abs() - 0.17).max(0.) * v.signum() * 100. / 0.83).round() as i8
        };
        let start = p.button(Button::Start);
        let toggle = start && !self.menu;
        self.menu = start;
        (
            Input {
                x: axis(Axis::LeftX),
                z: -axis(Axis::LeftY),
                count: p.button(Button::X) || p.button(Button::RightShoulder),
                whistle: p.button(Button::Y) || p.button(Button::LeftShoulder),
                cast: p.button(Button::B) || p.axis(Axis::TriggerRight) > 12000,
                dodge: p.button(Button::A),
            },
            toggle,
        )
    }
}

struct Stage {
    surface: WindowSurface,
    renderer: Renderer,
    scene: Scene,
}
struct Play {
    stage: Option<Stage>,
    pads: Pads,
    sound: Option<Output>,
    duel: Duel,
    rival: Option<Rival>,
    tape: Tape,
    watching: bool,
    view: View,
    keys: HashSet<KeyCode>,
    /// Presses since the last tick, so a tap between frames still lands.
    tapped: HashSet<KeyCode>,
    last: Instant,
    owed: f64,
    frames: usize,
    slow: usize,
    paused: bool,
    focus: bool,
    by_pad: bool,
    /// Nothing moves until somebody presses something.
    begun: bool,
    hints: bool,
}
impl Play {
    fn input(&mut self) -> Input {
        use KeyCode::*;
        let (pad, menu) = self.pads.poll();
        if menu && self.focus {
            self.paused = !self.paused;
        }
        // Prompts name whichever was used last.
        if pad != Input::default() || menu {
            self.by_pad = true;
        } else if !self.tapped.is_empty() {
            self.by_pad = false;
        }
        let on = |a| self.keys.contains(&a) || self.tapped.contains(&a);
        let axis = |plus: [KeyCode; 2], minus: [KeyCode; 2]| {
            (plus.into_iter().any(on) as i8 - minus.into_iter().any(on) as i8) * 100
        };
        let (x, z) = (
            axis([KeyD, ArrowRight], [KeyA, ArrowLeft]),
            axis([KeyW, ArrowUp], [KeyS, ArrowDown]),
        );
        Input {
            x: if x == 0 { pad.x } else { x },
            z: if z == 0 { pad.z } else { z },
            count: on(KeyJ) || pad.count,
            whistle: on(KeyK) || pad.whistle,
            cast: on(KeyL) || pad.cast,
            dodge: on(Space) || pad.dodge,
        }
    }
    fn restart(&mut self) {
        let seed = if self.watching {
            self.tape.seed
        } else {
            self.duel.seed.wrapping_add(1)
        };
        self.duel = Duel::new(seed);
        if let Some(sound) = &mut self.sound {
            sound.reset();
        }
        if let Some(r) = &mut self.rival {
            *r = Rival::new(1, seed, r.style);
            self.tape = Tape { seed, keys: vec![] };
        }
        self.paused = false;
    }
    fn frame(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f64();
        self.slow += usize::from(dt > 0.025);
        self.last = now;
        let input = self.input();
        self.begun |= input.any();
        let hold = self.paused || !self.begun || (!self.focus && !self.watching);
        if !hold {
            self.owed += dt.min(0.1) * HZ as f64;
            while self.owed >= 1. {
                let keys = match &mut self.rival {
                    Some(r) => {
                        let keys = [input, r.play(&self.duel)];
                        self.tape.keys.push(keys);
                        keys
                    }
                    None => match self.tape.keys.get(self.duel.tick as usize) {
                        Some(k) => *k,
                        None => return events.exit(),
                    },
                };
                self.duel.step(keys);
                if let Some(sound) = &mut self.sound {
                    if let Err(e) = sound.step(&self.duel, self.view, self.owed >= 4.) {
                        eprintln!("Sound stopped · {e}");
                        self.sound = None;
                    }
                }
                if let Some(stage) = &mut self.stage {
                    stage.scene.show.see(&self.duel);
                }
                self.tapped.clear();
                self.owed -= 1.;
            }
        }
        let stage = self.stage.as_mut().unwrap();
        stage.scene.marks.paused = hold;
        stage.scene.marks.pad = self.by_pad;
        stage.scene.marks.waiting = !self.begun;
        stage.scene.marks.hints = self.hints;
        stage.scene.marks.you = (self.view != View::Wide || !self.watching).then_some(0);
        let shown = stage.surface.present(|device, queue, target, size| {
            stage.scene.draw(
                &mut Desk {
                    renderer: &mut stage.renderer,
                    device,
                    queue,
                    target,
                    size,
                },
                &self.duel,
                self.view,
            );
        });
        self.frames += usize::from(shown);
        stage.surface.window().request_redraw();
    }
}
impl ApplicationHandler for Play {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.stage.is_some() {
            return;
        }
        let window = events
            .create_window(
                Window::default_attributes()
                    .with_title("Miscount")
                    .with_inner_size(LogicalSize::new(1280, 720))
                    .with_active(!self.watching),
            )
            .expect("window");
        let surface =
            block_on(WindowSurface::open(window, |_| Default::default())).expect("graphics device");
        self.stage = Some(Stage {
            renderer: Renderer::with_options(&surface.device, surface.format(), options()),
            scene: Scene::new(&surface.device, &surface.queue),
            surface,
        });
        self.last = Instant::now();
    }
    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Resized(size) => {
                if let Some(stage) = &mut self.stage {
                    stage.surface.resize(size)
                }
            }
            WindowEvent::Focused(f) => {
                self.focus = f;
                self.keys.clear();
                self.tapped.clear();
            }
            WindowEvent::RedrawRequested => self.frame(events),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(k) = event.physical_key else {
                    return;
                };
                if event.state == ElementState::Released {
                    self.keys.remove(&k);
                } else if !event.repeat {
                    self.keys.insert(k);
                    self.tapped.insert(k);
                    match k {
                        KeyCode::Escape => events.exit(),
                        KeyCode::KeyP => self.paused = !self.paused,
                        KeyCode::KeyR => self.restart(),
                        KeyCode::KeyM => {
                            if let Some(stage) = &mut self.stage {
                                stage.scene.calm = !stage.scene.calm;
                            }
                        }
                        KeyCode::KeyC => {
                            self.view = match self.view {
                                View::Wide => View::Near(0),
                                _ => View::Wide,
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn run(source: Source, view: View) -> Result<()> {
    let mut builder = EventLoop::builder();
    let watching = matches!(source, Source::Tape(_));
    #[cfg(target_os = "macos")]
    if watching {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(false);
    }
    // The gentle rival talks you through it.
    let hints = matches!(&source, Source::Person(s) if s.name == "gentle");
    let (tape, rival) = match source {
        Source::Tape(tape) => (tape, None),
        Source::Person(style) => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
            let seed = now.as_secs() as u32 % 100_000;
            (
                Tape { seed, keys: vec![] },
                Some(Rival::new(1, seed, style)),
            )
        }
    };
    let mut play = Play {
        stage: None,
        pads: Pads::default(),
        sound: None,
        duel: Duel::new(tape.seed),
        rival,
        tape,
        watching,
        view,
        keys: HashSet::new(),
        tapped: HashSet::new(),
        last: Instant::now(),
        owed: 0.,
        frames: 0,
        slow: 0,
        paused: false,
        focus: true,
        by_pad: false,
        begun: watching,
        hints,
    };
    // SDL discovery can spin the Cocoa run loop. Finish it before winit starts.
    sdl2::hint::set("SDL_NO_SIGNAL_HANDLERS", "1");
    match sdl2::init().and_then(|s| s.game_controller()) {
        Ok(all) => play.pads.all = Some(all),
        Err(e) => eprintln!("SDL · {e}"),
    }
    play.sound = Output::open();
    play.pads.poll();
    play.by_pad = play.pads.one.is_some();
    builder.build()?.run_app(&mut play)?;
    if !watching && !play.tape.keys.is_empty() {
        let path = std::env::current_exe()?.with_file_name("last-match.txt");
        play.tape.save(&path)?;
        eprintln!("Match saved to {}", path.display());
    }
    eprintln!(
        "Presented {} frames over {} ticks, {} gaps above 25 ms",
        play.frames, play.duel.tick, play.slow
    );
    if play.frames == 0 {
        return Err("no frames presented".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "interactive SDL backend"]
    fn a_virtual_pad_reaches_every_action() {
        use sdl2::sys::*;
        let mut pads = Pads {
            all: Some(sdl2::init().unwrap().game_controller().unwrap()),
            ..Default::default()
        };
        // SDL2's safe interface has no virtual joystick, so write its sensors raw.
        unsafe {
            let kind = SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER;
            let index = SDL_JoystickAttachVirtual(kind, 6, 15, 0);
            assert!(index >= 0, "{}", sdl2::get_error());
            let raw = SDL_JoystickOpen(index);
            pads.one = Some(pads.all.as_ref().unwrap().open(index as u32).unwrap());
            SDL_JoystickSetVirtualAxis(raw, 0, 32767);
            SDL_JoystickSetVirtualAxis(raw, 1, -32768);
            for b in 0..4 {
                SDL_JoystickSetVirtualButton(raw, b, 1);
            }
            let all = Input {
                x: 100,
                z: 100,
                count: true,
                whistle: true,
                cast: true,
                dodge: true,
            };
            assert_eq!(pads.poll().0, all);
            for b in 0..4 {
                SDL_JoystickSetVirtualButton(raw, b, 0);
            }
            SDL_JoystickSetVirtualAxis(raw, 0, 700);
            SDL_JoystickSetVirtualAxis(raw, 1, -900);
            assert_eq!(pads.poll().0, Input::default());
            pads.one = Option::None;
            SDL_JoystickClose(raw);
            assert_eq!(SDL_JoystickDetachVirtual(index), 0);
        }
    }
}
