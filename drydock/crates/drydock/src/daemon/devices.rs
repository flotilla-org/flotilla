//! The devices environments are lent: what a request may ask of each, whether
//! that fits beside what others hold, and what vessels say of them.
//!
//! It is the same for every module: a device is a name on a machine, and what
//! holds it is read from the environments there, as their memory is
//! ([`memory`]). Its total is what the first vessel to hold it unlimited reads
//! there, kept for as long as drydockd runs.
use super::*;
use crate::launch::refused;
use memory::amount;

#[derive(Default)]
pub(super) struct Learned {
    /// By machine and name.
    devices: BTreeMap<(String, String), Reading>,
    /// Whether each vessel that has looked is limited, by instance and id.
    vessels: BTreeMap<(String, String), bool>,
}
#[derive(Clone, Copy, Default)]
struct Reading {
    memory_bytes: Option<u64>,
    limits: Option<bool>,
}

impl Daemon {
    /// Adds to `declaration` what vessels have read of its devices.
    pub(super) fn state_devices(&self, declaration: &mut ProviderDeclaration) {
        let root = self.root(&declaration.provider).to_owned();
        let learned = self.machines.devices.lock().unwrap();
        for device in &mut declaration.devices {
            let read = learned.devices.get(&(root.clone(), device.name.clone())).copied().unwrap_or_default();
            (device.memory_bytes, device.limits) = (read.memory_bytes, read.limits);
        }
    }
    /// `row` with what drydockd holds in memory of its vessel.
    pub(super) fn stated(&self, provider: &str, row: Environment) -> Environment {
        let disk = self.exposures.disk(provider, &row.id);
        Environment { disk, ..self.with_devices(provider, row) }
    }
    /// `row`, saying whether its vessel was limited when it looked.
    fn with_devices(&self, provider: &str, mut row: Environment) -> Environment {
        if !row.devices.is_empty() {
            let learned = self.machines.devices.lock().unwrap();
            let limited = learned.vessels.get(&(provider.to_owned(), row.id.clone())).copied().unwrap_or_default();
            row.devices.iter_mut().for_each(|device| device.limited = limited);
        }
        row
    }
    pub(super) fn forget_devices(&self, provider: &str, id: &str) {
        self.machines.devices.lock().unwrap().vessels.remove(&(provider.to_owned(), id.to_owned()));
    }
    /// `request` with the choices it leaves to the instance made, or why the
    /// instance does not allow what it asks for.
    pub(super) fn chosen(&self, provider: &str, request: &ProvisionRequest) -> Result<ProvisionRequest, Error> {
        let mut request = request.clone();
        let offer = self.declared(provider, &self.statuses());
        let over = |of: &str| refused(format!("{provider} does not let a request overcommit {of} that far"));
        request.overcommit = match (request.overcommit, offer.overcommit) {
            (Some(asked), allowed) if !allowed.is_some_and(|choice| choice.allows(asked)) => return Err(over("its machine's memory")),
            (asked, allowed) => asked.or(allowed.map(|choice| choice.default)),
        };
        let choices = offer.device_choices.unwrap_or_default();
        let mut named = BTreeSet::new();
        for device in &mut request.devices {
            let name = device.name.as_str();
            let Some(offered) = offer.devices.iter().find(|d| d.name == name) else {
                let others: Vec<_> = offer.devices.iter().map(|d| d.name.as_str()).collect();
                let others = if others.is_empty() { "none".into() } else { others.join(", ") };
                return Err(refused(format!("{provider} has no device {name} to lend; it lends {others}")));
            };
            if !named.insert(name.to_owned()) {
                return Err(refused(format!("the request names {name} twice")));
            }
            if device.memory_bytes == Some(0) {
                return Err(refused(format!("the request asks for none of {name}'s memory; leave the amount out for the whole device")));
            }
            if let Some(hold) = device.hold
                && !choices.hold.as_ref().is_some_and(|choice| choice.allows(hold))
            {
                return Err(refused(format!("{provider} does not let a request choose how its devices' memory is held: {hold:?}")));
            }
            if let Some(overcommit) = device.overcommit
                && !choices.overcommit.is_some_and(|choice| choice.allows(overcommit))
            {
                return Err(over("a device's memory"));
            }
            device.hold = device.hold.or(choices.hold.as_ref().map(|choice| choice.default));
            device.overcommit = device.overcommit.or(choices.overcommit.map(|choice| choice.default));
            let unset = |setting: &str| {
                refused(format!("{provider}'s configuration sets no devices.{setting}, which an amount of {name}'s memory needs"))
            };
            if device.memory_bytes.is_some() {
                let hold = device.hold.ok_or_else(|| unset("hold"))?;
                if hold != Hold::None && device.overcommit.is_none() {
                    return Err(unset("overcommit"));
                }
                if hold == Hold::Limit && offered.limits == Some(false) {
                    device.hold = Some(Hold::Count);
                }
            }
        }
        Ok(request)
    }
    /// Whether each device `request` names has room for it beside `holders`.
    pub(super) fn devices_fit(&self, provider: &str, request: &ProvisionRequest, holders: &[GivenDevice]) -> Result<(), ProtocolError> {
        let root = self.root(provider).to_owned();
        for device in request.devices.iter().filter(|device| device.hold != Some(Hold::None)) {
            let name = &device.name;
            let held: Vec<_> = holders.iter().filter(|held| held.name == *name).map(|held| held.memory_bytes).collect();
            let read = self.machines.devices.lock().unwrap().devices.get(&(root.clone(), name.clone())).copied().unwrap_or_default();
            let holding = if held.len() == 1 { "1 environment holds".to_owned() } else { format!("{} environments hold", held.len()) };
            let asks = device.memory_bytes.map_or_else(|| "the whole device".to_owned(), amount);
            let total = read.memory_bytes.map(|total| device.overcommit.unwrap_or_default().of(total));
            let taken = held.iter().try_fold(0u64, |sum, bytes| Some(sum.saturating_add((*bytes)?)));
            let full = |free: &str, taken: &str| ProtocolError::QuotaExhausted {
                reason: format!("{provider}'s {name} has {free} of memory free and this environment asks for {asks}: {holding} {taken}"),
            };
            match (device.memory_bytes, total, taken) {
                (_, _, None) => return Err(full("none", "all of it")),
                (None, _, _) if held.is_empty() => {}
                (Some(_), None, _) => {
                    let reason = format!(
                        "how much memory {provider}'s {name} has is not known yet: the first vessel given the whole device reads it, so until then ask for that, with no amount"
                    );
                    return Err(ProtocolError::Refused { reason });
                }
                (Some(asked), Some(total), Some(taken)) if asked <= total.saturating_sub(taken) => {}
                (_, Some(total), Some(taken)) => {
                    return Err(full(&amount(total.saturating_sub(taken)), &format!("{} of its {}", amount(taken), amount(total))));
                }
                (None, None, Some(taken)) => return Err(full("an unknown amount", &amount(taken))),
            }
        }
        Ok(())
    }
    /// A row for each device `provider` lends: what environments on its
    /// machine asked for, and the total once it is known.
    pub(super) async fn device_quota(&self, provider: &str) -> Vec<ResourceQuota> {
        let statuses = self.statuses();
        let devices = self.declared(provider, &statuses).devices;
        if devices.is_empty() {
            return vec![];
        }
        let own = Self::from_inner(self.inner.clone());
        let listed = own.on_machine(self.root(provider), provider, &statuses).await;
        let holders: Option<Vec<GivenDevice>> = listed
            .into_iter()
            .map(|(_, rows)| Some(rows.ok()?.into_iter().flat_map(|row| row.devices)))
            .collect::<Option<Vec<_>>>()
            .map(|rows| rows.into_iter().flatten().collect());
        let row = |device: OfferedDevice| {
            let held = holders.iter().flatten().filter(|held| held.name == device.name);
            let in_use =
                held.map(|held| held.memory_bytes.or(device.memory_bytes)).try_fold(0, |sum: u64, bytes| Some(sum.saturating_add(bytes?)));
            ResourceQuota {
                key: QuotaKey { region: None, class: Some(device.name), resource: ResourceKind::Gpu },
                unit: "By".into(),
                in_use: in_use.filter(|_| holders.is_some()).map(|bytes| bytes as f64),
                limit: device.memory_bytes.map(|bytes| bytes as f64),
            }
        };
        devices.into_iter().map(row).collect()
    }
    /// `row`, once its vessel has said what it sees of the devices it was
    /// given. It is asked once: one that can't say is taken as not limited, so
    /// that no later inspect waits for it again.
    pub(super) async fn seen(&self, provider: &str, row: Environment) -> Environment {
        let read = self.machines.devices.lock().unwrap().vessels.contains_key(&(provider.to_owned(), row.id.clone()));
        if row.devices.is_empty() || read || row.state != Observation::Running {
            return self.stated(provider, row);
        }
        match self.ask_devices(provider, &row).await {
            Ok(devices) => self.learn(provider, &row, &devices),
            Err(error) => {
                tracing::warn!(%provider, id = %row.id, %error, "a vessel did not say what it sees of its devices");
                self.learn(provider, &row, &[]);
            }
        }
        self.stated(provider, row)
    }
    async fn ask_devices(&self, provider: &str, row: &Environment) -> Result<Vec<drydock_agent::Device>, Error> {
        let own = Self::from_inner(self.inner.clone());
        let declared = own.declared(provider, &own.statuses()).capabilities.platforms;
        let platform = vessel_platform(None, row, &declared).ok_or_else(|| refused("the vessel's platform is unknown"))?;
        let build = own.agent_build(&platform).await?;
        let agent = own.agent(provider, row, &platform, &build, carried::CONNECT).await?;
        // The connection's own bound ends once it is made, and a card that has failed can hang
        // the driver's program, with the provision that waits for it.
        let read = tokio::time::timeout(carried::CONNECT, agent.devices()).await;
        read.map_err(|_| Error::Transport("the vessel's agent did not read its devices in time".into()))?.map_err(carried::agent_error)
    }
    /// What a vessel sees has none of the names it was given, so only a
    /// vessel with one device says which one it speaks of. The driver can
    /// state a limited vessel's limit as the total, so that is not learnt.
    fn learn(&self, provider: &str, row: &Environment, seen: &[drydock_agent::Device]) {
        let mut learned = self.machines.devices.lock().unwrap();
        let limited = !seen.is_empty() && seen.iter().all(|device| device.limited);
        learned.vessels.insert((provider.to_owned(), row.id.clone()), limited);
        if let ([given], [device]) = (&row.devices[..], seen) {
            let known = learned.devices.entry((self.root(provider).to_owned(), given.name.clone())).or_default();
            known.limits = Some(device.limits);
            if !device.limited {
                known.memory_bytes = device.memory_bytes;
            }
        }
    }
}
