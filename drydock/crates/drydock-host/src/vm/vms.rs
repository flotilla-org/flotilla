//! What the Firecracker and Hyper-V modules keep and check the same way: a
//! cache whose `vms/<id>/` directories hold each VM's record, one lock per
//! VM or base, the guest's init configuration, and the checks a provision
//! request passes before anything is made.
use crate::{
    kit::{
        SizeLimits, Vendor,
        vessels::{self, not_found},
    },
    module::{Result, refused},
};
use drydock_init::{Bind, Config};
use drydock_protocol::*;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

const RECORD: &str = "record.json";
/// Capabilities the agent's bounding set leaves out: rebooting is the init's,
/// and the guest kernel loads no modules.
const CAP_SYS_MODULE: u32 = 16;
const CAP_SYS_BOOT: u32 = 22;
const AGENT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The platform every drydock VM guest runs.
pub fn platform() -> Platform {
    Platform::new("linux", "amd64")
}

/// The init's configuration for the VM `id`: the agent on `vsock_port`,
/// the writable drive `upper` and the data drive `data` (with `/home` and
/// `/workspace` on it), and the agent's limits.
pub fn guest_config(id: &str, vsock_port: u32, nofile: u64, upper: &str, data: &str) -> Config {
    Config {
        hostname: id.to_owned(),
        vsock_port,
        upper: upper.into(),
        data: data.into(),
        binds: vec![
            Bind { source: "home".into(), target: "/home".into() },
            Bind { source: "workspace".into(), target: "/workspace".into() },
        ],
        path: AGENT_PATH.into(),
        nofile,
        capabilities: !((1 << CAP_SYS_MODULE) | (1 << CAP_SYS_BOOT)),
    }
}

