//! play [take=FILE] [view=chase|contact|trackside] [size=1600x900] [rate=1] [record=FILE]
//!      [profile=cpu|gpu] [observer=trackside|chase|contact] [observer_size=640x360]
//!      [trial=SECONDS] [from=0] [sync=on|off] [budget=HZ] [pad=on|off]
//!
//! With `take`, the window replays that file until a riding key or a controller takes over.
//! Every ride is written to `record` as a take that `film` can shoot.
mod hands;
mod pad;
mod profile;
use profile::Profile;

use hands::Hands;
use pad::{Pad, Press};
use prism_lampway::{
    block_on,
    course::Course,
    ride::{Ride, Take, DT},
    scene::{Desk, Motion, Scene, SurfaceOptions, View},
};
use prism_world::Renderer;
use std::{collections::HashMap, error::Error, path::PathBuf, sync::Arc, time::Instant};
use wgpu::*;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

struct Options {
    profile: bool,
    gpu: bool,
    observer: Option<View>,
    observer_size: Option<[u32; 2]>,
    motion: Motion,
    surfaces: SurfaceOptions,
    depth: prism_world::DepthPolicy,
    take: Option<Take>,
    view: View,
    size: PhysicalSize<u32>,
    rate: f32,
    record: PathBuf,
    trial: Option<f32>,
    from: f32,
    sync: bool,
    budget: Option<u32>,
}

struct Stage {
    profile: Option<Profile>,
    window: Arc<Window>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    device: Device,
    queue: Queue,
    renderer: Renderer,
    scene: Scene,
}

struct App {
    options: Options,
    course: Arc<Course>,
    stage: Option<Stage>,
    ride: Ride,
    ridden: Take,
    hands: Hands,
    pad: Option<Pad>,
    /// A controller also reaches windows behind others, so listen only in front.
    focused: bool,
    /// Nobody has touched anything yet, so the sled holds at the top.
    waiting: bool,
    /// The controller did the riding last, so losing it stops the ride.
    by_pad: bool,
    view: View,
    rate: f32,
    paused: bool,
    covered: bool,
    /// Ride seconds owed to the simulation, below one tick after stepping.
    owed: f32,
    last: Option<Instant>,
    /// Seconds between presents, and spent encoding, for a trial.
    frames: Vec<[f32; 2]>,
    trial_ended: bool,
    title: (Instant, u32),
}

impl App {
    fn restart(&mut self) {
        self.save();
        self.ride = Ride::new(self.course.clone());
        self.ridden = Take::default();
        self.owed = 0.;
        self.last = None;
        if self.options.trial.is_some() {
            while self.ride.seconds() < self.options.from {
                self.tick();
            }
        }
    }

    fn save(&self) {
        // Nothing worth keeping before the first second.
        if self.ridden.0.len() < 120 || self.options.trial.is_some() {
            return;
        }
        if let Some(dir) = self.options.record.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::fs::write(&self.options.record, self.ridden.write()) {
            Ok(()) => println!(
                "{:.1} s, {} of {} lamps, best {:.0} km/h. Take: {}",
                self.ride.seconds(),
                self.ride.lamps_lit(),
                self.ride.lit.len(),
                self.ride.best * 3.6,
                self.options.record.display()
            ),
            Err(e) => eprintln!("{}: {e}", self.options.record.display()),
        }
    }

    fn tick(&mut self) {
        let input = match &self.options.take {
            Some(take) => take.at(self.ride.tick as usize),
            None => self.hands.input(),
        };
        self.ride.step(input);
        self.ridden.0.push(input);
    }

    fn press(&mut self, press: Press) {
        match press {
            Press::Camera => {
                let i = View::ALL.iter().position(|v| *v == self.view).unwrap();
                self.view = View::ALL[(i + 1) % View::ALL.len()];
            }
            Press::Restart => {
                self.waiting = false;
                self.restart();
            }
            Press::Pause if self.waiting => self.waiting = false,
            Press::Pause => self.paused = !self.paused,
            Press::Gone => self.paused |= self.by_pad && !self.waiting,
            Press::Slow => self.rate = if self.rate < 1. { 1. } else { 0.25 },
        }
    }

