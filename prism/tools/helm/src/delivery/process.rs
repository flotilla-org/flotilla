//! Trusted single-run Mac comparison only. Control uses a private socket.
//! The picture itself stays in a Jackstay XPC arena.
use super::*;
use jackstay::native::macos::xpc::arena::{XpcArenaClient, XpcArenaServer};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;
type Lens = ([f32; 3], [f32; 3], f32);
type Demand = (u64, f32, Option<Lens>, Sample);
fn lens(c: Camera) -> Lens {
    (c.eye.into(), c.target.into(), c.fov_y)
}
fn camera((eye, target, fov_y): Lens) -> Camera {
    Camera {
        eye: eye.into(),
        target: target.into(),
        fov_y,
    }
}

fn send(s: &mut UnixStream, value: impl serde::Serialize) -> ResultOf<()> {
    let bytes = serde_json::to_vec(&value)?;
    s.write_all(&u16::try_from(bytes.len())?.to_be_bytes())?;
    s.write_all(&bytes)?;
    Ok(())
}
fn read<T: serde::de::DeserializeOwned>(s: &mut UnixStream) -> ResultOf<T> {
    let mut size = [0u8; 2];
    s.read_exact(&mut size)?;
    let mut bytes = vec![0; u16::from_be_bytes(size) as usize];
    s.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn serve() -> ResultOf<()> {
    let path = std::env::var("HELM_CONTROL")?;
    let name = std::env::var("HELM_SERVICE")?;
    let token = std::env::var("HELM_TOKEN")?;
    let owner = Arc::new(Mutex::new(arena()));
    let _server = XpcArenaServer::start_named(&name, Some(token), owner.clone())?;
    let mut publish = publisher(owner);
    let listener = UnixListener::bind(path)?;
    let (mut stream, _) = listener.accept()?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    send(&mut stream, std::process::id())?;
    while let Some((frame, seconds, fixed, sample)) = read::<Option<Demand>>(&mut stream)? {
        let Some((cursor, view)) = publish((frame, seconds, fixed.map(camera)), sample) else {
            return Ok(());
        };
        send(&mut stream, (cursor, lens(view)))?;
    }
    Ok(())
}

struct Source {
    stream: UnixStream,
    consumer: jackstay::acquisition::arena::ArenaConsumer,
    _session: XpcArenaClient,
    cursor: u64,
    pid: u32,
}

impl Source {
    fn connect(prefix: &str) -> ResultOf<Self> {
        let name = std::env::var(format!("{prefix}HELM_SERVICE"))?;
        let mut stream = UnixStream::connect(std::env::var(format!("{prefix}HELM_CONTROL"))?)?;
        stream.set_read_timeout(Some(Duration::from_secs(20)))?;
        let pid: u32 = read(&mut stream)?;
        if pid == std::process::id()
            || pid != std::env::var(format!("{prefix}HELM_EXPECT_PID"))?.parse::<u32>()?
        {
            return Err("wrong publisher process".into());
        }
        // SAFETY: process_trial.py creates and owns the unique launchd service
        // for this trial from a private copy of this binary. Never accept a
        // third-party service name here. The token grants access to one arena.
        let mut client = unsafe { XpcArenaClient::connect_named(&name) }?;
        client.authorize(&std::env::var(format!("{prefix}HELM_TOKEN"))?)?;
        let consumer = client.attach(6)?;
        eprintln!("publisher={pid} receiver={}", std::process::id());

        Ok(Self {
            stream,
            consumer,
            _session: client,
            cursor: 0,
            pid,
        })
    }

    fn render(&mut self, demand: Demand) -> ResultOf<Reply> {
        send(&mut self.stream, Some(demand))?;
        let (next, view): (u64, Lens) = read(&mut self.stream)?;
        let AcquireOutcome::Frame(lease) = self.consumer.acquire_latest(self.cursor)? else {
            return Err("remote lease unavailable".into());
        };
        if lease.descriptor().cursor != next {
            return Err("image and camera diverged".into());
        }
        self.cursor = next;
        Ok((demand.0, camera(view), lease, self.pid))
    }
}

pub(super) fn receive(
    input: mpsc::Receiver<Exposure>,
    output: mpsc::SyncSender<Reply>,
) -> ResultOf<()> {
    let mut source = Source::connect("")?;
    // The trial owns a finite, ordered set of independent services.
    // Each can be used once. Only the first can be warmed ahead of time.
    let mut successors = (1..)
        .map(|i| {
            if i == 1 {
                "NEXT_".into()
            } else {
                format!("NEXT{i}_")
            }
        })
        .take_while(|prefix| std::env::var_os(format!("{prefix}HELM_SERVICE")).is_some())
        .peekable();
    // The extra work is explicit and measured separately from the first
    // useful picture. Neither option consumes any future source sample.
    let mut prepared = None;
    if successors.peek().is_some() && std::env::var_os("HELM_PREPARE_NEXT").is_some() {
        let start = Instant::now();
        let mut next = Source::connect("NEXT_")?;
        if std::env::var("HELM_PREPARE_NEXT").as_deref() == Ok("draw") {
            drop(next.render((
                0,
                0.,
                None,
                Sample {
                    faders: [0.; 6],
                    pads: [0.; 15],
                },
            ))?);
        }
        eprintln!("standby_us={}", start.elapsed().as_micros());
        prepared = Some(next);
    }
    while let Ok(((frame, seconds, fixed), sample)) = input.recv() {
        let demand = (frame, seconds, fixed.map(lens), sample);
        let start = Instant::now();
        let reply = match source.render(demand) {
            Ok(reply) => reply,
            Err(error) if successors.peek().is_some() => {
                // A film exposure is a pure request. Retrying a command with
                // side effects would require separate idempotency semantics.
                let prefix = successors.next().unwrap();
                let old = source.pid;
                let failure_us = start.elapsed().as_micros();
                source = match prepared.take() {
                    Some(ready) => ready,
                    None => Source::connect(&prefix)?,
                };
                let attached_us = start.elapsed().as_micros();
                if source.pid == old {
                    return Err("successor reused failed publisher".into());
                }
                let reply = source.render(demand)?;
                let ready_us = start.elapsed().as_micros();
                eprintln!(
                    "replaced={old} successor={} frame={frame} failure_us={failure_us} attached_us={attached_us} ready_us={ready_us} reason={error}",
                    source.pid
                );
                reply
            }
            Err(error) => return Err(error),
        };
        if output.send(reply).is_err() {
            break;
        }
    }
    send(&mut source.stream, None::<Demand>)
}
