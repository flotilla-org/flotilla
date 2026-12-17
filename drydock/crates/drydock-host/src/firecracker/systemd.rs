//! The systemd user manager over D-Bus: one transient service unit per VM,
//! Firecracker its main process. Units belong to the user manager, so they
//! outlive drydockd. API: org.freedesktop.systemd1(5).
use crate::module::Result;
use drydock_protocol::*;
use std::collections::BTreeMap;
use zbus::{OwnedObjectPath, Variant as Value};

/// One row of `ListUnitsByPatterns`.
type UnitRow = (String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath);

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait Manager {
    fn start_transient_unit(
        &self,
        name: &str,
        mode: &str,
        properties: &[(&str, Value<'_>)],
        aux: &[(&str, &[(&str, Value<'_>)])],
    ) -> zbus::Result<OwnedObjectPath>;
    fn stop_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;
    fn reset_failed_unit(&self, name: &str) -> zbus::Result<()>;
    fn list_units_by_patterns(&self, states: &[&str], patterns: &[&str]) -> zbus::Result<Vec<UnitRow>>;
    #[zbus(property)]
    fn control_group(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn version(&self) -> zbus::Result<String>;
}

#[zbus::proxy(interface = "org.freedesktop.systemd1.Service", default_service = "org.freedesktop.systemd1")]
trait Service {
    #[zbus(property)]
    fn result(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn exec_main_code(&self) -> zbus::Result<i32>;
    #[zbus(property)]
    fn exec_main_status(&self) -> zbus::Result<i32>;
}

/// A unit as the manager states it.
#[derive(Clone, Debug)]
pub struct Unit {
    pub active: String,
    pub sub: String,
    path: OwnedObjectPath,
}

/// How a unit's main process ended, as the manager states it.
#[derive(Clone, Debug)]
pub struct Ended {
    /// `success`, `exit-code`, `signal`, `oom-kill`, …
    pub result: String,
    /// CLD_EXITED (1), CLD_KILLED (2) or CLD_DUMPED (3).
    pub code: i32,
    /// The exit status, or the signal.
    pub status: i32,
}
impl Ended {
    /// The words drydock reports beside the state.
    pub fn words(&self) -> String {
        match self.code {
            1 => format!("result {}, exit status {}", self.result, self.status),
            2 | 3 => format!("result {}, killed by signal {}", self.result, self.status),
            _ => format!("result {}", self.result),
        }
    }
}

fn failed(doing: &str, error: zbus::Error) -> ProtocolError {
    ProtocolError::Unavailable {
        reason: format!("the systemd user manager failed {doing}"),
        retry_after: None,
        provider_error: Some(error.to_string()),
    }
}

/// The user manager, on the session bus.
pub struct Systemd {
    connection: zbus::Connection,
}

impl Systemd {
    pub async fn connect() -> std::result::Result<Self, String> {
        let connection = zbus::Connection::session().await.map_err(|e| format!("no session bus to reach the systemd user manager: {e}"))?;
        Ok(Self { connection })
    }
    async fn manager(&self) -> Result<ManagerProxy<'_>> {
        ManagerProxy::new(&self.connection).await.map_err(|e| failed("to answer", e))
    }
    /// The manager's version and its own cgroup, which delegated controllers
    /// are read from.
    pub async fn identity(&self) -> Result<(String, String)> {
        let manager = self.manager().await?;
        let version = manager.version().await.map_err(|e| failed("to state its version", e))?;
        let cgroup = manager.control_group().await.map_err(|e| failed("to state its cgroup", e))?;
        Ok((version, cgroup))
    }
    /// Starts `name` running `argv`, held to `memory_max` bytes and
    /// `cpu_quota` microseconds of CPU a second. The unit stays loaded once
    /// its process exits, failed or not, so how it ended can be read.
    pub async fn start(&self, name: &str, description: &str, argv: &[String], memory_max: u64, cpu_quota: u64) -> Result<()> {
        let exec = vec![(argv[0].clone(), argv.to_vec(), false)];
        let properties: Vec<(&str, Value<'_>)> = vec![
            ("Description", Value::from(description)),
            ("ExecStart", Value::from(exec)),
            ("RemainAfterExit", Value::from(true)),
            ("MemoryMax", Value::from(memory_max)),
            // Guest memory is the VMM's: swapping it would hide the limit.
            ("MemorySwapMax", Value::from(0u64)),
            ("CPUQuotaPerSecUSec", Value::from(cpu_quota)),
        ];
        let manager = self.manager().await?;
        manager.start_transient_unit(name, "fail", &properties, &[]).await.map_err(|e| failed(&format!("to start {name}"), e))?;
        Ok(())
    }
    /// Every loaded unit matching `pattern`, by name.
    pub async fn units(&self, pattern: &str) -> Result<BTreeMap<String, Unit>> {
        let rows = self.manager().await?.list_units_by_patterns(&[], &[pattern]).await.map_err(|e| failed("to list units", e))?;
        Ok(rows.into_iter().map(|row| (row.0, Unit { active: row.3, sub: row.4, path: row.6 })).collect())
    }
    pub async fn ended(&self, unit: &Unit) -> Result<Ended> {
        let service =
            ServiceProxy::builder(&self.connection).path(unit.path.clone()).build().await.map_err(|e| failed("to answer for a unit", e))?;
        Ok(Ended {
            result: service.result().await.map_err(|e| failed("to state a unit's result", e))?,
            code: service.exec_main_code().await.map_err(|e| failed("to state a unit's exit", e))?,
            status: service.exec_main_status().await.map_err(|e| failed("to state a unit's exit", e))?,
        })
    }
    /// Stops the unit and forgets it, failed or not. An absent unit is stopped.
    pub async fn remove(&self, name: &str) -> Result<()> {
        let manager = self.manager().await?;
        match manager.stop_unit(name, "replace").await {
            Ok(_) => {}
            Err(zbus::Error::MethodError(error, _, _)) if error.as_str() == "org.freedesktop.systemd1.NoSuchUnit" => return Ok(()),
            Err(e) => return Err(failed(&format!("to stop {name}"), e)),
        }
        // The stop is a job: wait until the unit has left the running states.
        for _ in 0..300 {
            match self.units(name).await?.get(name) {
                None => return Ok(()),
                Some(unit) if unit.active == "failed" || unit.active == "inactive" => {
                    let _ = manager.reset_failed_unit(name).await;
                    return Ok(());
                }
                Some(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            }
        }
        Err(ProtocolError::unavailable(format!("{name} did not stop within 30 seconds"), None))
    }
}
