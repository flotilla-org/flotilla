//! What the Firecracker and Hyper-V modules keep and check the same way: a
//! cache whose `vms/<id>/` directories hold each VM's record, one lock per
//! VM or base, the guest's init configuration, and the checks a provision
//! request passes before anything is made.
use crate::{
    kit::{
        self, SizeLimits, Vendor,
        image_user::ImageUsers,
        vessels::{self, not_found},
    },
    module::{Result, refused},
};
use drydock_init::{Bind, Config};
use drydock_protocol::*;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::{HashMap, HashSet},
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
    /// The VMs this process is provisioning: from before their record is
    /// written until their VMM or compute system has been asked to start.
    provisioning: Mutex<HashSet<String>>,
}

/// Marks a VM as being provisioned by this process until dropped.
pub struct Provisioning<'a> {
    vms: &'a Vms,
    id: String,
}
impl Drop for Provisioning<'_> {
    fn drop(&mut self) {
        self.vms.provisioning.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
    }
}

impl Vms {
    pub fn new(vendor: Vendor, prefix: &'static str, cache: PathBuf) -> Self {
        Self { vendor, prefix, cache, holds: Mutex::new(HashMap::new()), provisioning: Mutex::new(HashSet::new()) }
    }
    /// Marks `id` as being provisioned by this process while the guard lives.
    pub fn provisioning(&self, id: &str) -> Provisioning<'_> {
        self.provisioning.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned());
        Provisioning { vms: self, id: id.to_owned() }
    }
    /// A VM's row as its module observed it, `vendor` being the module's
    /// words for the state. A VM this process is still provisioning has no
    /// VMM or compute system yet, which the module would read as gone: it is
    /// starting.
    pub fn observed(&self, id: &str, vendor: String, state: Observation) -> (String, Observation) {
        match state {
            Observation::Gone { .. } if self.provisioning.lock().unwrap_or_else(PoisonError::into_inner).contains(id) => {
                ("provisioning".to_owned(), kit::starting())
            }
            state => (vendor, state),
        }
    }
    /// The lock for one VM, base or template, held until the guard drops.
    /// Entries stay: one per key this process has changed.
    pub async fn hold(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.holds.lock().unwrap_or_else(PoisonError::into_inner).entry(key.to_owned()).or_default().clone();
        lock.lock_owned().await
    }
    fn image_user_path(&self, base: &str) -> PathBuf {
        self.cache.join("bases").join(format!("{base}.user.json"))
    }
    /// Keeps the user the image of base `base` declares beside the base, when
    /// it is not there yet, so that a VM's record states it without a read.
    pub async fn keep_image_user(&self, base: &str, users: &ImageUsers, r: &PrepareRequest, platform: &Platform) {
        if self.image_user(base).await.is_some() {
            return;
        }
        let Some(user) = users.read(&r.image_digest, platform, r.image_pull.as_ref()).await else { return };
        // As JSON, a file written in part does not read as another user.
        if let Err(error) = tokio::fs::write(self.image_user_path(base), serde_json::json!(user).to_string()).await {
            tracing::warn!(%base, %error, "cannot keep the user the image declares; it is not reported");
        }
    }
    /// The user the image of base `base` declares, when it is known.
    pub async fn image_user(&self, base: &str) -> Option<String> {
        serde_json::from_slice(&tokio::fs::read(self.image_user_path(base)).await.ok()?).ok()
    }
    pub fn dir(&self, id: &str) -> PathBuf {
        self.cache.join("vms").join(id)
    }
    /// An id is the prefix, `-` and 12 lowercase hex digits, never a path.
    pub fn valid_id(&self, id: &str) -> bool {
        vessels::valid_id(self.prefix, id)
    }
    pub fn environment_id(&self, holder: &str) -> String {
        vessels::environment_id(self.prefix, holder)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::image_user::testing;
    use hegel::generators as gs;

    // A base's image is read once: its user is kept beside the base, where a
    // later host finds it with the registry out of reach, and a file cut short
    // is read as no user, never another.
    #[tokio::test]
    async fn a_bases_image_user_is_kept_beside_it() {
        let cache = tempfile::tempdir().unwrap();
        std::fs::create_dir(cache.path().join("bases")).unwrap();
        let vms = Vms::new(Vendor("Test"), "t", cache.path().to_owned());
        let mut registry = testing::Content::default();
        let request = |image_digest| PrepareRequest {
            size: Size { cpus: 1.0, memory_bytes: 1 << 30, disk_bytes: None },
            platform: None,
            route: None,
            image_pull: None,
            image_digest,
            tools_digest: "tools".into(),
        };
        let r = request(registry.index(&[("amd64", serde_json::json!({"config": {"User": "crew"}}))]));
        let (online, offline) = (ImageUsers::new(Arc::new(registry)), ImageUsers::new(Arc::new(testing::Content::default())));
        vms.keep_image_user("base", &offline, &r, &platform()).await;
        assert_eq!(vms.image_user("base").await, None);
        for users in [&online, &offline] {
            vms.keep_image_user("base", users, &r, &platform()).await;
            assert_eq!(vms.image_user("base").await.as_deref(), Some("crew"));
        }
        std::fs::write(vms.image_user_path("base"), "\"cr").unwrap();
        assert_eq!(vms.image_user("base").await, None);
    }

    // A VM's row says gone only when this process is not provisioning it:
    // while it is, a gone row is starting, and every other row stands as
    // the module observed it. Another VM's provisioning changes nothing.
    #[hegel::test]
    fn a_vm_being_provisioned_is_starting_never_gone(tc: hegel::TestCase) {
        let cache = tempfile::tempdir().unwrap();
        let vms = Vms::new(Vendor("Test"), "t", cache.path().to_owned());
        let (id, other) = ("t-000000000001", "t-000000000002");
        let state = tc.draw(gs::sampled_from(vec![
            Observation::Gone { cause: None },
            Observation::Gone { cause: Some(GoneCause::GuestPoweredOff) },
            Observation::Running,
            kit::stopping(),
            Observation::Unknown { reason: UnknownReason::ProviderApiError },
        ]));
        let observed = |vms: &Vms| vms.observed(id, "vendor".into(), state.clone());
        let unchanged = ("vendor".to_owned(), state.clone());
        assert_eq!(observed(&vms), unchanged);
        let _another = vms.provisioning(other);
        let held = vms.provisioning(id);
        let expected = match state {
            Observation::Gone { .. } => ("provisioning".to_owned(), kit::starting()),
            _ => unchanged.clone(),
        };
        assert_eq!(observed(&vms), expected);
        drop(held);
        assert_eq!(observed(&vms), unchanged);
    }
}
