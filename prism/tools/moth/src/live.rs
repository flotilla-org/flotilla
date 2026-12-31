use crate::{
    flight::{Flight, Transition},
    instrument::Instrument,
    layout::Fill,
    layout::{Id, Kind},
    render::*,
    Result,
};
use glam::{vec2, Vec2};
use prism_native_surface::WindowSurface;
use std::time::Instant;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode::*, PhysicalKey},
    window::{Window, WindowId},
};

#[derive(Clone, Copy)]
enum Drag {
    Orbit,
    Brush,
    Control(Id),
    Idle,
}
type Observer = (usize, Box<dyn std::ops::Fn() -> crate::Music>);
struct App {
    #[cfg(feature = "foley")]
    output: Option<crate::foley::output::Output>,
    observer: Option<Observer>,
    response: crate::score::Response,
    observation: crate::Music,
    surface: Option<(WindowSurface, Stagecraft)>,
    view: View,
    instrument: Instrument,
    last: Instant,
    cursor: Vec2,
    drag: Drag,
    brush: Option<bool>,
    radius: f32,
    replay: Option<usize>,
    replay_clock: f32,
    smoke: bool,
    pace_replay: bool,
    pulse: bool,
    flight: Option<Flight>,
    bank: u32,
    travel: f32,
    hold: bool,
    source: Option<crate::pulse::Track>,
    elapsed: f32,
    frames: usize,
}
impl App {
    fn land(&mut self) {
        if let Some(f) = self.flight.take() {
            f.restore(&mut self.instrument);
            #[cfg(feature = "foley")]
            if let Some(o) = &mut self.output {
                o.reset(&self.instrument);
            }
            self.view.pose = Default::default();
            self.view.pulse = self.pulse;
        }
    }
    fn launch(&mut self) {
        self.land();
        self.brush = None;
        self.travel = 0.;
        self.hold = false;
        self.view.pulse = true;
        #[cfg(feature = "foley")]
        if let Some(o) = &mut self.output {
            o.reset(&self.instrument);
        }
        self.flight = Some(Flight::new(&self.instrument, self.bank));
    }
    fn set_pulse(&mut self, on: bool) {
        self.pulse = on;
        self.elapsed = 0.;
        self.instrument.bands = glam::Vec3::ZERO;
        self.view.pulse = on || self.flight.is_some();
        #[cfg(feature = "foley")]
        if let Some(o) = &mut self.output {
            o.reset(&self.instrument);
        }
    }
    fn reset(&mut self, n: u8) {
        self.land();
        let revision = self.instrument.revision + 1;
        self.instrument = Instrument::new(n);
        self.set_pulse(false);
        self.instrument.revision = revision;
        self.drag = Drag::Idle;
        self.brush = if n == 0 { Some(false) } else { None };
        self.replay = None;
    }
    fn position(&self, y: f32) -> Vec2 {
        let [w, h] = self.surface.as_ref().unwrap().0.size();
        let size = vec2(w.max(1) as f32, h.max(1) as f32);
        self.view.point(self.cursor / size, size.x / size.y, y)
    }
    fn status(&self) -> String {
        if let Some((deck, _)) = &self.observer {
            let m = self.observation;
            let status = if !self.pulse {
                "OFF".to_string()
            } else if m.rate > 0. {
                format!("{:5.1} BPM", m.rate * 60.)
            } else {
                "NO GRID".to_string()
            };
            return format!("MOTH    ·    ORBIT {}   {status:9}    Pulse {:3.0}    Phrase {:3.0}    Entry {:3.0}    |    M link    G flight    N shapes    H hold",if *deck==0{"A"}else{"B"},m.pulse*100.,m.phrase*100.,m.entry*100.);
        }
        if let Some(f) = &self.flight {
            let fill = match f.fill {
                None => "Auto",
                Some(Fill::Mixed) => "Mixed",
                Some(Fill::Mosaic) => "Mosaic",
                Some(Fill::Reeds) => "Reeds",
            };
            let morph = match f.transition {
                None => "Auto",
                Some(Transition::Blend) => "Blend",
                Some(Transition::Ripple) => "Ripple",
                Some(Transition::Sweep) => "Sweep",
            };
            let names = f.symbols.map(|s| s.name()).join(" / ");
            let action = if self.hold { "resume" } else { "hold" };
            let pulse = if self.pulse { "on" } else { "off" };
            return format!("MOTH   ·   G land    H {action:6}    N {names}    C {fill:6}    V {morph:6}    M {pulse:3}");
        }
        let mode = match self.brush {
            Some(true) => "Carve",
            Some(false) => "Draw",
            None => "Play",
        };
        let s = &self.instrument;
        let label = if self.replay.is_some() {
            "Replay"
        } else if self.pulse && self.brush.is_none() {
            "Pulse"
        } else {
            mode
        };
        format!("MOTH   ·   {label:6}    B draw   E carve   P play   Z undo   |   S speed {:3.0}   T tilt {:3.0}   L light {:3.0}   |   R replay   M pulse   G flight",s.channel(0)*100.,s.channel(1)*100.,s.channel(2)*100.)
    }
    fn interrupt_replay(&mut self) {
        self.replay = None;
        #[cfg(feature = "foley")]
        if let Some(o) = &mut self.output {
            if o.is_replaying() {
                o.reset(&self.instrument);
            }
        }
    }
    fn down(&mut self) {
        self.interrupt_replay();
        if let Some(cut) = self.brush {
            self.instrument.begin(self.position(0.), self.radius, cut);
            self.drag = Drag::Brush;
        } else {
            let p = self.position(0.19);
            if let Some(k) = self.instrument.pick(p) {
                self.instrument.play(k, p);
                self.drag = Drag::Control(k);
            } else {
                self.drag = Drag::Orbit;
            }
        }
    }
    fn motion(&mut self, to: Vec2) {
        let d = to - self.cursor;
        self.cursor = to;
        match self.drag {
            Drag::Orbit => {
                self.view.yaw += d.x * 0.005;
                self.view.pitch = (self.view.pitch + d.y * 0.005).clamp(0.46, 1.55);
            }
            Drag::Brush => self.instrument.extend(self.position(0.)),
            Drag::Control(k) if self.instrument.layout[&k].kind != Kind::Switch => {
                self.instrument.play(k, self.position(0.19));
            }
            _ => {}
        }
    }
    #[cfg(feature = "foley")]
    fn play_sound(&mut self, dt: f64) {
        if let Some(o) = &mut self.output {
            if let Err(e) = o.step(&self.instrument, dt) {
                eprintln!("Moth sound stopped: {e}");
                self.output = None;
            }
        }
    }
    fn frame(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32().min(0.08);
        self.last = now;
        // Never let a failed device stall playback or the smoke run.
        #[cfg(feature = "foley")]
        if (self.replay.is_some() || self.pace_replay)
            && self.output.as_mut().is_some_and(|o| o.stalled(dt))
        {
            eprintln!("Moth output stalled. Continuing silently.");
            self.output = None;
            self.replay_clock = 0.;
        }
        if self.replay.is_some() {
            self.replay_clock += if self.smoke && !self.pace_replay {
                1.
            } else {
                dt * Instrument::REPLAY_FPS as f32
            };
            #[cfg(feature = "foley")]
            if let Some(output) = &mut self.output {
                match output.replay_due(self.replay.unwrap()) {
                    Ok(due) => self.replay_clock = due as f32,
                    Err(e) => {
                        eprintln!("Moth replay sound stopped: {e}");
                        self.output = None;
                    }
                }
            }
            while self.replay_clock >= 1. {
                let Some(f) = self.replay else { break };
                self.instrument.demo(f);
                self.replay = (f + 1 < Instrument::REPLAY_TICKS).then_some(f + 1);
                self.replay_clock -= 1.;
            }
        } else if !self.pace_replay {
            let mut delta = if self.smoke { 1. / 24. } else { dt };
            if let Some((_, read)) = &self.observer {
                self.observation = if self.pulse {
                    read()
                } else {
                    crate::Music::default()
                };
                let (step, accents) = self.response.step(dt, self.observation);
                self.instrument.bands = accents;
                delta = step;
            } else if self.pulse {
                self.elapsed += if self.smoke { 1. / 24. } else { dt };
                self.instrument.bands = self.source.as_ref().map_or_else(
                    || crate::pulse::fixture(self.elapsed),
                    |track| track.sample(self.elapsed),
                );
            }
            if let Some(f) = &self.flight {
                if !matches!(self.drag, Drag::Control(_)) {
                    if !self.hold {
                        self.travel += delta;
                    }
                    let bands = if self.pulse {
                        self.instrument.bands
                    } else {
                        glam::Vec3::ZERO
                    };
                    self.view.pose = f.sample(&mut self.instrument, self.travel, bands);
                } else if self.pulse {
                    self.instrument.bands *= crate::flight::RESPONSE;
                }
            }
            self.instrument.tick(dt);
            #[cfg(feature = "foley")]
            if !self.pulse && self.flight.is_none() {
                self.play_sound(dt as f64);
            }
        }
        let p = self.position(0.);
        self.view.pen = [
            p.x,
            p.y,
            self.radius,
            if self.brush.is_some() { 1. } else { 0. },
        ];
        let title = self.status();
        let (host, studio) = self.surface.as_mut().unwrap();
        host.window().set_title(&title);
        if host.present(|d, q, t, size| studio.draw(d, q, t, size, &self.instrument, &self.view)) {
            self.frames += 1;
        }
        let complete = if self.pace_replay {
            #[cfg(feature = "foley")]
            if self.replay.is_none() {
                if self.output.as_ref().is_some_and(|o| !o.drained()) {
                    return;
                }
            }
            self.replay.is_none()
        } else {
            self.frames
                == if self.flight.is_some() {
                    288
                } else {
                    Instrument::REPLAY_TICKS
                }
        };
        if self.smoke && complete {
            self.land();
            assert_eq!(self.instrument.layout, Instrument::new(1).layout);
            eprintln!(
                "Presented {} frames · {} parts",
                self.frames,
                self.instrument.layout.len()
            );
            self.smoke = false;
            el.exit();
        }
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.surface.is_some() {
            return;
        }
        let w = el
            .create_window(
                Window::default_attributes()
                    .with_title("Moth")
                    .with_inner_size(LogicalSize::new(1100., 700.)),
            )
            .unwrap();
        let h = pollster::block_on(WindowSurface::open(w, |_| Default::default())).unwrap();
        let studio = Stagecraft::new(&h.device, h.format());
        self.surface = Some((h, studio));
    }
    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some((host, _)) = &self.surface {
            host.window().request_redraw();
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        match e {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => self.surface.as_mut().unwrap().0.resize(size),
            WindowEvent::RedrawRequested => self.frame(el),
            _ if self.smoke => (),
            WindowEvent::CursorMoved { position, .. } => {
                self.motion(vec2(position.x as f32, position.y as f32))
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.down(),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => self.drag = Drag::Orbit,
            WindowEvent::MouseInput { .. } | WindowEvent::Focused(false) => self.drag = Drag::Idle,
            WindowEvent::MouseWheel { delta, .. } => {
                let y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 45.,
                };
                self.view.range = (self.view.range * (-y * 0.08).exp()).clamp(6., 32.);
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && !event.repeat =>
            {
                self.drag = Drag::Idle;
                self.interrupt_replay();
                if let PhysicalKey::Code(code) = event.physical_key {
                    if matches!(code, KeyB | KeyE | KeyZ) {
                        self.land();
                    }
                    match code {
                        KeyH if self.flight.is_some() => self.hold = !self.hold,
                        KeyG => {
                            if self.flight.is_some() {
                                self.land();
                            } else {
                                self.launch();
                            }
                        }
                        KeyN => {
                            self.bank = self.bank.wrapping_add(1);
                            self.launch();
                        }
                        KeyC => {
                            if let Some(f) = &mut self.flight {
                                f.fill = match f.fill {
                                    None => Some(Fill::Mosaic),
                                    Some(Fill::Mixed) => None,
                                    Some(Fill::Mosaic) => Some(Fill::Reeds),
                                    Some(Fill::Reeds) => Some(Fill::Mixed),
                                };
                            }
                        }
                        KeyV => {
                            if let Some(f) = &mut self.flight {
                                f.transition = match f.transition {
                                    None => Some(Transition::Sweep),
                                    Some(Transition::Blend) => None,
                                    Some(Transition::Sweep) => Some(Transition::Ripple),
                                    Some(Transition::Ripple) => Some(Transition::Blend),
                                };
                            }
                        }
                        Escape => el.exit(),
                        Digit1 => self.reset(1),
                        Digit2 => self.reset(2),
                        Digit3 => self.reset(3),
                        Digit4 => self.reset(4),
                        Digit5 => self.reset(5),
                        Digit6 => self.reset(6),
                        Digit7 => self.reset(7),
                        Digit8 => self.reset(8),

                        Digit0 => self.reset(0),
                        KeyM => {
                            self.set_pulse(!self.pulse);
                        }
                        KeyR => {
                            self.reset(1);
                            self.replay_clock = 0.;
                            self.replay = Some(0);
                        }
                        KeyB => self.brush = Some(false),
                        KeyE => self.brush = Some(true),
                        KeyP => self.brush = None,
                        BracketLeft => self.radius = (self.radius - 0.15).max(0.2),
                        BracketRight => self.radius = (self.radius + 0.15).min(2.5),
                        KeyZ => self.instrument.undo(),
                        KeyS => self.instrument.bind(0),
                        KeyT => self.instrument.bind(1),
                        KeyL => self.instrument.bind(2),
                        KeyF => self.view.rich = !self.view.rich,
                        Space => {
                            self.view = View {
                                pulse: self.pulse || self.flight.is_some(),
                                ..Default::default()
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
pub fn run(
    smoke: bool,
    pulse: bool,
    flight: bool,
    source: Option<crate::pulse::Track>,
) -> Result<()> {
    start(smoke, pulse, flight, source, None)
}
pub(crate) fn start(
    smoke: bool,
    pulse: bool,
    flight: bool,
    source: Option<crate::pulse::Track>,
    observer: Option<Observer>,
) -> Result<()> {
    let instrument = Instrument::new(1);
    let sound = !flight
        && !pulse
        && observer.is_none()
        && cfg!(feature = "foley")
        && std::env::var_os("MOTH_FOLEY").as_deref() == Some(std::ffi::OsStr::new("1"));
    let mut app = App {
        #[cfg(feature = "foley")]
        output: if sound {
            crate::foley::output::Output::open(&instrument)
                .map_err(|e| eprintln!("Moth sound unavailable: {e}"))
                .ok()
        } else {
            None
        },
        observer,
        response: Default::default(),
        observation: Default::default(),
        surface: None,
        view: View {
            pulse,
            ..Default::default()
        },
        instrument,
        last: Instant::now(),
        cursor: Vec2::ZERO,
        drag: Drag::Idle,
        brush: None,
        radius: 0.91,
        replay: (smoke && !pulse && !flight).then_some(0),
        pulse: pulse || flight,
        flight: None,
        bank: 0,
        travel: 0.,
        hold: false,
        source,
        elapsed: 0.,
        replay_clock: 0.,
        smoke,
        pace_replay: smoke && !pulse && !flight && sound,
        frames: 0,
    };
    if flight {
        app.launch();
    }
    EventLoop::new()?.run_app(&mut app)?;
    Ok(())
}
