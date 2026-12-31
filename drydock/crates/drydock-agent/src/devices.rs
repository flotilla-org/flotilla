//! The graphics cards a vessel sees: the memory of each, and whether the
//! vessel's own use of it is limited. It is the same in any Linux guest,
//! however the card got there.
//!
//! NVML is asked through `nvidia-smi`, which the driver ships beside the
//! library: the agent is linked statically, so that it runs in any image, and
//! a static program can't load the library itself.
use crate::{AgentError, ErrorKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One entry of the reply to `GET /devices`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    /// Its address on the machine's PCI bus, as the driver writes it.
    pub address: String,
    /// The memory programs can use: the total less what the driver reserves.
    /// In a limited vessel the driver may state the limit instead. Absent
    /// where the card has no memory of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    /// Whether the vessel's control group can limit its use of the card.
    pub limits: bool,
    /// Whether it does.
    pub limited: bool,
}

/// Where the vessel says these things.
pub(crate) struct System {
    pub(crate) nvidia_smi: PathBuf,
    /// The `dmem.max` of the vessel's own control group.
    pub(crate) limits: PathBuf,
}
impl Default for System {
    fn default() -> Self {
        Self { nvidia_smi: "nvidia-smi".into(), limits: own_group(Path::new("/sys/fs/cgroup")).join("dmem.max") }
    }
}
/// The agent's own control group, which is the root of what it sees in a
/// group namespace of its own.
fn own_group(root: &Path) -> PathBuf {
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let own = groups.lines().find_map(|line| line.strip_prefix("0::/")).unwrap_or_default();
    root.join(own)
}
impl System {
    pub(crate) async fn devices(&self) -> Result<Vec<Device>, AgentError> {
        const OP: &str = "devices.read";
        let program = self.nvidia_smi.to_string_lossy();
        let output = tokio::process::Command::new(&self.nvidia_smi)
            .args(["--query-gpu=pci.bus_id,memory.total,memory.reserved", "--format=csv,noheader,nounits"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| AgentError::new(OP, &program, error.kind().into(), error.to_string()))?;
        if !output.status.success() {
            // It prints its errors to stdout.
            let said = String::from_utf8_lossy(&output.stdout);
            return Err(AgentError::new(OP, &program, ErrorKind::Other, format!("{}: {}", output.status, said.trim())));
        }
        // A kernel without the controller has no such file, and limits nothing.
        let limits = tokio::fs::read_to_string(&self.limits).await.unwrap_or_default();
        let rows = String::from_utf8_lossy(&output.stdout);
        Ok(rows.lines().filter_map(|row| device(row, &limits)).collect())
    }
}
/// A card's row, and its line in `dmem.max`, whose region's name holds the
/// card's address, with the domain in four digits or eight.
fn device(row: &str, limits: &str) -> Option<Device> {
    let mut fields = row.split(',').map(str::trim);
    let address = fields.next().filter(|address| !address.is_empty())?.to_owned();
    let mut mebibytes = || fields.next()?.parse::<u64>().ok();
    let (total, reserved) = (mebibytes(), mebibytes());
    let short = address.strip_prefix("0000").unwrap_or(&address).to_ascii_lowercase();
    let limit = limits.lines().filter_map(|line| line.rsplit_once(' ')).find(|(region, _)| region.to_ascii_lowercase().contains(&short));
    Some(Device {
        address,
        memory_bytes: total.map(|total| total.saturating_sub(reserved.unwrap_or(0)) << 20),
        limits: limit.is_some(),
        limited: limit.is_some_and(|(_, limit)| limit != "max"),
    })
}
