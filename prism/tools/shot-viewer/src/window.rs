//! Optional director clock and free camera for standalone, seekable Prism films.
use super::{block_on, Desk, Draw};
use glam::Vec3;
use prism_native_surface::WindowSurface;
use prism_world::{Camera, Renderer, RendererOptions};
use std::{collections::HashSet, time::Instant};
use wgpu::*;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalSize, Size},
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

struct Free {
    eye: Vec3,
    yaw: f32,
    pitch: f32,
}

impl Free {
    fn from(c: Camera) -> Self {
        let d = (c.target - c.eye).normalize();
        Self {
            eye: c.eye,
            yaw: d.x.atan2(d.z),
            pitch: d.y.asin(),
        }
    }

    fn ahead(&self) -> Vec3 {
        let (s, c) = self.yaw.sin_cos();
        Vec3::new(s * self.pitch.cos(), self.pitch.sin(), c * self.pitch.cos())
    }
}

pub struct Film {
    pub title: &'static str,
    pub duration: f32,
    pub restart_resumes: bool,
    pub options: RendererOptions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    Interactive,
    Preview,
    Unattended,
}

struct Stage {
    host: WindowSurface,
    renderer: Renderer,
    draw: Draw,
    camera: Option<Camera>,
    #[cfg(all(feature = "display", target_os = "macos"))]
    peak_bytes: Option<[u64; 2]>,
}

impl Stage {
    fn open(events: &ActiveEventLoop, show: &Show) -> Self {
        let attributes = Window::default_attributes()
            .with_active(show.mode != Mode::Unattended)
            .with_title(show.film.title)
            .with_inner_size(show.initial_size);
        let window = events.create_window(attributes).expect("window");
        let host = block_on(WindowSurface::open(window, |_| DeviceDescriptor::default()))
            .expect("window surface");
        let draw = (show.setup)(&host.device);
        let renderer = Renderer::with_options(&host.device, host.format(), show.film.options);
        Self {
            renderer,
            draw,
            host,
            camera: None,
            #[cfg(all(feature = "display", target_os = "macos"))]
            peak_bytes: (std::env::var("PRISM_RESIDENCY_TRACE").as_deref() == Ok("1"))
                .then_some([0; 2]),
        }
    }

    fn draw(&mut self, seconds: f32, free: Option<&Free>) -> bool {
        self.host.present(|device, queue, target, size| {
            let mut desk = Desk {
                renderer: &mut self.renderer,
                device,
                queue,
                target,
                size,
            };
            self.camera = Some((self.draw)(
                &mut desk,
                seconds,
                free.map(|f| Camera {
                    eye: f.eye,
                    target: f.eye + f.ahead(),
                    fov_y: 0.72,
                }),
            ));
        })
    }
}

struct Show {
    initial_size: Size,
    stage: Option<Stage>,
    seconds: f32,
    paused: bool,
    last: Instant,
    keys: HashSet<KeyCode>,
    looking: bool,
    free: Option<Free>,
    frames: (u32, Instant),
    report: bool,
    mode: Mode,
    film: Film,
    setup: Box<dyn Fn(&Device) -> Draw>,
    submitted: u64,
    completed: bool,
    focused: bool,
}

impl Show {
    fn new(film: Film, setup: impl Fn(&Device) -> Draw + 'static, args: &[String]) -> Self {
        let has = |key| args.iter().any(|s| s == key);
        let mode = if has("unattended") {
            Mode::Unattended
        } else if has("preview") {
            Mode::Preview
        } else {
            Mode::Interactive
        };
        let seconds = args
            .iter()
            .find_map(|a| a.parse::<f32>().ok())
            .unwrap_or(0.);
        assert!(seconds.is_finite() && film.duration.is_finite() && film.duration > 0.);
        let initial_size = args
            .iter()
            .find_map(|a| a.strip_prefix("window-pixels="))
            .map(|size| {
                let (width, height) = size.split_once('x').expect("window-pixels=WxH");
                let width: u32 = width.parse().expect("physical width");
                let height: u32 = height.parse().expect("physical height");
                assert!(width > 0 && height > 0);
                Size::Physical(PhysicalSize::new(width, height))
            })
            .unwrap_or_else(|| LogicalSize::new(1280, 720).into());
        Self {
            initial_size,
            stage: None,
            seconds,
            paused: mode != Mode::Unattended && has("paused"),
            last: Instant::now(),
            keys: HashSet::new(),
            looking: false,
            free: None,
            frames: (0, Instant::now()),
            mode,
            film,
            setup: Box::new(setup),
            submitted: 0,
            completed: false,
            focused: false,
            report: has("fps"),
        }
    }