/// One instance's VMs in its cache.
pub struct Vms {
    pub vendor: Vendor,
    /// The start of every VM id: `fc`, `hv`.
    prefix: &'static str,
    pub cache: PathBuf,
    /// One lock per VM id and per base or template: a label is made once, a
    /// VM's changes never interleave, a base is built once, and one VM's slow
    /// stop holds up no other. Reads take none.
    holds: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Vms {
    pub fn new(vendor: Vendor, prefix: &'static str, cache: PathBuf) -> Self {
        Self { vendor, prefix, cache, holds: Mutex::new(HashMap::new()) }
    }
    /// The lock for one VM, base or template, held until the guard drops.
    /// Entries stay: one per key this process has changed.
    pub async fn hold(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.holds.lock().unwrap_or_else(PoisonError::into_inner).entry(key.to_owned()).or_default().clone();
        lock.lock_owned().await
    }
    pub fn dir(&self, id: &str) -> PathBuf {
        self.cache.join("vms").join(id)
    }
    /// An id is the prefix, `-` and 12 lowercase hex digits, never a path.
    pub fn valid_id(&self, id: &str) -> bool {
        vessels::valid_id(self.prefix, id)
    }
    pub fn environment_id(&self, label: &str) -> String {
        vessels::environment_id(self.prefix, label)
    }
    /// The record kept in the VM's directory; not found when it has none.
    pub async fn record<R: DeserializeOwned>(&self, id: &str) -> Result<R> {
        match tokio::fs::read(self.dir(id).join(RECORD)).await {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| ProtocolError::Internal {
                reason: format!("the record of {id} cannot be read"),
                provider_error: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(not_found()),
            Err(e) => Err(self.vendor.io_failure(format!("reading the record of {id}"))(e)),
        }
    }
    /// Writes `record` into `dir` whole, staged and renamed: a directory
    /// with a record is a VM.
    pub async fn write_record(&self, dir: &Path, record: &impl Serialize) -> Result<()> {
        let (path, staged) = (dir.join(RECORD), dir.join(format!("{RECORD}.new")));
        let failed = || self.vendor.io_failure("writing the record");
        tokio::fs::write(&staged, serde_json::to_vec(record).expect("record serializes")).await.map_err(failed())?;
        tokio::fs::rename(&staged, path).await.map_err(failed())
    }
    /// The VMs found again after a restart: each directory with a readable
    /// record. One whose record cannot be read is moved to `quarantine`.
    pub async fn placed<R: DeserializeOwned>(&self) -> Vec<String> {
        let Ok(mut entries) = tokio::fs::read_dir(self.cache.join("vms")).await else { return Vec::new() };
        let mut placed = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if self.valid_id(&name) && self.record::<R>(&name).await.is_ok() {
                placed.push(name);
                continue;
            }
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
            let to = self.cache.join("quarantine").join(format!("{name}-{stamp}"));
            let vendor = self.vendor;
            match tokio::fs::rename(entry.path(), &to).await {
                Ok(()) => {
                    tracing::warn!(from = %entry.path().display(), to = %to.display(), "quarantined a {vendor} VM directory drydock cannot place")
                }
                Err(error) => tracing::warn!(path = %entry.path().display(), %error, "cannot quarantine a {vendor} VM directory"),
            }
        }
        placed
    }
    /// Every VM with a readable record, by id. One being made or removed, or
    /// unreadable until the next restart quarantines it, is passed over.
    pub async fn listed<R: DeserializeOwned>(&self) -> Result<Vec<(String, R)>> {
        let failed = || self.vendor.io_failure("listing VMs");
        let mut entries = tokio::fs::read_dir(self.cache.join("vms")).await.map_err(failed())?;
        let mut found = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(failed())? {
            let id = entry.file_name().to_string_lossy().into_owned();
            if self.valid_id(&id)
                && let Ok(record) = self.record(&id).await
            {
                found.push((id, record));
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }
    /// A relay through `provider` to a VM that has a record.
    pub fn reach(&self, provider: &str, id: &str) -> Result<Reach> {
        if !self.valid_id(id) || !self.dir(id).join(RECORD).exists() {
            return Err(not_found());
        }
        Ok(Reach::relay(provider, id))
    }
    /// What a provision request must be before anything is made: prepared
    /// on `provider` as `base`, deny-all with no destinations (the guest has
    /// no `device`, so its egress leaves through the agent), no mounts, and
    /// a size within `limits`. Answers the data drive's size.
    pub fn preflight(&self, provider: &str, r: &ProvisionRequest, base: &Path, limits: &SizeLimits, device: &str) -> Result<u64> {
        let vendor = self.vendor;
        if r.prepared.provider != provider || r.prepared.platform != platform() || !base.is_file() {
            return Err(refused(format!("unknown prepared form: prepare it on this {vendor} instance first")));
        }
        match &r.egress {
            EgressRequest::DenyAll { direct } if direct.is_empty() => {}
            EgressRequest::DenyAll { .. } => {
                return Err(refused(format!(
                    "a {vendor} vessel has no {device}, so it reaches no destination directly; ask for none and capture egress through the agent"
                )));
            }
            EgressRequest::Open => {
                return Err(refused(format!(
                    "a {vendor} vessel has no {device}, so its egress cannot be open; ask for deny-all and capture egress through the agent"
                )));
            }
        }
        if !r.mounts.is_empty() {
            return Err(refused(format!("the {vendor} module mounts no storage")));
        }
        limits.check(vendor, &r.size)?;
        Ok(limits.disk(&r.size))
    }
}

/// Refuses a kernel that is not, or no longer, the one configure checked
/// (`identity`), which every row reports: a VM boots and restores under
/// that one only.
pub async fn kernel_unchanged(setting: &super::KernelSetting, identity: &str) -> Result<()> {
    if super::check_kernel(setting).await? != identity {
        return Err(refused(format!(
            "the kernel {} or the configuration beside it changed since this instance was configured",
            setting.path.display()
        )));
    }
    Ok(())
}
