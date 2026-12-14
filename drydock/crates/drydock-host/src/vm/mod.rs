//! What drydock's VM modules share: the guest kernel they boot, checked
//! against drydock's kernel fragment, and the read-only ext4 base an OCI
//! image becomes, with drydock's init and agent in it ([`image`]). The
//! Firecracker module makes the filesystem with mke2fs on the host and boots
//! it as a raw drive; the Hyper-V module makes it with the same mke2fs call in
//! a builder VM and boots it as a VHDX.
pub mod image;
pub mod vms;

use crate::module::{Result, refused};
use drydock_init::kernel;
use drydock_protocol::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The guest kernel, as a VM module's settings name it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelSetting {
    /// The kernel image, with its `.config` at the same path plus `.config`.
    pub path: PathBuf,
    /// Its SHA-256, hex.
    pub sha256: String,
}

/// A file a module's settings name by path and SHA-256 digest.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedFile {
    pub path: PathBuf,
    /// Its SHA-256, hex.
    pub sha256: String,
}

/// Refuses `path` unless its SHA-256 is `expected` (hex, `sha256:` allowed),
/// naming both; answers the digest.
pub async fn check_digest(path: &Path, expected: &str) -> Result<String> {
    let file = path.to_owned();
    let digest = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        let mut file = std::fs::File::open(&file)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                return Ok(format!("{:x}", hasher.finalize()));
            }
            hasher.update(&buffer[..read]);
        }
    })
    .await
    .map_err(|e| refused(format!("hashing {} stopped: {e}", path.display())))?
    .map_err(|e| refused(format!("cannot read {}: {e}", path.display())))?;
    let expected = expected.trim_start_matches("sha256:").to_ascii_lowercase();
    if digest != expected {
        return Err(refused(format!("{} has digest sha256:{digest}, not the sha256:{expected} its settings name", path.display())));
    }
    Ok(digest)
}

/// The kernel the settings name: its digest checked, its `.config` holding
/// every option drydock requires built in. Its identity is its release and
/// digest.
pub async fn check_kernel(setting: &KernelSetting) -> Result<String> {
    let config_path = PathBuf::from(format!("{}.config", setting.path.display()));
    let config = tokio::fs::read_to_string(&config_path)
        .await
        .map_err(|e| refused(format!("cannot read the kernel's configuration {}: {e}", config_path.display())))?;
    let missing = kernel::missing(&config);
    if !missing.is_empty() {
        return Err(refused(format!(
            "the kernel configuration {} does not build in {}, which drydock's guest needs (crates/drydock-init/kernel/drydock.config)",
            config_path.display(),
            missing.join(", ")
        )));
    }
    let digest = check_digest(&setting.path, &setting.sha256).await?;
    let release = kernel::release(&config).unwrap_or("unknown release");
    Ok(format!("{release} sha256:{digest}"))
}

/// What building a base needs from its module.
pub struct BaseBuild<'a> {
    pub http: Arc<dyn rigging_http_client::HttpClient>,
    /// The module's name for itself, in refusals.
    pub vendor: &'a str,
    /// The most the image's layers, the tools image's included, may unpack to.
    pub unpacked_bytes: u64,
    /// An empty directory for the layers and the flattened tar.
    pub work: &'a Path,
}

/// A base's content as one tar, and the filesystem that holds it.
pub struct Flat {
    /// In the build's work directory.
    pub tar: PathBuf,
    /// The filesystem's size, in whole MiB.
    pub bytes: u64,
    pub inodes: u64,
}

/// The image and the tools image pulled by digest, their layers applied into
/// one tar, and that made into an ext4 filesystem at `out` with `mke2fs` on
/// this host, sized to hold it.
pub async fn build_base(build: BaseBuild<'_>, mke2fs: &Path, r: &PrepareRequest, platform: &Platform, out: &Path) -> Result<()> {
    let flat = flatten_base(build, r, platform).await?;
    image::mke2fs(mke2fs, out, flat.bytes, Some((&flat.tar, flat.inodes))).await
}

/// The image and the tools image pulled by digest and their layers applied
/// into one tar, with the size of the filesystem to make from it. Refused
/// when the tools image carries no init or agent.
pub async fn flatten_base(build: BaseBuild<'_>, r: &PrepareRequest, platform: &Platform) -> Result<Flat> {
    let mut budget = build.unpacked_bytes;
    let mut layers =
        image::pull(build.http.clone(), &r.image_digest, r.image_pull.clone(), platform, build.work, "base", &mut budget).await?;
    layers.extend(image::pull(build.http.clone(), &r.tools_digest, None, platform, build.work, "tools", &mut budget).await?);
    let tar = build.work.join("flat.tar");
    let flat = tar.clone();
    let flattened = tokio::task::spawn_blocking(move || -> std::result::Result<image::Flattened, String> {
        let out = std::fs::File::create(&flat).map_err(|e| e.to_string())?;
        image::flatten(&layers, &image::base_directories(), out)
    })
    .await
    .map_err(|e| ProtocolError::Internal { reason: "flattening stopped".into(), provider_error: e.to_string() })?
    .map_err(|reason| refused(format!("{} cannot be made a {} base: {reason}", r.image_digest, build.vendor)))?;
    for tool in [drydock_init::INIT_PATH, drydock_init::AGENT_PATH] {
        if !flattened.files.contains(tool) {
            return Err(refused(format!(
                "the tools image {} carries no {tool}; use a tools image built from this drydock revision",
                r.tools_digest
            )));
        }
    }
    let (bytes, inodes) = image::base_size(&flattened);
    Ok(Flat { tar, bytes, inodes })
}
