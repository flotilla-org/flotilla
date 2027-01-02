use sha2::{Digest, Sha256};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread::Thread,
    time::Duration,
};
use wasmtime::{Config, component::Component};

/// How often a running copy lets the program's other work run, and is asked whether it has run too
/// long.
pub(crate) const TICK: Duration = Duration::from_millis(10);

/// Compiles components, and keeps what it compiled.
#[derive(Clone)]
pub struct Engine {
    pub(crate) wasmtime: wasmtime::Engine,
    pub(crate) ticker: Arc<Ticker>,
    compiled: PathBuf,
}
impl Engine {
    /// `folder` is this account's alone: what is in it is run as it is.
    pub fn new(folder: impl Into<PathBuf>) -> Result<Self, String> {
        let mut config = Config::new();
        config.wasm_component_model_async(true).epoch_interruption(true);
        let wasmtime = wasmtime::Engine::new(&config).map_err(|error| format!("{error:#}"))?;
        // Names wasmtime's exact version, and the settings and processor code is made for.
        let mut made_for = DefaultHasher::new();
        wasmtime.precompile_compatibility_hash().hash(&mut made_for);
        let compiled = folder.into().join(format!("wasmtime-{:016x}", made_for.finish()));
        let ticker = Ticker::start(&wasmtime).map_err(|error| format!("starting a thread: {error}"))?;
        Ok(Self { wasmtime, ticker, compiled })
    }
    /// The component in `file`'s bytes if they are built for `interface`: compiled here, or an
    /// earlier compilation of the same bytes. Compiling keeps the caller's thread busy.
    pub fn load(&self, file: &[u8], interface: &str) -> Result<Component, String> {
        rigging_part::check(file, interface)?;
        let path = self.compiled.join(format!("{:x}", Sha256::digest(file)));
        // SAFETY: only this crate writes there, whole files that wasmtime made.
        if let Ok(component) = unsafe { Component::deserialize_file(&self.wasmtime, &path) } {
            return Ok(component);
        }
        let component = Component::from_binary(&self.wasmtime, file).map_err(|error| format!("compiling the component: {error:#}"))?;
        let bytes = component.serialize().map_err(|error| format!("{error:#}"))?;
        // Renamed into place: another process may have the file mapped.
        let kept = || -> io::Result<()> {
            fs::create_dir_all(&self.compiled)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.compiled)?;
            file.write_all(&bytes)?;
            file.persist(&path)?;
            Ok(())
        };
        kept().map_err(|error| format!("keeping the compiled component in {}: {error}", self.compiled.display()))?;
        Ok(component)
    }
}

/// The thread that interrupts running copies each [`TICK`]. It sleeps while none runs.
pub(crate) struct Ticker {
    thread: Thread,
    state: Arc<Ticking>,
}
#[derive(Default)]
struct Ticking {
    /// A copy ran since the thread last looked.
    ran: AtomicBool,
    parked: AtomicBool,
}
impl Ticker {
    fn start(engine: &wasmtime::Engine) -> io::Result<Arc<Self>> {
        const REST: u32 = 100;
        let (engine, state) = (engine.weak(), Arc::<Ticking>::default());
        let ticking = state.clone();
        let thread = std::thread::Builder::new().name("part-ticker".into()).spawn(move || {
            let mut idle = 0;
            loop {
                if idle == REST {
                    ticking.parked.store(true, SeqCst);
                    while !ticking.ran.load(SeqCst) {
                        std::thread::park();
                    }
                    ticking.parked.store(false, SeqCst);
                }
                idle = if ticking.ran.swap(false, SeqCst) { 0 } else { idle + 1 };
                std::thread::sleep(TICK);
                let Some(engine) = engine.upgrade() else { return };
                engine.increment_epoch();
            }
        })?;
        Ok(Arc::new(Self { thread: thread.thread().clone(), state }))
    }
    /// A copy runs now.
    pub(crate) fn runs(&self) {
        self.state.ran.store(true, SeqCst);
        if self.state.parked.load(SeqCst) {
            self.thread.unpark();
        }
    }
}
impl Drop for Ticker {
    fn drop(&mut self) {
        // Wakes the thread to find the engine gone.
        self.runs();
    }
}
