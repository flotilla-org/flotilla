//! Providers that run from files: native libraries and WebAssembly components, each a provider
//! module with drydock-part's connecting code around it. The operator gives one folder, and a
//! provider's settings name a file in it.
mod loaded;
mod reach;
mod wasm;
use crate::module::{Result, refused};
use drydock_protocol::{ProviderConfiguration, Run};
use loaded::Form;
pub(crate) use loaded::Loaded;
use reach::Reach;
use rigging_part_wasm::Engine;
use sha2::{Digest, Sha256};
use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// The operator's folder of provider files, and drydock-host's own for what it makes of them.
#[derive(Clone, Debug)]
pub struct Folders {
    pub files: PathBuf,
    /// This account's alone: what is in it runs as it is.
    pub kept: PathBuf,
}
/// A provider file as it was read.
pub(crate) struct File {
    bytes: Vec<u8>,
    pub digest: [u8; 32],
}
#[derive(Default)]
pub(crate) struct Files {
    folders: Option<Folders>,
    engine: Mutex<Option<Engine>>,
}
impl Files {
    pub fn new(folders: Folders) -> Self {
        Self { folders: Some(folders), engine: Mutex::default() }
    }
    /// The file `run` names; none for a compiled-in provider.
    pub async fn read(&self, run: &Run) -> Result<Option<File>> {
        let (Run::Native { file } | Run::Wasm { file, .. }) = run else { return Ok(None) };
        let folders =
            self.folders.as_ref().ok_or_else(|| refused(format!("drydock-host was given no folder for provider files ({VARIABLE})")))?;
        let mut parts = Path::new(file).components();
        if !matches!((parts.next(), parts.next()), (Some(Component::Normal(name)), None) if name == file.as_str()) {
            return Err(refused(format!("{file:?} is not the name of a file in the folder for provider files")));
        }
        let path = folders.files.join(file);
        let bytes = tokio::fs::read(&path).await.map_err(|error| refused(format!("provider file {}: {error}", path.display())))?;
        Ok(Some(File { digest: Sha256::digest(&bytes).into(), bytes }))
    }
    /// Loads `file` and starts the provider `name` from it.
    pub async fn load(self: &Arc<Self>, name: &str, configuration: &ProviderConfiguration, file: File) -> Result<Loaded> {
        let (this, run, name_) = (self.clone(), configuration.run.clone(), name.to_owned());
        // Compiling a component takes seconds.
        let form = tokio::task::spawn_blocking(move || this.form(&name_, &run, &file.bytes)).await;
        let form = form.map_err(|_| refused("loading the provider file failed"))?;
        let named = |reason| match &configuration.run {
            Run::Native { file } | Run::Wasm { file, .. } => refused(format!("provider file {file}: {reason}")),
            Run::Compiled => refused(reason),
        };
        Loaded::start(name, configuration, form.map_err(named)?).await
    }
    fn form(&self, name: &str, run: &Run, file: &[u8]) -> std::result::Result<Form, String> {
        let kept = &self.folders.as_ref().ok_or("no folder")?.kept;
        match run {
            Run::Compiled => Err("a compiled-in provider has no file".into()),
            Run::Native { .. } => {
                let folder = kept.join("native");
                private(&folder)?;
                let library = rigging_part::native::Library::load(file, drydock_part::NATIVE_INTERFACE, &folder)?;
                Ok(Form::Native { library, reach: Reach::anywhere(name)? })
            }
            Run::Wasm { reach, limit_ms, .. } => {
                let engine = self.engine(&kept.join("wasm"))?;
                let component = engine.load(file, drydock_part::INTERFACE)?;
                let reach = Reach::limited(name, reach.clone())?;
                Ok(Form::Wasm { part: wasm::link(&engine, &component)?, reach, limit: std::time::Duration::from_millis(*limit_ms) })
            }
        }
    }
    fn engine(&self, folder: &Path) -> std::result::Result<Engine, String> {
        let mut engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(engine) = &*engine {
            return Ok(engine.clone());
        }
        private(folder)?;
        small_pages();
        Ok(engine.insert(Engine::new(folder)?).clone())
    }
}
/// The variable that names the operator's folder.
pub const VARIABLE: &str = "DRYDOCK_PROVIDER_FILES";

fn private(folder: &Path) -> std::result::Result<(), String> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder).map_err(|error| format!("making {}: {error}", folder.display()))
}
/// Each copy reserves address space and touches little of it. Where the system always gives huge
/// pages, a touch would take 2 MiB.
fn small_pages() {
    #[cfg(target_os = "linux")]
    // SAFETY: it changes how later mappings of this process are paged, and nothing else.
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}
