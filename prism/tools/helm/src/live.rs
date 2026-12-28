//! Native host. The rehearsal driver uses the same normalized pointer path as the window.
use super::*;
use crate::relationship::Relationship;
use glam::Vec2;
use prism_world::{contact::GeometryMark, rehearsal::Rehearsal};
use std::{
    io::{self, BufRead, Write},
    sync::Arc,
    time::Instant,
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

mod admission;
mod controls;
#[cfg(all(feature = "display", target_os = "macos"))]
mod demand;
mod depth_map;
#[cfg(all(feature = "display", target_os = "macos"))]
mod display;
use controls::{Panel, Pose};

struct View {
    window: Arc<Window>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    poses: [Option<(u64, Pose)>; 8],
    serial: u64,
    recycled: Option<depth_map::Image>,
    drawn: (u64, u64),
    #[cfg(all(feature = "display", target_os = "macos"))]
    display: display::Display,
    cursor: Vec2,
    lens: usize,
    readback: Option<(PathBuf, Buffer)>,
    pending: Option<SurfaceTexture>,
    covered: bool,
    role: ViewRole,
}
impl View {
    fn open(
        instance: &Instance,
        window: Arc<Window>,
        gpu: &mut Option<(Adapter, Device, Queue)>,
        rehearse: bool,
        lens: usize,
    ) -> Self {
        #[cfg(not(all(feature = "display", target_os = "macos")))]
        let surface = instance.create_surface(window.clone()).unwrap();
        #[cfg(all(feature = "display", target_os = "macos"))]
        let (display, surface) = display::Display::open(
            instance,
            &window,
            std::env::var_os("HELM_TRACE").is_some(),
            std::env::var_os("HELM_DIRECT_CLOSE").is_some(),
        );
        let (adapter, device, _) = gpu.get_or_insert_with(|| {
            let adapter = block_on(instance.request_adapter(&RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            }))
            .unwrap();
            let desc = DeviceDescriptor::default();
            #[cfg(all(feature = "display", target_os = "macos"))]
            let desc = if demand::enabled() {
                DeviceDescriptor {
                    required_features: Features::TIMESTAMP_QUERY,
                    ..desc
                }
            } else {
                desc
            };
            let (device, queue) = block_on(adapter.request_device(&desc)).unwrap();

            (adapter, device, queue)
        });
        let [w, h] = window.inner_size().into();
        let mut config = surface.get_default_config(adapter, w, h).unwrap();
        config.format = surface
            .get_capabilities(adapter)
            .formats
            .into_iter()
            .find(TextureFormat::has_srgb_suffix)
            .unwrap();
        if rehearse {
            config.usage |= TextureUsages::COPY_SRC;
        }
        surface.configure(device, &config);

        Self {
            window,
            surface,
            config,
            poses: Default::default(),
            serial: 0,
            recycled: None,
            drawn: (0, 0),
            #[cfg(all(feature = "display", target_os = "macos"))]
            display,
            cursor: Vec2::ZERO,
            lens,
            readback: None,
            pending: None,
            covered: false,
            role: if lens == 1 {
                ViewRole::Primary
            } else {
                ViewRole::Observer
            },
        }
    }
    fn present(&mut self, queue: &Queue) {
        if let Some(drawable) = self.pending.take() {
            self.window.pre_present_notify();
            queue.present(drawable);
        }
    }
    fn reset(&mut self, panel: &mut Panel) {
        self.poses = Default::default();
        panel.release(self.window.id());
    }
}
struct Stage {
    device: Device,
    queue: Queue,
    renderer: Renderer,
    sky: dawn::Dawn,
    film: dawn::Film,
    optics: Option<stack::Optics>,
    depth_reader: Option<depth_map::Reader>,
    cover: Option<depth::Cover>,
    bench: bool,
    sea: Sea,
    base: Option<(Mount, GeometryMark)>,
    panel: Panel,
    source: Option<Sample>,
    relationship: Option<Relationship>,
    binding: Option<admission::Inbox>,
    edits: Option<admission::edits::Edits>,
    publication: Option<publication::Snapshot>,
    prepared: Option<(u64, Option<Sample>, bool)>,
    proof: Option<PathBuf>,
    batch: bool,
    reuse: bool,
    tick: u64,
    clock: Option<(Instant, u64)>,
}