    /// Move the clock. True when the film has come round to its start.
    fn advance(&mut self, dt: f32) -> bool {
        let held = |k| self.keys.contains(&k) as i32 as f32;
        let scrub = held(KeyCode::ArrowRight) - held(KeyCode::ArrowLeft);
        self.seconds += dt
            * if scrub != 0. {
                scrub * 8.
            } else {
                !self.paused as i32 as f32
            };
        let ended = self.seconds >= self.film.duration;
        self.seconds = self.seconds.rem_euclid(self.film.duration);
        ended
    }

    fn press(&mut self, key: KeyCode, repeat: bool) {
        if self.mode == Mode::Unattended {
            return;
        }
        self.keys.insert(key);
        match key {
            KeyCode::Space if !repeat => self.paused = !self.paused,
            KeyCode::KeyR => {
                self.seconds = 0.;
                if self.film.restart_resumes {
                    self.paused = false;
                }
            }
            KeyCode::Comma | KeyCode::Period => {
                self.paused = true;
                self.seconds += if key == KeyCode::Period { 1. } else { -1. } / 60.;
            }
            KeyCode::KeyF => self.free = None,
            _ => {}
        }
    }

    fn tick(&mut self, events: &ActiveEventLoop) {
        let dt = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        if self.advance(dt) && self.mode != Mode::Interactive {
            self.completed = true;
            events.exit();
            return;
        }
        let held = |k| self.keys.contains(&k) as i32 as f32;
        let travel = Vec3::new(
            held(KeyCode::KeyD) - held(KeyCode::KeyA),
            held(KeyCode::KeyE) - held(KeyCode::KeyQ),
            held(KeyCode::KeyW) - held(KeyCode::KeyS),
        );
        let Some(stage) = &mut self.stage else { return };
        if let Some(camera) = stage.camera.filter(|_| travel != Vec3::ZERO) {
            let f = self.free.get_or_insert_with(|| Free::from(camera));
            let ahead = f.ahead();
            let side = Vec3::Y.cross(ahead).normalize();
            f.eye += (side * travel.x + Vec3::Y * travel.y + ahead * travel.z) * 2. * dt;
        }
        if stage.draw(self.seconds, self.free.as_ref()) {
            self.frames.0 += 1;
            self.submitted += 1;
            #[cfg(all(feature = "display", target_os = "macos"))]
            if let (Some(peak), Some(probe)) = (&mut stage.peak_bytes, stage.host.probe()) {
                for (high, sample) in peak.iter_mut().zip(probe.residency()) {
                    *high = (*high).max(sample);
                }
            }
        }
        let span = self.frames.1.elapsed().as_secs_f32();
        if span > 0.5 {
            let title = format!(
                "{}  {:.1} s  {:.0} fps",
                self.film.title,
                self.seconds,
                self.frames.0 as f32 / span
            );
            if self.report {
                println!("{title}  {}x{}", stage.host.size()[0], stage.host.size()[1]);
            }
            stage.host.window().set_title(&title);
            self.frames = (0, Instant::now());
        }
        stage.host.window().request_redraw();
    }
}

