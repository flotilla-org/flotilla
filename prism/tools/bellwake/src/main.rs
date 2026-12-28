mod cast;
mod chart;
mod game;
#[cfg(feature = "live")]
mod live;
mod music;
mod paint;
mod render;
mod replay;
#[cfg(test)]
mod tests;
mod village;
mod whale;
use game::Game;
use prism_capture::{Capture, FORMAT};
use prism_shot_viewer::{block_on, Desk};
use prism_world::{Camera, Renderer};
use render::{options, tiller, Bay};
use replay::Replay;
use wgpu::*;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
struct Studio {
    device: Device,
    queue: Queue,
    renderer: Renderer,
    bay: Bay,
    film: Capture,
    size: [u32; 2],
}
impl Studio {
    fn new(size: [u32; 2]) -> Result<Self> {
        let a = block_on(Instance::default().request_adapter(&Default::default()))?;
        eprintln!("{} {:?}", a.get_info().name, a.get_info().backend);
        let (device, queue) = block_on(a.request_device(&Default::default()))?;
        let renderer = Renderer::with_options(&device, FORMAT, options());
        let bay = Bay::new(&device);
        let film = Capture::new(&device, size[0], size[1]);
        Ok(Self {
            device,
            queue,
            renderer,
            bay,
            film,
            size,
        })
    }
    fn draw(&mut self, g: &Game, camera: Camera) {
        self.bay.draw(
            &mut Desk {
                device: &self.device,
                queue: &self.queue,
                renderer: &mut self.renderer,
                size: self.size,
                target: &self.film.view(),
            },
            g,
            camera,
        );
    }
    fn shot(&mut self, g: &Game, camera: Camera) -> Result<Vec<u8>> {
        self.draw(g, camera);
        let mut pixels = vec![];
        self.film.collect(&self.device, &self.queue, &mut pixels)?;
        Ok(pixels)
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(feature = "live")]
    if args.is_empty() {
        return live::run(None, None, false);
    }
    let usage = "bellwake [record FILE | replay FILE | preview FILE | trace FILE | still FILE TICK PNG | film FILE FPS MP4 | bench FILE TICK ...]";
    let [cmd, path, extra @ ..] = &args[..] else {
        return Err(usage.into());
    };
    #[cfg(feature = "live")]
    if cmd == "record" {
        return live::run(None, Some(path.clone()), false);
    }
    let mut r = Replay {
        tape: replay::read(path)?,
        ..Default::default()
    };
    match (cmd.as_str(), extra) {
        #[cfg(feature = "live")]
        ("replay" | "preview", []) => live::run(Some(r.tape), None, cmd == "preview"),
        ("trace", []) => {
            for t in 1..=r.tape.len() as u32 {
                let g = r.seek(t);
                if t % 60 == 0 || !g.cues.is_empty() {
                    println!(
                        "{t} {:.1} ({:.2} {:.2}) h{:.1} yaw {:.3} sp {:.1} {:?} {:?} {:?}",
                        g.time(),
                        g.pos.x,
                        g.pos.y,
                        g.height,
                        g.yaw,
                        g.velocity.length(),
                        g.near(),
                        g.cues,
                        g.invited
                    );
                }
            }
            Ok(())
        }
        ("still", [tick, file]) => {
            let mut studio = Studio::new([1280, 720])?;
            let g = r.seek(tick.parse()?);
            let pixels = studio.shot(g, tiller(g))?;
            studio.film.still(file, &pixels)
        }
        ("film", [fps, file]) => {
            let fps: u32 = fps.parse()?;
            if !(1..=240).contains(&fps) {
                return Err("expected fps in 1..240".into());
            }
            let mut studio = Studio::new([1280, 720])?;
            let audio = format!("{file}.{}.wav", std::process::id());
            let wav = std::fs::File::create_new(&audio)?;
            let result = (|| {
                music::wav(std::io::BufWriter::new(wav), &r.tape)?;
                let target = studio.film.view();
                let mut desk = Desk {
                    device: &studio.device,
                    queue: &studio.queue,
                    renderer: &mut studio.renderer,
                    size: studio.size,
                    target: &target,
                };
                let mut pixels = vec![];
                studio
                    .film
                    .movie(file, fps, "17", Some((&audio, 0.)), |sink| {
                        let frames = (r.tape.len() as u64 * fps as u64).div_ceil(game::HZ as u64);
                        for n in 0..frames {
                            let g = r.seek((n * game::HZ as u64 / fps as u64) as u32);
                            studio.bay.draw(&mut desk, g, tiller(g));
                            studio
                                .film
                                .collect(&studio.device, &studio.queue, &mut pixels)?;
                            sink.write_all(&pixels)?;
                        }
                        Ok(())
                    })
            })();
            std::fs::remove_file(audio)?;
            result
        }
        ("bench", ticks) => {
            let mut studio = Studio::new([1280, 720])?;
            let d = studio.device.clone();
            for tick in ticks {
                let g = r.seek(tick.parse()?);
                let c = tiller(g);
                let cost = prism_capture::benchmark(&d, 120, || studio.draw(g, c))?;
                println!(
                    "{tick}: {:?} -> {:?} fov {} | median, p95 ms {cost:?}",
                    c.eye, c.target, c.fov_y
                );
            }
            Ok(())
        }
        _ => Err(usage.into()),
    }
}