impl Stage {
    fn new(windows: Vec<Arc<Window>>, rehearse: bool, proof: Option<PathBuf>) -> (Self, Vec<View>) {
        let publication = publication::Snapshot::startup();
        let instance = Instance::default();
        let mut gpu = None;
        let views: Vec<_> = windows
            .into_iter()
            .enumerate()
            .map(|(i, w)| View::open(&instance, w, &mut gpu, rehearse || proof.is_some(), 1 - i))
            .collect();
        let (_, device, queue) = gpu.unwrap();
        let format = views[0].config.format;
        assert!(views.iter().all(|v| v.config.format == format));
        let opts = prism_world::RendererOptions::default();
        #[cfg(all(feature = "display", target_os = "macos"))]
        let opts = if demand::enabled() {
            prism_world::RendererOptions {
                meter_only: Some(prism_world::MeterScope::All),
                ..opts
            }
        } else {
            opts
        };
        let renderer = Renderer::with_options(&device, format, opts);
        let (sky, film) = dawn::layers(&device);
        let depth_reader = (std::env::var("HELM_PICK_DEPTH").as_deref() == Ok("1"))
            .then(|| depth_map::Reader::new(&device));
        let mut stage = Self {
            device,
            queue,
            renderer,
            sky,
            film,
            optics: None,
            depth_reader,
            cover: None,
            bench: false,
            sea: Sea::default(),
            base: None,
            panel: Panel::default(),
            source: None,
            relationship: None,
            binding: None,
            edits: None,
            publication: publication.map(|p| p.join().unwrap()),
            prepared: None,
            proof,
            batch: !rehearse
                && views.len() > 1
                && std::env::var("HELM_BATCH").as_deref() == Ok("1"),
            reuse: views.len() > 1 || std::env::var("HELM_REUSE").as_deref() == Ok("1"),

            tick: 114,
            clock: (!rehearse).then(|| (Instant::now(), 114)),
        };
        if std::env::args().nth(1).as_deref() != Some("--cadence") {
            if rehearse {
                stage.edits = admission::edits::Edits::open(&stage);
            }
            stage.binding = admission::Inbox::open(&stage, 8192);
        }
        (stage, views)
    }
    fn command(&mut self, v: &mut View, cmd: &str) {
        let mut args = cmd.split_whitespace();
        let Some(op) = args.next() else { return };
        match op {
            "tick" => {
                let n = args.next().unwrap().parse().unwrap();
                if n < self.tick {
                    self.panel.invalidate();
                }
                self.tick = n;
            }
            "camera" => {
                v.lens = 1 - v.lens;
                v.reset(&mut self.panel);
            }
            "bench" => {
                self.bench = !self.bench;
                self.base = None;
                self.sea = if self.bench {
                    take::bench()
                } else {
                    Sea::default()
                };
                self.prepared = None;
                self.panel.invalidate();
                self.cover = None;
            }
            "cover" => {
                let mount = self.base.expect("mount must be drawn first").0;
                if self.cover.take().is_none() {
                    let frame = self.panel.observe(self.tick).playback();
                    let point =
                        mount.point(frame.anchor("strip-2").unwrap().cap_mm(&frame).unwrap());
                    self.cover = Some(depth::Cover::new(
                        &self.device,
                        point,
                        mount.cameras()[1].eye,
                    ));
                }
                self.prepared = None;
            }
            "optics" => {
                self.optics = if self.optics.is_some() {
                    None
                } else {
                    Some(stack::Optics::new(&self.device))
                };
            }
            "conflicts" => stack::check_conflicts(&self.device, &mut self.sky, &mut self.film),
            "mount" => {
                self.panel.invalidate();
                self.panel.mounted = !self.panel.mounted;
                self.panel.overrides.fill(None);
                self.panel.pads.fill(None);
            }
            "reset" => {
                self.panel.invalidate();
                self.panel.overrides.fill(None);
                self.panel.pads.fill(None);
            }
            "down" | "drag" => {
                let p = Vec2::new(
                    args.next().unwrap().parse().unwrap(),
                    args.next().unwrap().parse().unwrap(),
                );
                assert!(p.is_finite());
                self.pointer(v, op == "down", p);
            }
            "up" => self.panel.release(v.window.id()),
            "pause" => {
                self.clock = if self.clock.is_some() {
                    None
                } else {
                    Some((Instant::now(), self.tick))
                }
            }
            "show" => {}
            _ => panic!("unknown command {cmd}"),
        }
    }