impl ApplicationHandler for Show {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.stage.is_none() {
            self.stage = Some(Stage::open(events, self));
            self.last = Instant::now();
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Focused(true) => self.focused = true,
            WindowEvent::Focused(false) => {
                self.looking = false;
                self.keys.clear();
            }
            WindowEvent::Resized(size) => {
                if let Some(stage) = self.stage.as_mut() {
                    stage.host.resize(size);
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => self.looking = self.mode != Mode::Unattended && state == ElementState::Pressed,
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(key) = event.physical_key else {
                    return;
                };
                if event.state == ElementState::Released {
                    self.keys.remove(&key);
                    return;
                }
                if key == KeyCode::Escape {
                    events.exit();
                }
                self.press(key, event.repeat);
            }
            WindowEvent::RedrawRequested => self.tick(events),
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        let (DeviceEvent::MouseMotion { delta }, true, Some(stage)) =
            (event, self.looking, &self.stage)
        else {
            return;
        };
        let Some(camera) = stage.camera else { return };
        let f = self.free.get_or_insert_with(|| Free::from(camera));
        f.yaw += delta.0 as f32 * 0.003;
        f.pitch = (f.pitch - delta.1 as f32 * 0.003).clamp(-1.56, 1.56);
    }
}

impl Film {
    pub fn run(self, args: &[String], setup: impl Fn(&Device) -> Draw + 'static) {
        let mut show = Show::new(self, setup, args);
        let mut builder = EventLoop::builder();
        #[cfg(target_os = "macos")]
        if show.mode == Mode::Unattended {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder
                .with_activation_policy(ActivationPolicy::Accessory)
                .with_activate_ignoring_other_apps(false);
        }
        builder
            .build()
            .expect("event loop")
            .run_app(&mut show)
            .expect("viewer");
        #[cfg(all(feature = "display", target_os = "macos"))]
        if let Some(probe) = show.stage.as_ref().and_then(|stage| stage.host.probe()) {
            if let Some([physical, metal]) = show.stage.as_ref().and_then(|s| s.peak_bytes) {
                eprintln!("sampled_peak_bytes physical={physical} metal={metal}");
            }
            for n in 1..=probe.issued() {
                let [start, acquired, callback, w, h] = probe.acquisition(n);
                let shown = probe.stamp(n);
                println!("present,{n},{start},{acquired},{callback},{shown},{w},{h}");
            }
        }
        if show.mode == Mode::Unattended {
            eprintln!(
                "{} submitted {} frames completed={} focused={}",
                show.film.title, show.submitted, show.completed, show.focused
            );
            if !show.completed || show.submitted == 0 {
                std::process::exit(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECONDS: f32 = 27.5;
    fn playback(args: &[&str]) -> Show {
        let film = Film {
            title: "test",
            duration: SECONDS,
            restart_resumes: true,
            options: RendererOptions::default(),
        };
        Show::new(
            film,
            |_| unreachable!(),
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn unattended_reaches_end_despite_transport_inputs() {
        let mut show = playback(&["unattended", "paused", "27.3"]);
        for key in [
            KeyCode::Space,
            KeyCode::KeyR,
            KeyCode::Comma,
            KeyCode::ArrowLeft,
        ] {
            show.press(key, false);
        }
        assert!(!show.advance(0.1));
        assert!(show.advance(0.11));
        assert!(show.keys.is_empty());
        let mut preview = playback(&["preview", "paused", "4"]);
        preview.film.restart_resumes = false;
        preview.press(KeyCode::KeyR, false);
        assert!(preview.paused);
        assert_eq!(preview.seconds, 0.);
    }

    #[test]
    fn keys_pause_step_scrub_and_replay() {
        let near = |show: &Show, t: f32| assert!((show.seconds - t).abs() < 1e-4);
        let mut show = playback(&["5"]);
        show.advance(0.1);
        near(&show, 5.1);
        show.press(KeyCode::Space, false);
        show.press(KeyCode::Space, true);
        show.advance(0.1);
        near(&show, 5.1);
        show.press(KeyCode::Period, false);
        near(&show, 5.1 + 1. / 60.);
        show.press(KeyCode::Comma, false);
        near(&show, 5.1);
        // Scrubbing works while paused, and backwards through the loop.
        show.press(KeyCode::ArrowLeft, false);
        show.seconds = 0.1;
        show.advance(0.1);
        near(&show, SECONDS - 0.7);
        show.keys.clear();
        show.press(KeyCode::KeyR, false);
        near(&show, 0.);
        show.seconds = SECONDS - 0.05;
        assert!(show.advance(0.1));
        near(&show, 0.05);
    }
}
