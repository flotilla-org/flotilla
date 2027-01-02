//! The reference module on the upload route. Each vessel's `/opt/drydock` is a
//! directory here, and drydockd's commands run on it for real, save the agent's
//! start: that asks only for a whole file nobody is still writing. An upload
//! writes in place with its mode set first, and ends even when its caller has
//! gone, as a vendor's may.
use crate::drydockd::BUILD;
use drydock_host::module::{
    ByteStream, Content, Credentials, Exec, GuestFiles, Module, Network, Operations, Provider, ProvisionResult, Result,
};
use drydock_protocol::*;
use std::{
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Semaphore;

const FOLDER: &str = "/opt/drydock";

#[derive(Clone)]
pub struct Uploads {
    /// Each vessel's [`FOLDER`], by the vessel's id.
    vessels: Arc<tempfile::TempDir>,
    /// The inode each upload still writing has open.
    writing: Arc<Mutex<Vec<u64>>>,
    stalled: Arc<AtomicBool>,
    /// Has a permit once the first upload is half written.
    pub begun: Arc<Semaphore>,
    /// The first upload writes its other half once this has a permit.
    pub release: Arc<Semaphore>,
    /// Has a permit for each upload that has ended.
    pub ended: Arc<Semaphore>,
}
impl Default for Uploads {
    fn default() -> Self {
        let none = || Arc::new(Semaphore::new(0));
        Self {
            vessels: Arc::new(tempfile::tempdir().unwrap()),
            writing: Default::default(),
            stalled: Default::default(),
            begun: none(),
            release: none(),
            ended: none(),
        }
    }
}
impl Uploads {
    fn folder(&self, id: &str) -> PathBuf {
        let folder = self.vessels.path().join(id);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }
    /// What is in the vessel's [`FOLDER`].
    pub fn files(&self, id: &str) -> Vec<String> {
        std::fs::read_dir(self.folder(id)).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect()
    }
    /// `argument`, naming the vessel's files where they are here.
    fn here(&self, id: &str, argument: &str) -> String {
        argument.replace(FOLDER, self.folder(id).to_str().unwrap())
    }
}
struct Uploading {
    inner: Arc<dyn Provider>,
    uploads: Uploads,
}
#[async_trait::async_trait]
impl Module for Uploads {
    fn version(&self) -> &str {
        "test"
    }
    async fn configure(&self, name: &str, c: &ProviderConfiguration, http: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let inner = drydock_host::reference::ReferenceModule.configure(name, c, http).await?;
        Ok(Arc::new(Uploading { inner, uploads: self.clone() }))
    }
}
#[async_trait::async_trait]
impl GuestFiles for Uploading {
    async fn put(&self, id: &str, file: GuestFile, content: Content, _: &Credentials) -> Result<()> {
        let uploads = self.uploads.clone();
        let path = uploads.here(id, &file.path);
        let writer = tokio::spawn(async move {
            let mut open = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(file.mode).open(path).unwrap();
            let inode = open.metadata().unwrap().ino();
            uploads.writing.lock().unwrap().push(inode);
            let bytes = content.whole().await.unwrap();
            let (half, rest) = bytes.split_at(bytes.len() / 2);
            open.write_all(half).unwrap();
            if !uploads.stalled.swap(true, Ordering::SeqCst) {
                uploads.begun.add_permits(1);
                uploads.release.acquire().await.unwrap().forget();
            }
            open.write_all(rest).unwrap();
            drop(open);
            let mut writing = uploads.writing.lock().unwrap();
            let at = writing.iter().position(|open| *open == inode).unwrap();
            writing.remove(at);
            uploads.ended.add_permits(1);
        });
        writer.await.unwrap();
        Ok(())
    }
}
#[async_trait::async_trait]
impl Exec for Uploading {
    async fn exec(&self, id: &str, r: ExecRequest, _: &Credentials) -> Result<ByteStream> {
        let argv: Vec<_> = r.command.iter().map(|argument| self.uploads.here(id, argument)).collect();
        let failed = |exit_code, output: &str| {
            Err(ProtocolError::CommandFailed { reason: "guest command failed".into(), exit_code, output: Secret::new(output) })
        };
        let printed = if r.command[0] == drydock::launch::AGENT_EXECUTABLE {
            let Ok(agent) = std::fs::read(&argv[0]) else { return failed(127, "no such file or directory") };
            if self.uploads.writing.lock().unwrap().contains(&std::fs::metadata(&argv[0]).unwrap().ino()) {
                return failed(126, "text file busy");
            }
            if agent != BUILD {
                return failed(126, "exec format error");
            }
            vec![]
        } else {
            // Blocking, so that a paused clock does not run on meanwhile.
            let output = std::process::Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
            if !output.status.success() {
                return failed(output.status.code().unwrap_or(-1), &String::from_utf8_lossy(&output.stderr));
            }
            output.stdout
        };
        Ok(Box::new(tokio::io::join(std::io::Cursor::new(printed), tokio::io::sink())))
    }
}
#[async_trait::async_trait]
impl Provider for Uploading {
    fn operations(&self) -> Operations<'_> {
        Operations { exec: Some(self), files: Some(self), ..self.inner.operations() }
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { bootstrap: BootstrapRoute::Upload, ..self.inner.capabilities() }
    }
    fn ways_in(&self) -> Vec<WayIn> {
        self.inner.ways_in()
    }
    fn readiness(&self, c: &Credentials) -> Readiness {
        self.inner.readiness(c)
    }
    async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        self.inner.prepare(r, c).await
    }
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        self.inner.provision(r, c).await
    }
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        self.inner.list(c).await
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.inner.inspect(id, c).await
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.inner.destroy(id, c).await
    }
    async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
        self.inner.reach(id, c).await
    }
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        self.inner.relay(id, c).await
    }
}
