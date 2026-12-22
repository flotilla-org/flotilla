//! What an engine enforces and reports of a machine's resources: the slice
//! and CPU weight the instance sets, each environment's limits, a kill for
//! memory, and whether environments may ask for more memory than the machine
//! has.
use super::*;

/// What the run knows of the instance and cannot read from its declaration.
/// What is not named is reported not checked.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceOptions {
    /// The slice the instance puts its environments in.
    pub slice: Option<String>,
    /// The CPU shares the instance gives each environment.
    pub cpu_shares: Option<u64>,
    /// A guest command that uses more memory than the environment has, and
    /// ends once something of it was killed for that.
    pub out_of_memory_probe: Option<ExecRequest>,
    /// Whether the instance is configured to overcommit its machine's memory.
    pub overcommit: Option<bool>,
}

pub(super) async fn resources(target: &Target<'_>, report: &mut Report, environment: &Environment, owned: &mut Owned) {
    let asked = &target.options.resources;
    let row = match target.client.inspect(target.provider, &environment.id).await {
        Ok(row) => row,
        Err(error) => return report.record("resources", Err(error.category())),
    };
    match &row.resources {
        None => report.not_applicable("resources", "the provider reports no resources"),
        Some(stated) => report.record("resources", as_set(asked, &row, stated)),
    }
    match &asked.out_of_memory_probe {
        None => report.not_applicable("out_of_memory", "not checked: the run names no probe that runs out of memory"),
        Some(probe) => report.record("out_of_memory", out_of_memory(target, probe, owned).await),
    }
    match asked.overcommit {
        _ if !target.caps.machine_memory => {
            report.not_applicable("machine_memory", "the provider's environments share no machine of the user's own")
        }
        None => report.not_applicable("machine_memory", "not checked: the run does not say whether the instance overcommits"),
        Some(overcommit) => report.record("machine_memory", machine_memory(target, overcommit, owned).await),
    }
}

fn as_set(asked: &ResourceOptions, row: &Environment, stated: &Resources) -> Result<()> {
    let limit = row.granted_size.as_ref().map(|size| size.memory_bytes);
    require(stated.memory_limit_bytes == limit, "the memory limit is not the granted size's")?;
    require(asked.slice.is_none() || stated.slice == asked.slice, "the environment is not in the instance's slice")?;
    require(asked.cpu_shares.is_none() || stated.cpu_shares == asked.cpu_shares, "the environment has not the instance's CPU shares")?;
    require(stated.out_of_memory != Some(true), "an environment that used no memory was killed for it")
}

async fn another(target: &Target<'_>, name: &str, size: Size, owned: &mut Owned) -> std::result::Result<Environment, ProvisionError> {
    let request = ProvisionRequest {
        label: owned.label(ProbeLabel::Auxiliary(name.into())),
        size,
        ..target.options.request.clone()
    };
    let made = target.client.provision(target.provider, &request).await;
    match &made {
        Ok(Provisioned::Created(row) | Provisioned::Existing(row)) => owned.insert(row.id.clone()),
        Err(ProvisionError { left: Left::Made { id, .. }, .. }) => owned.insert(id.clone()),
        Err(_) => {}
    }
    made.map(Provisioned::into_inner)
}

/// In an environment of its own, since the probe may end it.
async fn out_of_memory(target: &Target<'_>, probe: &ExecRequest, owned: &mut Owned) -> Result<()> {
    let (client, provider) = (target.client, target.provider);
    let environment =
        another(target, "out-of-memory", target.options.request.size.clone(), owned).await.map_err(|e| e.category())?;
    let killed = async {
        let mut stream = client.exec(provider, &environment.id, probe).await.map_err(SafeError::category)?;
        // Its output says nothing the engine does not.
        let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
        loop {
            let row = client.inspect(provider, &environment.id).await.map_err(SafeError::category)?;
            if row.resources.is_some_and(|resources| resources.out_of_memory == Some(true)) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let within = Duration::from_secs(target.options.timeouts.probe_seconds);
    let killed = tokio::time::timeout(within, killed).await.unwrap_or_else(|_| Err("the kill for memory is not reported".into()));
    client.destroy(provider, &environment.id).await.map_err(SafeError::category)?;
    killed
}

/// Beside the run's own environment, one of all the machine's memory fits
/// only where the instance overcommits.
async fn machine_memory(target: &Target<'_>, overcommit: bool, owned: &mut Owned) -> Result<()> {
    let quota = target.client.quota(target.provider).await.map_err(SafeError::category)?;
    let machine = quota.machine_memory.ok_or("the quota states no machine memory")?;
    require(!machine.whole, "the machine gives each environment the whole of itself")?;
    let size = Size { memory_bytes: machine.limit_bytes, ..target.options.request.size.clone() };
    match (another(target, "machine-memory", size, owned).await, overcommit) {
        (Ok(environment), true) => target.client.destroy(target.provider, &environment.id).await.map_err(SafeError::category),
        (Ok(_), false) => Err("an environment was made beyond the machine's memory".into()),
        (Err(e), false) if matches!(e.error, Error::Protocol(ProtocolError::QuotaExhausted { .. })) => Ok(()),
        (Err(e), _) => Err(e.category()),
    }
}