    fn listen(&mut self) {
        let Some(pad) = &mut self.pad else { return };
        let (held, pressed) = pad.poll();
        if !self.focused || self.options.trial.is_some() {
            self.hands.pad = Default::default();
            if pressed.contains(&Press::Gone) {
                self.press(Press::Gone);
            }
            return;
        }
        // Take over from a replay at the point it has reached.
        if held.any() {
            self.options.take = None;
            self.waiting = false;
            self.by_pad = true;
        }
        self.hands.pad = held;
        for p in pressed {
            self.press(p);
        }
    }

    fn draw(&mut self) {
        self.listen();
        let now = Instant::now();
        let real = self
            .last
            .replace(now)
            .map_or(0., |l| (now - l).as_secs_f32());
        if !self.paused && !self.waiting {
            // Slow the ride down instead of skipping ahead after a long stall.
            self.owed += real.min(0.1) * self.rate;
            while self.owed >= DT {
                self.owed -= DT;
                self.tick();
            }
        }
        if let Some(pad) = &mut self.pad {
            let live = self.focused && !self.paused && self.options.take.is_none();
            pad.feel(&self.ride, live);
        }
        let u = self.owed / DT;
        let Some(s) = &mut self.stage else { return };
        let size = s.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        if (s.config.width, s.config.height) != (size.width, size.height) {
            (s.config.width, s.config.height) = (size.width, size.height);
            s.surface.configure(&s.device, &s.config);
        }
        let acquire = Instant::now();
        let drawable = match s.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => t,
            CurrentSurfaceTexture::Outdated => return s.surface.configure(&s.device, &s.config),
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => return,
            other => panic!("surface unavailable: {other:?}"),
        };
        let begun = Instant::now();
        let target = drawable.texture.create_view(&Default::default());
        let mut e = s.device.create_command_encoder(&Default::default());
        // Half of a 60 Hz frame, in ride time, whatever the display rate.
        s.scene.shutter = 0.5 / 60. * self.rate;
        let mut desk = Desk {
            renderer: &mut s.renderer,
            device: &s.device,
            queue: &s.queue,
            target: &target,
            size: size.into(),
        };
        if let Some(p) = &s.profile {
            p.mark(&mut e, 0);
        }
        s.scene.prepare(&mut desk, &mut e, &self.ride, u);
        let prepared = Instant::now();
        if let Some(p) = &s.profile {
            p.mark(&mut e, 1);
        }
        s.scene.draw(&mut desk, &mut e, &self.course, self.view);
        if let Some(p) = &s.profile {
            p.mark(&mut e, 2);
        }
        s.queue.submit([e.finish()]);
        let primary = Instant::now();
        if let Some(p) = &s.profile {
            if let Some((view, offscreen)) = &p.observer {
                let mut observer = s.device.create_command_encoder(&Default::default());
                desk.target = offscreen;
                desk.size = [offscreen.texture().width(), offscreen.texture().height()];
                p.mark(&mut observer, 3);
                assert!(s.scene.draw(&mut desk, &mut observer, &self.course, *view));
                p.mark(&mut observer, 4);
                s.queue.submit([observer.finish()]);
            }
        }
        let presented = Instant::now();
        s.window.pre_present_notify();
        s.queue.present(drawable);
        if let Some(p) = &mut s.profile {
            p.push([
                real,
                (acquire - now).as_secs_f32(),
                (begun - acquire).as_secs_f32(),
                (prepared - begun).as_secs_f32(),
                (primary - prepared).as_secs_f32(),
                (presented - primary).as_secs_f32(),
                presented.elapsed().as_secs_f32(),
            ]);
        }
        if self.options.trial.is_some() {
            self.frames.push([real, begun.elapsed().as_secs_f32()]);
        }

