use crate::{
    game::*,
    music::{Music, RATE},
    render::{options, tiller, Bay},
    replay, Result,
};
use prism_native_surface::WindowSurface;
use prism_shot_viewer::{block_on, Desk};
use prism_world::Renderer;
use sdl2::{
    audio::{AudioQueue, AudioSpecDesired},
    controller::{Axis, Button, GameController},
    GameControllerSubsystem,
};
use std::{collections::HashSet, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

#[derive(Default)]
struct Devices {
    pads: Option<GameControllerSubsystem>,
    pad: Option<GameController>,
    audio: Option<AudioQueue<f32>>,
    menu: bool,
    scan: u32,
}
impl Devices {
    fn open(&mut self, mute: bool) -> Result<()> {
        // winit owns the event loop, so there is no SDL quit event consumer.
        sdl2::hint::set("SDL_NO_SIGNAL_HANDLERS", "1");
        let sdl = sdl2::init()?;
        self.pads = sdl.game_controller().ok();
        if !mute {
            let audio = sdl.audio()?;
            let spec = AudioSpecDesired {
                freq: Some(RATE as i32),
                channels: Some(2),
                samples: Some(512),
            };
            let out = audio.open_queue::<f32, _>(None, &spec)?;

            self.audio = Some(out);
        }
        Ok(())
    }
    fn poll(&mut self) -> (Input, bool) {
        let Some(pads) = &self.pads else {
            return Default::default();
        };
        pads.update();
        if self.pad.as_ref().is_some_and(|p| !p.attached()) {
            self.pad = None;
            self.scan = 0;
        }
        if self.pad.is_none() && self.scan == 0 {
            for i in 0..pads.num_joysticks().unwrap_or_default() {
                if let Ok(p) = pads.open(i) {
                    eprintln!("Controller · {}", p.name());
                    self.pad = Some(p);
                    break;
                }
            }
        }
        self.scan = (self.scan + 1) % 90;
        let Some(p) = &self.pad else {
            return Default::default();
        };
        let b = |key| p.button(key);
        let axis = |key| {
            let v = p.axis(key) as f32 / 32768.;
            ((v.abs() - 0.17).max(0.) * v.signum() * 100. / 0.83).round() as i8
        };
        let pad = |key| if b(key) { 100 } else { 0 };
        let x = pad(Button::DPadRight) - pad(Button::DPadLeft);
        let y = pad(Button::DPadUp) - pad(Button::DPadDown);
        let start = b(Button::Start);
        let toggle = start && !self.menu;
        self.menu = start;
        let gas = axis(Axis::TriggerRight) - axis(Axis::TriggerLeft);
        (
            Input {
                power: if y != 0 {
                    y
                } else if gas != 0 {
                    gas
                } else {
                    -axis(Axis::LeftY)
                },
                rudder: if x != 0 { x } else { axis(Axis::LeftX) },
                jump: b(Button::A) || b(Button::RightShoulder),
                ring: b(Button::B) || b(Button::LeftShoulder),
            },
            toggle,
        )
    }
}

struct Stage {
    surface: WindowSurface,
    renderer: Renderer,
    bay: Bay,
}
struct Play {
    stage: Option<Stage>,
    devices: Devices,
    music: Music,
    game: Game,
    keys: HashSet<KeyCode>,
    last: Instant,
    acc: f64,
    frames: usize,
    muted: bool,
    paused: bool,
    focus: bool,
    using_pad: bool,
    tape: Option<Vec<Input>>,
    record: Option<String>,
    history: Vec<Input>,
    pending_jump: bool,
    pending_ring: bool,
}
impl Play {
    fn controls(&mut self) -> Input {
        use KeyCode::*;
        let (pad, menu) = self.devices.poll();
        if menu && self.focus {
            self.paused = !self.paused;
        }
        let key = |a, b| self.keys.contains(&a) || self.keys.contains(&b);
        let power = (key(KeyW, ArrowUp) as i8 - key(KeyS, ArrowDown) as i8) * 100;
        let x = (key(KeyD, ArrowRight) as i8 - key(KeyA, ArrowLeft) as i8) * 100;
        if pad != Input::default() {
            self.using_pad = true
        }
        if !self.keys.is_empty() {
            self.using_pad = false
        }
        let input = Input {
            power: if power == 0 { pad.power } else { power },
            rudder: if x == 0 { pad.rudder } else { x },
            jump: key(Space, KeyJ) || pad.jump || self.pending_jump,
            ring: key(KeyE, Enter) || pad.ring || self.pending_ring,
        };
        self.pending_jump = input.jump;
        self.pending_ring = input.ring;
        input
    }
    fn frame(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f64().min(0.10);
        self.last = now;
        let input = self.controls();
        let hold = self.paused || (!self.focus && self.tape.is_none());
        if hold {
            self.pending_jump = false;
            self.pending_ring = false;
        } else {
            self.acc += dt * HZ as f64;
            while self.acc >= 1. {
                let k = if let Some(tape) = &self.tape {
                    let Some(&key) = tape.get(self.game.tick as usize) else {
                        events.exit();
                        return;
                    };
                    key
                } else {
                    input
                };
                self.game.step(k);
                if self.record.is_some() {
                    self.history.push(k);
                }
                if let Some(out) = &self.devices.audio {
                    let pcm = self.music.play(&self.game);
                    if !self.muted && out.size() < RATE {
                        // Refill with a short lead after a pause or a starved queue.
                        if out.size() == 0 {
                            let _ = out.queue_audio(&[0.; 4096]);
                        }
                        let _ = out.queue_audio(&pcm);
                        if out.status() == sdl2::audio::AudioStatus::Paused {
                            out.resume();
                        }
                    }
                }
                self.pending_jump = false;
                self.pending_ring = false;
                self.acc -= 1.;
            }
        }
        let stage = self.stage.as_mut().unwrap();
        stage.bay.chart.pad = self.using_pad && self.tape.is_none();
        stage.bay.chart.paused = hold;
        if stage.surface.present(|device, queue, target, size| {
            stage.bay.draw(
                &mut Desk {
                    renderer: &mut stage.renderer,
                    device,
                    queue,
                    target,
                    size,
                },
                &self.game,
                tiller(&self.game),
            );
        }) {
            self.frames += 1;
        }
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
                    .with_title("Bellwake")
                    .with_inner_size(PhysicalSize::new(1280, 720))
                    .with_active(self.tape.is_none()),
            )
            .expect("window");
        let surface =
            block_on(WindowSurface::open(window, |_| Default::default())).expect("graphics device");
        let renderer = Renderer::with_options(&surface.device, surface.format(), options());
        let bay = Bay::new(&surface.device);
        self.stage = Some(Stage {
            surface,
            renderer,
            bay,
        });
        self.last = Instant::now();
    }
    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        use KeyCode::*;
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
                self.pending_jump = false;
                self.pending_ring = false;
            }
            WindowEvent::RedrawRequested => self.frame(events),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(k) = event.physical_key else {
                    return;
                };
                if event.state == ElementState::Released {
                    self.keys.remove(&k);
                    return;
                }
                if event.repeat {
                    return;
                }
                self.keys.insert(k);
                match k {
                    Escape => events.exit(),
                    Space | KeyJ => self.pending_jump = true,
                    KeyE | Enter => self.pending_ring = true,
                    KeyP => self.paused = !self.paused,
                    KeyM => self.muted = !self.muted,
                    KeyH => {
                        if let Some(stage) = &mut self.stage {
                            stage.bay.chart.hidden = !stage.bay.chart.hidden
                        }
                    }
                    KeyR => {
                        self.game = Game::default();
                        self.music = Music::default();
                        self.history.clear();
                        self.paused = false;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
pub fn run(tape: Option<Vec<Input>>, record: Option<String>, muted: bool) -> Result<()> {
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "macos")]
    if tape.is_some() {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_activate_ignoring_other_apps(false);
    }
    let mut play = Play {
        stage: None,
        devices: Default::default(),
        game: Game::default(),
        music: Default::default(),
        keys: Default::default(),
        last: Instant::now(),
        acc: 0.,
        frames: 0,
        muted,
        paused: false,
        focus: true,
        using_pad: false,
        tape,
        record,
        history: vec![],
        pending_jump: false,
        pending_ring: false,
    };
    // SDL HID discovery can spin the Cocoa run loop. Finish it before winit installs its delegate.
    if let Err(err) = play.devices.open(muted) {
        eprintln!("SDL · {err}");
    }
    play.devices.poll();
    play.using_pad = play.devices.pad.is_some();
    builder.build()?.run_app(&mut play)?;
    if let Some(path) = play.record {
        replay::save(&path, &play.history)?;
    }
    eprintln!(
        "Presented {} frames in {} ticks · {:?} · {} stars · flight {}",
        play.frames,
        play.game.tick,
        play.game.invited,
        play.game.notes.count_ones(),
        play.game.song.is_some()
    );
    if play.frames == 0 {
        return Err("No frames presented".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "interactive SDL backend"]
    fn virtual_pad_reaches_the_rudder_bell_and_jump() {
        use sdl2::sys::*;
        let mut devices = Devices::default();
        devices.open(true).unwrap();
        let pads = devices.pads.as_ref().unwrap();
        // SDL2's safe interface doesn't expose the virtual joystick. Open a
        // second handle to this test's device solely to write raw sensor data.
        unsafe {
            let index = SDL_JoystickAttachVirtual(
                SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER,
                6,
                15,
                0,
            );
            assert!(index >= 0, "{}", sdl2::get_error());
            let raw = SDL_JoystickOpen(index);
            assert!(!raw.is_null());
            devices.pad = Some(pads.open(index as u32).unwrap());
            SDL_JoystickSetVirtualAxis(raw, 0, 32767);
            SDL_JoystickSetVirtualAxis(raw, 1, -32768);
            SDL_JoystickSetVirtualButton(raw, 0, 1);
            SDL_JoystickSetVirtualButton(raw, 1, 1);
            let (k, _) = devices.poll();
            assert_eq!(
                k,
                Input {
                    rudder: 100,
                    power: 100,
                    jump: true,
                    ring: true
                }
            );
            SDL_JoystickSetVirtualButton(raw, 0, 0);
            SDL_JoystickSetVirtualButton(raw, 1, 0);
            SDL_JoystickSetVirtualAxis(raw, 0, 750);
            SDL_JoystickSetVirtualAxis(raw, 1, -1060);
            assert_eq!(devices.poll().0, Input::default());
            devices.pad = Option::None;
            SDL_JoystickClose(raw);
            assert_eq!(SDL_JoystickDetachVirtual(index), 0);
        }
    }
}