    fn pointer(&mut self, v: &View, down: bool, p: Vec2) {
        #[cfg(all(feature = "display", target_os = "macos"))]
        let latest = v.display.latest();
        #[cfg(not(all(feature = "display", target_os = "macos")))]
        let latest = v.serial;
        if down {
            self.panel.grip = None;
        }
        if let Some((_, pose)) = v.poses[latest as usize % 8]
            .as_ref()
            .filter(|(n, _)| *n == latest)
        {
            if pose.size != <[u32; 2]>::from(v.window.inner_size()) {
                return;
            }
            if down {
                if self.depth_reader.is_some() {
                    if pose.depth.is_none() {
                        return;
                    }
                    let _ = self.device.poll(PollType::Poll);
                }
                self.panel.press(v.window.id(), pose, p)
            } else {
                self.panel.drag(v.window.id(), pose, p)
            }
        }
    }

    fn read(&self, v: &mut View) {
        if let Some((path, buffer)) = v.readback.take() {
            buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            self.device.poll(PollType::wait_indefinitely()).unwrap();
            let mut bytes = buffer.slice(..).get_mapped_range().unwrap().to_vec();
            buffer.unmap();
            if v.config.format == TextureFormat::Bgra8UnormSrgb {
                for p in bytes.as_chunks_mut::<4>().0 {
                    p.swap(0, 2)
                }
            }
            fs::write(path, bytes).unwrap();
        }
    }
    fn simulate(&mut self) -> Mount {
        let m = self.sea.at(self.tick);
        self.base = Some((m, self.sea.world.output.mesh.geometry_mark()));
        m
    }
    fn adopt(&mut self, command: &str) {
        if self.edits.is_some() && matches!(command, "receipt" | "other receipt") {
            return;
        }
        let offer = self
            .binding
            .as_mut()
            .and_then(|b| b.due(admission::Boundary::Draw(self.tick)));
        let change = match self.edits.as_mut() {
            Some(edits) => edits.step(command, self.tick, offer),
            None => offer
                .and_then(|o| o.change.ok())
                .map(|c| c.map(|c| c.relationship)),
        };
        if let Some(relationship) = change {
            self.relationship = relationship;
            self.panel.invalidate();
            self.prepared = None;
        }
    }
    fn advance(&mut self) {
        if let Some((start, tick)) = self.clock {
            self.tick = tick + (start.elapsed().as_secs_f64() * 60.) as u64;
        }
        self.adopt("");
    }
    fn draw(&mut self, v: &mut View, capture: Option<PathBuf>) -> bool {
        self.draw_with(v, capture, Surface::get_current_texture)
    }
    fn draw_with(
        &mut self,
        v: &mut View,
        capture: Option<PathBuf>,
        acquire: impl FnOnce(&Surface<'static>) -> CurrentSurfaceTexture,
    ) -> bool {
        let size = v.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return false;
        }
        if (v.config.width, v.config.height) != (size.width, size.height) {
            v.config.width = size.width;
            v.config.height = size.height;
            v.surface.configure(&self.device, &v.config);
            v.reset(&mut self.panel);
        }
        let drawable = match acquire(&v.surface) {
            CurrentSurfaceTexture::Success(t) | CurrentSurfaceTexture::Suboptimal(t) => t,
            CurrentSurfaceTexture::Outdated => {
                if std::env::var_os("HELM_TRACE").is_some() {
                    eprintln!("acquire failed tick={} size={size:?} outdated", self.tick);
                }
                v.surface.configure(&self.device, &v.config);
                return false;
            }
            reason @ (CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded) => {
                if std::env::var_os("HELM_TRACE").is_some() {
                    eprintln!("acquire failed tick={} size={size:?} {reason:?}", self.tick);
                }
                return false;
            }
            other => panic!("surface unavailable: {other:?}"),
        };
        let observation = self.source.unwrap_or_else(|| self.panel.observe(self.tick));
        let sample = self
            .relationship
            .as_mut()
            .map_or(observation, |r| r.apply("orbiting", observation));
        // Camera movement alone only changes a lens. New geometry or a different
        // set of snapshot participants must begin a fresh preparation.
        let key = (
            self.tick,
            self.panel.mounted.then_some(observation),
            self.panel.mounted && self.optics.is_some(),
        );
        let prepare = !self.reuse || self.prepared != Some(key);
        let mount = if self.bench {
            self.sea.last = Some(self.tick);
            let (m, base) = *self.base.get_or_insert_with(|| {
                (
                    Mount {
                        at: Vec3::ZERO,
                        axes: Mat3::IDENTITY,
                    },
                    self.sea.world.output.mesh.geometry_mark(),
                )
            });
            if prepare {
                self.sea.world.output.mesh.rewind_geometry(base);
            }
            m
        } else if self.sea.last == Some(self.tick) {
            let (m, base) = self.base.unwrap();
            if prepare {
                self.sea.world.output.mesh.rewind_geometry(base);
            }
            m
        } else {
            self.simulate()
        };
        let pose = Pose {
            mount,
            key: self.panel.key,
            camera: mount.cameras()[v.lens],
            size: size.into(),
            sample,
            observed_pads: observation.pads,
            spatial: self
                .relationship
                .as_mut()
                .filter(|_| self.panel.mounted)
                .and_then(|r| r.spatial("orbiting", observation, mount)),
            depth: None,
        };
        if prepare {
            let mesh = &mut self.sea.world.output.mesh;
            if self.panel.mounted {
                publication::attach(&mut self.publication, mount, mesh, &sample.playback());
                if let Some(r) = &mut self.relationship {
                    r.append("orbiting", observation, mount, mesh);
                }
            } else {
                publication::detach(&self.publication, mesh);
            }
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let view = drawable.texture.create_view(&Default::default());
        let mut film = depth_map::Film {
            reader: self.depth_reader.as_mut(),
            film: &mut self.film,
            mount,
            spatial: pose.spatial.as_ref(),
            image: v.recycled.take(),
        };
        {
            let mut passes = arrayvec::ArrayVec::<&mut dyn Layer, 4>::new();
            passes.push(&mut self.sky);
            if let Some(cover) = &mut self.cover {
                passes.push(cover);
            }
            if let Some(optics) = self.optics.as_mut().filter(|_| self.panel.mounted) {
                optics.update(&self.queue, sample.faders[1], sample.pads[2]);
                passes.push(&mut optics.layer);
            }
            passes.push(&mut film);
            let layers = passes.as_mut_slice();
            stack::validate(layers).unwrap();
            assert!(self.renderer.compose_layered(
                &self.device,
                &self.queue,
                &mut encoder,
                &view,
                pose.size,
                prepare.then(|| (&self.sea.world.output.mesh, lighting(&self.sea))),
                Composition::Single {
                    camera: pose.camera,
                    original: false
                },
                v.role,
                layers
            ));
        }
        let pose = Pose {
            depth: film.image,
            ..pose
        };
        let readback = capture.map(|path| {
            let [width, height] = pose.size;
            assert!(pose.size == SIZE || pose.size == [320, 180]);
            assert_eq!((width * 4) % COPY_BYTES_PER_ROW_ALIGNMENT, 0);
            let buffer = self.device.create_buffer(&BufferDescriptor {
                label: None,
                size: u64::from(width * height * 4),
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                drawable.texture.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: None,
                    },
                },
                drawable.texture.size(),
            );
            (path, buffer)
        });
        self.queue.submit([encoder.finish()]);
        v.pending = Some(drawable);
        if !self.batch {
            v.present(&self.queue);
        }
        if readback.is_some() {
            v.readback = readback;
        }
        if v.readback.is_some() && self.proof.is_none() {
            self.read(v);
            let p = pose.project("strip-2");
            let k = pose.project("key-3");
            println!(
                "frame {} {} {} {} {} {} {} {} {} {}",
                self.tick,
                self.panel.key,
                self.panel.mounted,
                self.panel.grip.is_some(),
                sample.faders[1],
                sample.pads[2],
                p.x,
                p.y,
                k.x,
                k.y
            );
            io::stdout().flush().unwrap();
        }
        self.prepared = Some(key);
        #[cfg(all(feature = "display", target_os = "macos"))]
        let next = v.display.issued();
        #[cfg(not(all(feature = "display", target_os = "macos")))]
        let next = v.serial + 1;
        assert!(next > v.serial);
        // Capture each lens immediately. A pair can differ if a second
        // preparation slips in between the two encodes.
        v.drawn = (self.tick, self.renderer.prepare_count());
        v.serial = next;
        v.recycled = v.poses[next as usize % 8]
            .replace((next, pose))
            .and_then(|(_, p)| p.depth);
        true
    }
}

