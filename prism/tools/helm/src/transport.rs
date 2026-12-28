//! Only the trusted motion generator moves. Panel geometry, materials,
//! manual input, occurrence lifetime and camera timing remain in the host.
use super::{signal, Sample};
use std::{
    io,
    process::{Command, Stdio},
    sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};
mod check;
mod wire;
use wire::{Block, Key, COUNT};

pub(crate) fn dispatch() -> io::Result<bool> {
    match std::env::args_os()
        .nth(1)
        .as_deref()
        .and_then(|v| v.to_str())
    {
        Some("--pose-worker") => wire::serve(io::stdin().lock(), io::stdout().lock())?,
        Some("--pose-check") => check::run()?,
        _ => return Ok(false),
    }
    Ok(true)
}

struct Peer {
    request: SyncSender<Key>,
    reply: Receiver<Block>,
    retire: SyncSender<()>,
    pending: Option<Instant>,
    cache: [Option<Block>; 2],
    failed: bool,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.retire.try_send(());
    }
}

impl Peer {
    fn launch(mut command: Command) -> io::Result<Self> {
        let (request, jobs) = sync_channel(1);
        let (responses, reply) = sync_channel(1);
        let (retire, stopped) = sync_channel(1);
        let done = retire.clone();
        // Reaping runs independently of both presentation and a potentially
        // blocked pipe read. A closed reader or a withdrawn grant ends the child.
        thread::Builder::new()
            .name("Helm pose owner".into())
            .spawn(move || {
                let mut child = match command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
                    Ok(child) => child,
                    Err(e) => {
                        eprintln!("Unable to start pose producer: {e}");
                        return;
                    }
                };
                let mut input = child.stdin.take().unwrap();
                let mut output = child.stdout.take().unwrap();
                let pump = thread::Builder::new()
                    .name("Helm pose I/O".into())
                    .spawn(move || {
                        while let Ok(key) = jobs.recv() {
                            let Ok(block) = wire::exchange(key, &mut input, &mut output) else {
                                break;
                            };
                            if responses.send(block).is_err() {
                                break;
                            }
                        }
                        let _ = done.try_send(());
                    });
                if pump.is_ok() {
                    let _ = stopped.recv();
                }
                let _ = child.kill();
                let _ = child.wait();
            })?;
        Ok(Self {
            request,
            reply,
            retire,
            pending: None,
            cache: [None, None],
            failed: false,
        })
    }

    fn accept(&mut self, block: Block) {
        self.pending = None;
        self.cache[1] = self.cache[0].take();
        self.cache[0] = Some(block);
    }

    fn disconnect(&mut self) {
        self.failed = true;
        let _ = self.retire.try_send(());
    }

    fn poll(&mut self, key: Key) {
        if self.failed {
            return;
        }
        if let Some(start) = self.pending {
            match self.reply.try_recv() {
                Ok(block) => self.accept(block),
                Err(TryRecvError::Empty) if start.elapsed() < Duration::from_secs(2) => return,
                Err(_) => {
                    self.disconnect();
                    return;
                }
            }
        }
        if self.cache.iter().flatten().any(|b| b.key == key) {
            return;
        }
        if self.request.try_send(key).is_err() {
            self.failed = true;
        } else {
            self.pending = Some(Instant::now());
        }
    }
}

pub(crate) struct Poses(Option<Box<Peer>>);

impl Poses {
    pub(crate) fn new() -> io::Result<Self> {
        match std::env::var("HELM_POSE") {
            Err(std::env::VarError::NotPresent) => Ok(Self(None)),
            Ok(s) if s == "local" => Ok(Self(None)),
            Ok(s) if s == "process" => Self::process(),
            _ => Err(io::Error::other("expected HELM_POSE=local or process")),
        }
    }

    fn process() -> io::Result<Self> {
        Self::from_worker(std::env::current_exe()?)
    }

    pub(crate) fn from_worker(path: std::path::PathBuf) -> io::Result<Self> {
        let mut cmd = Command::new(path);
        cmd.arg("--pose-worker");
        Peer::launch(cmd).map(|peer| Self(Some(Box::new(peer))))
    }

    pub(crate) fn prefetch(&mut self, epoch: u64, tick: u64) {
        if let Some(peer) = &mut self.0 {
            peer.poll(Key::at(epoch, tick));
        }
    }

    pub(crate) fn sample(&mut self, epoch: u64, tick: u64) -> Option<Sample> {
        let Some(peer) = &mut self.0 else {
            return Some(signal(tick));
        };
        let key = Key::at(epoch, tick);
        peer.poll(key);
        if peer.failed {
            return None;
        }
        let offset = (tick - key.tick) as usize;
        let sample = peer.cache.iter().flatten().find(|b| b.key == key)?.joints[offset];
        if offset >= COUNT / 2 {
            if let Some(next) = key.tick.checked_add(COUNT as u64) {
                peer.poll(Key { epoch, tick: next });
            }
        }
        Some(sample)
    }

    pub(crate) fn failed(&self) -> bool {
        self.0.as_ref().is_some_and(|p| p.failed)
    }
}

/// Offline exporters and verification only. A window must use sample().
pub(crate) fn wait_for_export(source: &mut Poses, epoch: u64, tick: u64) -> io::Result<Sample> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(pose) = source.sample(epoch, tick) {
            return Ok(pose);
        }
        let peer = source.0.as_mut().unwrap();
        if peer.failed {
            return Err(io::Error::other("pose producer absent"));
        }
        // A prefetched reply may still belong to the epoch before a seek.
        // Let sample select by key again after consuming that reply.
        match peer
            .reply
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(block) => peer.accept(block),
            Err(reason) => {
                peer.disconnect();
                return Err(io::Error::other(reason));
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_child_cannot_hold_the_next_deadline() {
        let mut asleep = Command::new("/bin/sleep");
        asleep.arg("30");
        let mut link = Poses(Some(Box::new(Peer::launch(asleep).unwrap())));
        assert!(link.sample(1, 114).is_none());
        assert!(!link.failed());
        // Move the watchdog clock forward without sleeping the test.
        link.0.as_mut().unwrap().pending = Some(Instant::now() - Duration::from_secs(3));
        assert!(link.sample(2, 114).is_none());
        assert!(link.failed());
    }
}
