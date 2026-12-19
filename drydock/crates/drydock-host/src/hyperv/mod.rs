//! Hyper-V translator: vessels as Linux VMs on this Windows host, each an
//! HCS compute system (`computecore.dll`) booting drydock's kernel directly
//! (`LinuxKernelDirect`), run by this account without elevation. Its drives,
//! saved state and record live in a directory of the instance's cache: a
//! read-only root, the differencing child of a VHDX base made once per image
//! digest; a writable drive and a data drive, children of empty ext4
//! templates made once per size. Windows has no usable mke2fs, so every ext4
//! filesystem is made by a builder VM: a short-lived compute system booting
//! the same kernel and initramfs as a vessel, which runs Linux's mke2fs on
//! an empty VHDX, filling it from the image's tar. The guest has no network adapter: drydockd
//! reaches the agent's vsock listener over a Hyper-V socket, and the guest's
//! only way out is the agent's capture, carried over that same socket.
//!
//! State comes from HCS: what each operation's completion says, and the
//! exit each compute system's callback reports. The only clocks are the
//! per-operation timeouts the settings name.
//!
//! Compute systems made through HCS do not appear in `Get-VM` or Hyper-V
//! Manager; `hcsdiag list` shows them.
// Built on every host, so their tests run where CI does; only Windows calls them.
#[cfg_attr(not(windows), allow(dead_code))]
mod document;
#[cfg_attr(not(windows), allow(dead_code))]
mod host;

#[cfg(windows)]
mod hcs;
#[cfg(windows)]
mod hvsock;
#[cfg(windows)]
mod provider;
#[cfg(windows)]
mod vhdx;
#[cfg(windows)]
pub use provider::HyperVModule;

use crate::{
    kit::{GIB, MIB},
    module::*,
    vm::{KernelSetting, PinnedFile},
};
use drydock_protocol::*;
use serde::Deserialize;
use std::path::PathBuf;

/// `cache`, `kernel` and `builder` have no default: they name this host's files.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Where bases, templates, VM drives, saved states and records live.
    pub cache: Option<PathBuf>,
    /// drydock's guest kernel as a bzImage, with its `.config` beside it.
    pub kernel: Option<KernelSetting>,
    /// The initramfs every VM boots from (`crates/drydock-init/builder`),
    /// by path and digest: it finds a guest's drives by LUN and hands over to
    /// the init, and in a short-lived builder VM it makes bases and empty
    /// drives with Linux's mke2fs, which it carries.
    pub builder: Option<PinnedFile>,
    /// How often drydockd lists VMs.
    pub poll_seconds: u64,
    /// The agent's vsock port in the guest, and so its Hyper-V service.
    pub vsock_port: u32,
    /// The size of each VM's writable drive, over the read-only root.
    pub writable_bytes: u64,
    /// The agent's open-file limit.
    pub nofile: u64,
    /// The most an image's layers, the tools image's included, may unpack to.
    pub unpacked_bytes: u64,
    /// How long creating and starting a compute system may take, restoring
    /// a saved state included.
    pub start_seconds: u64,
    /// How long one builder VM may take, from its creation to its exit.
    pub build_seconds: u64,
    /// How long saving a paused VM's state may take.
    pub save_seconds: u64,
    /// How long any other HCS operation may take: a pause, a resume, a
    /// terminate, reading properties or listing compute systems.
    pub operation_seconds: u64,
    /// How long connecting to the agent's Hyper-V socket may take in all.
    pub connect_seconds: u64,
    /// How long one connect attempt may take. A connect made before the
    /// guest's hv_sock driver is up never completes, so it is given up after
    /// this and made again, until `connect_seconds` have passed.
    pub connect_attempt_millis: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            cache: None,
            kernel: None,
            builder: None,
            poll_seconds: 5,
            vsock_port: 1024,
            writable_bytes: 4 * GIB,
            nofile: 1 << 20,
            unpacked_bytes: 64 * GIB,
            start_seconds: 120,
            build_seconds: 1800,
            save_seconds: 300,
            operation_seconds: 60,
            connect_seconds: 10,
            connect_attempt_millis: 500,
        }
    }
}

fn settings_error(reason: impl std::fmt::Display) -> ProtocolError {
    refused(format!(
        "invalid Hyper-V settings ({reason}); for example settings = {{ cache = 'D:\\drydock', kernel = {{ path = 'D:\\kernels\\bzImage', sha256 = \"…\" }}, builder = {{ path = 'D:\\kernels\\drydock-builder.cpio', sha256 = \"…\" }} }}"
    ))
}

impl Settings {
    /// An instance's settings: every key known, `cache`, `kernel` and `builder` given,
    /// paths absolute on this host, counts and timeouts positive.
    pub fn parse(settings: &serde_json::Value) -> Result<Self> {
        let parsed: Self = serde_json::from_value(settings.clone()).map_err(settings_error)?;
        let (Some(cache), Some(kernel), Some(builder)) = (&parsed.cache, &parsed.kernel, &parsed.builder) else {
            return Err(settings_error("cache, kernel and builder are required"));
        };
        if ![cache, &kernel.path, &builder.path].into_iter().all(|p| p.is_absolute()) {
            return Err(settings_error("cache, the kernel's path and the builder's must be absolute"));
        }
        let positive = [
            ("poll_seconds", parsed.poll_seconds),
            ("writable_bytes", parsed.writable_bytes),
            ("nofile", parsed.nofile),
            ("unpacked_bytes", parsed.unpacked_bytes),
            ("start_seconds", parsed.start_seconds),
            ("build_seconds", parsed.build_seconds),
            ("save_seconds", parsed.save_seconds),
            ("operation_seconds", parsed.operation_seconds),
            ("connect_seconds", parsed.connect_seconds),
            ("connect_attempt_millis", parsed.connect_attempt_millis),
        ];
        if let Some((key, _)) = positive.iter().find(|(_, value)| *value == 0) {
            return Err(settings_error(format!("{key} must be positive")));
        }
        if !parsed.writable_bytes.is_multiple_of(MIB) {
            return Err(settings_error("writable_bytes must be whole MiB"));
        }
        Ok(parsed)
    }
}