#[derive(Default)]
struct App {
    proof: Option<PathBuf>,
    stage: Option<Stage>,
    views: Vec<View>,
    out: Option<PathBuf>,
    index: u32,
    waiting: Option<WindowId>,
    observer_stamps: Vec<(u64, u64, u64)>,
    observer_first: bool,
    resize_trial: bool,
    swap_trial: bool,
    #[cfg(all(feature = "display", target_os = "macos"))]
    balance: Option<display::Balance>,
    #[cfg(all(feature = "display", target_os = "macos"))]
    input: Option<display::InputTrial>,
    #[cfg(all(feature = "display", target_os = "macos"))]
    demand: Option<demand::Trial>,
    trial: Option<Vec<(Instant, u64, u64, u64)>>,
}

impl ApplicationHandler<String> for App {
    #[cfg(all(feature = "display", target_os = "macos"))]
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let (Some(t), Some(stage)) = (&mut self.demand, &mut self.stage) {
            t.step(el, stage, &mut self.views);
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.stage.is_some() {
            return;
        }
        let window = |active| {
            el
            .create_window(
                Window::default_attributes()
                    .with_active(active)
                    .with_title("Prism · Helm   |   C camera    M panel    O optics    R reset    Space pause")
                    .with_inner_size(PhysicalSize::new(SIZE[0], SIZE[1])),
            )
            .unwrap()
        };
        let mut windows = vec![Arc::new(window(true))];
        if std::env::var("HELM_PAIR").as_deref() == Ok("1") {
            let second = window(std::env::var_os("HELM_PASSIVE_PEER").is_none());
            if self.out.is_some() && std::env::var_os("HELM_RETIRE").is_some() {
                let _ = second.request_inner_size(PhysicalSize::new(320, 180));
            }
            #[cfg(all(feature = "display", target_os = "macos"))]
            if demand::enabled() {
                let _ = second.request_inner_size(PhysicalSize::new(320, 180));
            }
            if std::env::var_os("HELM_FLOAT_PEER").is_some() {
                second.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
            }
            second.set_title("Prism · Helm | Second camera");
            if let Ok(mut pos) = windows[0].outer_position() {
                pos.x += 160;
                pos.y += 96;
                second.set_outer_position(pos);
            }
            windows.push(Arc::new(second));
        }
        let (stage, views) = Stage::new(windows, self.out.is_some(), self.proof.clone());
        let paired = self.trial.is_some() && views.len() == 2;
        self.observer_first = paired && std::env::var_os("HELM_OBSERVER_FIRST").is_some();
        self.swap_trial = paired && std::env::var_os("HELM_SWAP").is_some();
        self.resize_trial = paired && std::env::var_os("HELM_RESIZE").is_some();
        #[cfg(all(feature = "display", target_os = "macos"))]
        if paired && !self.swap_trial && std::env::var_os("HELM_BALANCE").is_some() {
            self.balance = Some(display::Balance::default());
        }
        #[cfg(all(feature = "display", target_os = "macos"))]
        if demand::enabled() {
            assert!(paired && !stage.batch);
            self.demand = Some(demand::Trial::new(&stage));
        }
        self.stage = Some(stage);
        self.views = views;
        if self.out.is_some() {
            println!(
                "ready{}",
                if cfg!(all(feature = "display", target_os = "macos")) {
                    " display"
                } else {
                    ""
                }
            );
            io::stdout().flush().unwrap();
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, cmd: String) {
        if cmd == "quit" {
            el.exit();
            return;
        }
        let stage = self.stage.as_mut().unwrap();
        stage.adopt(&cmd);
        let (i, cmd) = cmd
            .strip_prefix("other ")
            .map_or((0, cmd.as_str()), |c| (1, c));
        if cmd == "close" {
            let id = self.views[i].window.id();
            self.window_event(el, id, WindowEvent::CloseRequested);
            println!("closed {}", self.views.len());
            io::stdout().flush().unwrap();
            return;
        }
        let v = &mut self.views[i];
        if cmd == "targets" {
            let targets = stage.renderer.observer_targets();
            println!(
                "targets {} {}",
                targets.first.extent[0],
                targets.second.map_or(0, |t| t.extent[0])
            );
            io::stdout().flush().unwrap();
            return;
        }
        if cmd == "anchor" {
            let pose = v.poses[v.serial as usize % v.poses.len()]
                .as_ref()
                .and_then(|(_, pose)| pose.anchor());
            if let Some((name, xy)) = pose {
                println!("anchor {name} {} {}", xy.x, xy.y)
            } else {
                println!("none")
            }
            io::stdout().flush().unwrap();
            return;
        }
        if cmd == "stats" {
            println!(
                "stats {} {} {}",
                stage.tick,
                stage.renderer.prepare_count(),
                v.serial
            );
            io::stdout().flush().unwrap();
            return;
        }
        #[cfg(all(feature = "display", target_os = "macos"))]
        if cmd == "receipt" {
            // Only rehearsals poll. Give AppKit its run loop between attempts.
            if v.display.latest() == v.serial && v.serial > 0 {
                println!("shown {}", v.serial);
            } else {
                if v.display.stamp(v.serial) == u64::MAX {
                    stage.draw(v, None);
                }
                println!("pending");
            }
            io::stdout().flush().unwrap();
            return;
        }
        // Rehearsal only. Submit a moving pose and immediately press before
        // returning to AppKit. The previous receipt must still own the pick.
        #[cfg(all(feature = "display", target_os = "macos"))]
        let cmd = if let Some(press) = cmd
            .strip_prefix("queue ")
            .or_else(|| cmd.strip_prefix("queue-cover "))
        {
            let before = v.serial;
            assert_eq!(v.display.latest(), before);
            stage.command(
                v,
                if cmd.starts_with("queue-cover ") {
                    "cover"
                } else {
                    "tick 138"
                },
            );
            assert!(stage.draw(v, None));
            assert!(v.serial > before);
            assert_eq!(v.display.latest(), before, "no overlap observed");
            press
        } else {
            cmd
        };
        stage.command(v, cmd);
        // AppKit may still be exposing the surface on the first command.
        // Retry only the draw so a toggle or press executes exactly once.
        self.waiting = Some(v.window.id());
        v.window.request_redraw();
    }
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(s) = &mut self.stage else { return };
        let Some(i) = self.views.iter().position(|v| v.window.id() == id) else {
            return;
        };
        if matches!(event, WindowEvent::CloseRequested) {
            s.panel.release(id);
            self.views.remove(i);
            if self.trial.is_some() {
                el.exit();
                return;
            }
            if let [remaining] = self.views.as_slice() {
                // Helm draws at the configured surface size. Keep its last
                // submitted extent even if a resize is waiting for redraw.
                let extent = [remaining.config.width, remaining.config.height];
                s.renderer.retain_observer(extent);
                if let Some(optics) = &mut s.optics {
                    optics.layer.retain_extent(extent);
                }
            }
            if let Some(v) = self.views.iter().find(|v| !v.covered) {
                v.window.request_redraw()
            } else {
                el.exit();
            }
            return;
        }
        #[cfg(all(feature = "display", target_os = "macos"))]
        if self.demand.is_some() {
            return;
        }
        if let Some(out) = &self.out {
            if self.waiting == Some(id) && matches!(event, WindowEvent::RedrawRequested) {
                let v = &mut self.views[i];
                let path = out.join(format!("{}.rgba", self.index));
                if s.draw(v, Some(path)) {
                    self.index += 1;
                    self.waiting = None;
                } else {
                    v.window.request_redraw();
                }
            }
            return;
        }
        if self.trial.is_some() && !matches!(event, WindowEvent::RedrawRequested) {
            return;
        }
        let v = &mut self.views[i];
        match event {
            WindowEvent::RedrawRequested => {
                if self.views.iter().position(|v| !v.covered) != Some(i) {
                    return;
                }
                let frame = self.trial.as_ref().map_or(0, Vec::len);
                if s.proof.is_some() {
                    // Start each lens on the same unobscured control before motion.
                    s.tick = 114
                        + if frame % 120 < 24 {
                            0
                        } else {
                            (frame % 120) as u64
                        };
                } else {
                    s.advance();
                }
                #[cfg(all(feature = "display", target_os = "macos"))]
                if let (Some(input), Some(trial)) = (&mut self.input, &self.trial) {
                    input.inject(s, &self.views, trial.len());
                }
                #[cfg(all(feature = "display", target_os = "macos"))]
                if let Some(balance) = &mut self.balance {
                    balance.update(&self.views, &mut self.observer_first);
                }
                let mut drew = true;
                for offset in 0..self.views.len() {
                    let index = if self.observer_first ^ (self.swap_trial && frame >= 80) {
                        1 - offset
                    } else {
                        offset
                    };
                    let view = &mut self.views[index];
                    if view.covered {
                        continue;
                    }
                    let capture = s
                        .proof
                        .as_ref()
                        .filter(|_| frame < 360 && matches!(frame % 120, 0 | 24 | 28 | 100))
                        .map(|dir| dir.join(format!("{frame}-{index}.rgba")));
                    drew &= s.draw(view, capture);
                }
                #[cfg(all(feature = "display", target_os = "macos"))]
                if self.input.is_some() && self.trial.as_ref().is_some_and(|t| t.len() >= 24) {
                    assert!(drew, "input trace needs both draws");
                }
                if s.batch {
                    for view in &mut self.views {
                        view.present(&s.queue);
                    }
                }
                if s.proof.is_some() {
                    // Wait for the copies only after both presentation calls.
                    for view in &mut self.views {
                        s.read(view);
                    }
                }
                let (v, others) = self.views[i..].split_first_mut().unwrap();
                if let Some(stamps) = &mut self.trial {
                    if drew {
                        if let Some(other) = others.first() {
                            let (tick, preps) = other.drawn;
                            self.observer_stamps.push((tick, other.serial, preps));
                        }
                        let (tick, preps) = v.drawn;
                        stamps.push((Instant::now(), tick, v.serial, preps));
                        match stamps.len() {
                            112 | 232 if self.resize_trial => {
                                let [w, h] = if stamps.len() == 112 {
                                    [640, 360]
                                } else {
                                    SIZE
                                };
                                let _ =
                                    others[0].window.request_inner_size(PhysicalSize::new(w, h));
                            }
                            120 => s.command(v, "optics"),
                            240 => s.command(v, "mount"),
                            368 => {
                                let stamps = &stamps[..360];
                                println!(
                                    "{} preparations for {} scene steps",
                                    stamps[359].3,
                                    stamps.len()
                                );
                                for (i, chunk) in stamps.chunks(120).enumerate() {
                                    let mut durations = chunk[10..]
                                        .windows(2)
                                        .map(|pair| (pair[1].0 - pair[0].0).as_micros())
                                        .collect::<Vec<_>>();
                                    durations.sort_unstable();
                                    println!("phase {i} ticks {}..{} warm submission us p50={} p95={} max={}",chunk[0].1,chunk[119].1,durations[54],durations[103],durations[108]);
                                }
                                #[cfg(all(feature = "display", target_os = "macos"))]
                                for (i, (time, tick, serial, preps)) in stamps.iter().enumerate() {
                                    display::trace(&v.display, i, 0, *serial);
                                    println!(
                                        "stamp,{i},{tick},{serial},{preps},{},{}",
                                        time.duration_since(stamps[0].0).as_nanos(),
                                        v.display.stamp(*serial)
                                    );
                                    if let Some(other) = others.first() {
                                        let (tick, n, preps) = self.observer_stamps[i];
                                        display::trace(&other.display, i, 1, n);
                                        println!(
                                            "observer,{i},{tick},{n},{preps},{},{}",
                                            time.duration_since(stamps[0].0).as_nanos(),
                                            other.display.stamp(n)
                                        );
                                    }
                                }
                                #[cfg(all(feature = "display", target_os = "macos"))]
                                if let Some(input) = &self.input {
                                    input.report();
                                }
                                el.exit();
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                if s.clock.is_some() {
                    v.window.request_redraw()
                }
                return;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let d = v.window.inner_size();
                v.cursor = Vec2::new(
                    position.x as f32 / d.width.max(1) as f32,
                    position.y as f32 / d.height.max(1) as f32,
                );
                if s.panel.grip.is_none() {
                    return;
                }
                s.pointer(v, false, v.cursor);
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state == ElementState::Pressed {
                    s.pointer(v, true, v.cursor)
                } else {
                    s.panel.release(id)
                }
            }
            WindowEvent::Focused(false) => s.panel.release(id),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                match event.logical_key.as_ref() {
                    Key::Character("o") => s.command(v, "optics"),
                    Key::Character("m") => s.command(v, "mount"),
                    Key::Character("c") => s.command(v, "camera"),
                    Key::Character("r") => s.command(v, "reset"),
                    Key::Named(NamedKey::Space) => s.command(v, "pause"),
                    Key::Named(NamedKey::Escape) => {
                        el.exit();
                        return;
                    }
                    _ => return,
                }
            }
            WindowEvent::Resized(size) => {
                v.covered = size.width == 0 || size.height == 0;
                v.reset(&mut s.panel);
            }
            WindowEvent::Occluded(covered) => {
                v.covered = covered;
                if covered {
                    v.reset(&mut s.panel);
                }
            }
            _ => return,
        }
        if let Some(v) = self.views.iter().find(|v| !v.covered) {
            v.window.request_redraw()
        }
    }
}
pub fn run(out: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let proof = std::env::var_os("HELM_FRAMES")
        .filter(|_| std::env::args().nth(1).as_deref() == Some("--cadence"))
        .map(PathBuf::from);
    if let Some(path) = &proof {
        fs::create_dir(path)?;
    }
    let events = EventLoop::<String>::with_user_event().build()?;
    if let Some(path) = &out {
        fs::create_dir(path)?;
        let proxy = events.create_proxy();
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                if proxy.send_event(line).is_err() {
                    return;
                }
            }
            let _ = proxy.send_event("quit".into());
        });
    }
    let mut app = App {
        proof,
        out,
        #[cfg(all(feature = "display", target_os = "macos"))]
        input: (std::env::var("HELM_INPUT").as_deref() == Ok("1")
            && std::env::var("HELM_PAIR").as_deref() == Ok("1")
            && std::env::args().nth(1).as_deref() == Some("--cadence"))
        .then(display::InputTrial::default),
        trial: (std::env::args().nth(1).as_deref() == Some("--cadence"))
            .then(|| Vec::with_capacity(368)),
        ..Default::default()
    };
    events.run_app(&mut app)?;
    if let Some(edits) = app.stage.and_then(|stage| stage.edits) {
        edits.finish()?;
    }
    Ok(())
}