        self.title.1 += 1;
        let since = self.title.0.elapsed().as_secs_f32();
        if since > 0.5 {
            let fps = self.title.1 as f32 / since;
            s.window.set_title(&format!(
                "Lampway · {:.0} km/h · {} lamps · {:.1} s · {fps:.0} fps{}{}",
                self.ride.speed() * 3.6,
                self.ride.lamps_lit(),
                self.ride.finished.unwrap_or(self.ride.seconds()),
                if self.rate < 1. { " · slow" } else { "" },
                if self.waiting {
                    " · steer or tuck to set off"
                } else if self.paused {
                    " · paused: P or + to ride on"
                } else if self.options.take.is_some() {
                    " · replay"
                } else {
                    ""
                },
            ));
            self.title = (Instant::now(), 0);
        }
    }

    fn report(&mut self) {
        let Some(s) = &self.stage else { return };
        if let Some(p) = &s.profile {
            p.report(&s.device, &s.queue);
        }
        // The first second warms caches and pipelines.
        let mut seen = 0.;
        let warm: Vec<_> = self
            .frames
            .iter()
            .filter(|f| {
                seen += f[0];
                seen > 1.
            })
            .collect();
        if warm.is_empty() {
            return println!("no warm frames");
        }
        let column = |i: usize| {
            let mut v: Vec<f32> = warm.iter().map(|f| f[i] * 1e3).collect();
            v.sort_by(f32::total_cmp);
            v
        };
        let (gap, cpu) = (column(0), column(1));
        let at = |v: &[f32], q: f32| v[((v.len() - 1) as f32 * q) as usize];
        println!(
            "{}x{} {:?} {} frames: draw callback median {:.2}, p95 {:.2}, p99 {:.2}, max {:.2} ms; over 1.5 medians {}; encode through present call median {:.2}, p95 {:.2} ms",
            s.config.width,
            s.config.height,
            s.config.present_mode,
            gap.len(),
            at(&gap, 0.5),
            at(&gap, 0.95),
            at(&gap, 0.99),
            at(&gap, 1.),
            gap.iter().filter(|g| **g > at(&gap, 0.5) * 1.5).count(),
            at(&cpu, 0.5),
            at(&cpu, 0.95),
        );
        if let Some((_, ms, scale)) = s.renderer.budget_reading() {
            println!("budget: last GPU reading {ms:.2} ms at level {scale}");
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.stage.is_some() {
            return;
        }
        let window = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title("Lampway")
                    .with_inner_size(self.options.size),
            )
            .unwrap(),
        );
        let instance = Instance::default();
        let surface = instance.create_surface(window.clone()).unwrap();
        let adapter = block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .unwrap();
        // The adaptive budget reads GPU timestamps.
        let timing = if self.options.budget.is_some() || self.options.gpu {
            adapter.features()
                & (Features::TIMESTAMP_QUERY | Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        } else {
            Features::empty()
        };
        let (device, queue) = block_on(adapter.request_device(&DeviceDescriptor {
            required_features: timing,
            ..Default::default()
        }))
        .unwrap();
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .unwrap();
        config.format = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(TextureFormat::has_srgb_suffix)
            .expect("an sRGB surface");
        config.present_mode = if self.options.sync {
            PresentMode::AutoVsync
        } else {
            PresentMode::AutoNoVsync
        };
        surface.configure(&device, &config);
        let (mut renderer, mut scene) = Scene::setup_surfaces(
            &device,
            &queue,
            &self.course,
            config.format,
            self.options.depth,
            self.options.surfaces,
        );
        scene.set_motion(&device, self.options.motion);
        if let Some(hz) = self.options.budget {
            if !renderer.set_budget(&device, &queue, Some(hz)) {
                eprintln!("this device cannot keep a frame budget");
            }
        }
        window.request_redraw();
        self.stage = Some(Stage {
            profile: self.options.profile.then(|| {
                Profile::new(
                    &device,
                    &config,
                    self.options.observer,
                    self.options.observer_size,
                    self.options.gpu,
                )
            }),
            window,
            surface,
            config,
            device,
            queue,
            renderer,
            scene,
        });
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.save();
                el.exit();
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                if let Some(t) = self.options.trial {
                    if self.ride.seconds() >= self.options.from + t && !self.trial_ended {
                        self.trial_ended = true;
                        self.report();
                        el.exit();
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } if !event.repeat => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                let down = event.state == ElementState::Pressed;
                if self.hands.key(code, down) {
                    // Take over from a replay at the point it has reached.
                    if down && self.options.trial.is_none() {
                        self.options.take = None;
                        self.waiting = false;
                        self.by_pad = false;
                    }
                    return;
                }
                if !down {
                    return;
                }
                match code {
                    KeyCode::KeyC => self.press(Press::Camera),
                    KeyCode::KeyR => self.press(Press::Restart),
                    KeyCode::KeyP => self.press(Press::Pause),
                    KeyCode::KeyT => self.press(Press::Slow),
                    KeyCode::Escape => {
                        self.save();
                        el.exit();
                    }
                    _ => {}
                }
            }
            // A key released in another window never reports it.
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                self.hands = Hands::default();
            }
            WindowEvent::Occluded(covered) => {
                self.covered = covered;
                self.last = None;
                // A covered window presents nothing, so a trial would never end.
                if covered && self.options.trial.is_some() && !self.trial_ended {
                    self.trial_ended = true;
                    eprintln!(
                        "the window was covered at {:.1} s, so the trial stops here",
                        self.ride.seconds()
                    );
                    self.report();
                    el.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(s) = self.stage.as_ref().filter(|_| !self.covered) {
            s.window.request_redraw();
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: HashMap<String, String> = std::env::args()
        .skip(1)
        .filter_map(|a| a.split_once('=').map(|(k, v)| (k.into(), v.into())))
        .collect();
    let get = |k: &str, default: &str| args.get(k).cloned().unwrap_or_else(|| default.into());
    let size = get("size", "1600x900");
    let (w, h) = size.split_once('x').ok_or("size=WxH")?;
    let observer = args
        .get("observer")
        .map(|name| View::parse(name).ok_or("observer=chase|contact|trackside"))
        .transpose()?;
    let observer_size = if let Some(size) = args.get("observer_size") {
        let (x, y) = size.split_once('x').ok_or("observer_size=WxH")?;
        let extent = [x.parse::<u32>()?, y.parse::<u32>()?];
        if observer.is_none()
            || extent.contains(&0)
            || extent[0] > w.parse()?
            || extent[1] > h.parse()?
        {
            return Err(
                "observer_size requires a camera and positive dimensions within the primary size"
                    .into(),
            );
        }
        Some(extent)
    } else {
        None
    };
    let (profile, gpu) =
        match get("profile", if observer.is_some() { "cpu" } else { "off" }).as_str() {
            "off" if observer.is_none() => (false, false),
            "cpu" => (true, false),
            "gpu" => (true, true),
            _ => return Err("profile=cpu|gpu for a trial, omit observer to disable".into()),
        };
    if profile && !args.contains_key("trial") {
        return Err("profiling requires trial=SECONDS".into());
    }
    let options = Options {
        profile,
        gpu,
        observer,
        observer_size,
        surfaces: SurfaceOptions::parse(&get("masonry", "plain"), &get("larch", "slim"))?,
        motion: get("motion", "original").parse()?,
        depth: Scene::depth(&get("depth", "forward"))?,
        take: args
            .get("take")
            .map(|p| Ok::<_, Box<dyn Error>>(Take::parse(&std::fs::read_to_string(p)?)?))
            .transpose()?,
        view: View::parse(&get("view", "chase")).ok_or("view=chase|contact|trackside")?,
        size: PhysicalSize::new(w.parse()?, h.parse()?),
        rate: get("rate", "1").parse::<f32>()?.clamp(0.02, 1.),
        record: get(
            "record",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../target/lampway/last.txt"
            ),
        )
        .into(),
        trial: args.get("trial").map(|t| t.parse()).transpose()?,
        from: get("from", "0").parse()?,
        sync: get("sync", "on") != "off",
        budget: args.get("budget").map(|t| t.parse()).transpose()?,
    };
    println!(
        "Left/Right steer   Up tuck   Down heels   Space slide\n\
         C camera   T slow motion   P pause   R restart   Esc quit\n\
         Controller: left stick steer   ZR tuck   ZL heels   B or R slide\n\
         X camera   L slow motion   + pause   - restart"
    );
    let course = Arc::new(Course::new());
    let pad = (get("pad", "on") != "off")
        .then(|| {
            Pad::new()
                .map_err(|e| eprintln!("no controllers: {e}"))
                .ok()
        })
        .flatten();
    let waiting = options.take.is_none() && options.trial.is_none();
    let mut app = App {
        view: options.view,
        rate: options.rate,
        ride: Ride::new(course.clone()),
        course,
        options,
        stage: None,
        ridden: Take::default(),
        hands: Hands::default(),
        pad,
        focused: false,
        waiting,
        by_pad: false,
        paused: false,
        covered: false,
        owed: 0.,
        last: None,
        frames: Vec::new(),
        trial_ended: false,
        title: (Instant::now(), 0),
    };
    app.restart();
    EventLoop::new()?.run_app(&mut app)?;
    Ok(())
}