/// Connects with attempts of at most `attempt` each, made one after another
/// until one succeeds or `overall` has passed. Only an attempt that timed
/// out is made again: any other failure is the answer, and the caller's own
/// pacing decides whether to try later.
#[cfg_attr(not(windows), allow(dead_code))]
async fn connect_within<T, F: Future<Output = std::io::Result<T>>>(
    overall: std::time::Duration,
    attempt: std::time::Duration,
    mut connect: impl FnMut(std::time::Duration) -> F,
) -> std::io::Result<T> {
    let deadline = tokio::time::Instant::now() + overall;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match connect(attempt.min(remaining)).await {
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut && tokio::time::Instant::now() < deadline => {}
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> &'static str {
        if cfg!(windows) { "C:\\drydock" } else { "/srv/drydock" }
    }
    fn file_path() -> String {
        format!("{}{}drydock-builder.cpio", root(), std::path::MAIN_SEPARATOR)
    }
    fn minimal() -> serde_json::Value {
        let file = |name: &str| format!("{}{}{name}", root(), std::path::MAIN_SEPARATOR);
        json!({"cache": root(), "kernel": {"path": file("bzImage"), "sha256": "ab"}, "builder": {"path": file("drydock-builder.cpio"), "sha256": "cd"}})
    }

    // An instance needs its cache, kernel and builder, given as absolute paths, and
    // takes every other key's default; an unknown key, a relative path, a
    // zero count or timeout, or a writable drive of part of a MiB is
    // refused, naming the key and showing an example.
    #[test]
    fn settings_are_parsed_with_defaults_and_refused_when_wrong() {
        let parsed = Settings::parse(&minimal()).unwrap();
        assert_eq!(
            parsed,
            Settings { cache: parsed.cache.clone(), kernel: parsed.kernel.clone(), builder: parsed.builder.clone(), ..Settings::default() }
        );
        let with = |key: &str, value: serde_json::Value| {
            let mut settings = minimal();
            settings[key] = value;
            Settings::parse(&settings)
        };
        assert_eq!(with("save_seconds", json!(9)).unwrap().save_seconds, 9);
        let refused = |result: Result<Settings>, words: &str| {
            let reason = result.unwrap_err().to_string();
            assert!(reason.contains(words) && reason.contains("for example"), "{reason}");
        };
        refused(Settings::parse(&json!({"cache": root()})), "cache, kernel and builder are required");
        let mut no_builder = minimal();
        no_builder.as_object_mut().unwrap().remove("builder");
        refused(Settings::parse(&no_builder), "cache, kernel and builder are required");
        refused(with("builder", json!({"path": "drydock-builder.cpio", "sha256": "cd"})), "must be absolute");
        refused(with("builder", json!(file_path())), "builder");
        refused(with("mke2fs", json!("mke2fs")), "mke2fs");
        refused(with("build_seconds", json!(0)), "build_seconds must be positive");
        refused(with("vcpus", json!(2)), "vcpus");
        refused(with("cache", json!("relative")), "must be absolute");
        refused(with("writable_bytes", json!(MIB + 1)), "whole MiB");
    }

    // Reaching the agent: attempts that time out (as one made before the
    // guest's hv_sock is up does) are made again, each no longer than the
    // attempt limit, until one connects or the overall time is spent; any
    // other failure is answered at once, with no further attempt.
    #[tokio::test(start_paused = true)]
    async fn connects_are_retried_in_short_attempts_within_the_deadline() {
        use std::{io, time::Duration};
        let (overall, attempt) = (Duration::from_secs(10), Duration::from_millis(500));
        let timed_out = |given: Duration| async move {
            tokio::time::sleep(given).await;
            Err::<(), _>(io::Error::from(io::ErrorKind::TimedOut))
        };
        // The driver comes up after 1.8 s: four attempts time out, and the fifth,
        // made at 2 s, connects.
        let started = tokio::time::Instant::now();
        let mut given = vec![];
        let connected = connect_within(overall, attempt, |limit| {
            given.push(limit);
            let up = started.elapsed() >= Duration::from_millis(1800);
            async move { if up { Ok("connected") } else { timed_out(limit).await.map(|()| "") } }
        })
        .await;
        assert_eq!(connected.unwrap(), "connected");
        assert_eq!(given, [attempt; 5]);
        assert_eq!(started.elapsed(), Duration::from_secs(2));
        // Never up: attempts until the deadline, the last cut to what remains.
        let started = tokio::time::Instant::now();
        let mut given = vec![];
        let overall = Duration::from_millis(1200);
        let failed = connect_within(overall, attempt, |limit| {
            given.push(limit);
            timed_out(limit)
        })
        .await;
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(given, [attempt, attempt, Duration::from_millis(200)]);
        assert_eq!(started.elapsed(), overall);
        // Refused is an answer: one attempt, at once.
        let mut attempts = 0;
        let refused = connect_within(overall, attempt, |_| {
            attempts += 1;
            std::future::ready(Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionRefused)))
        })
        .await;
        assert_eq!((refused.unwrap_err().kind(), attempts), (io::ErrorKind::ConnectionRefused, 1));
    }
}
