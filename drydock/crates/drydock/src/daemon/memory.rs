//! The memory of the user's own machines, which drydockd never hands out
//! twice.
//!
//! A machine is what a chain of configured parents ends at: an `ssh_host`
//! and the engines on it are one, and an engine without a parent is its own.
//! What is taken is read from the machine at each provision, since drydockd
//! keeps no store: every environment drydock made there, by any instance and
//! for any caller, holds its granted memory until it is destroyed. A
//! provision under way holds its own until its environment can be listed.
use super::*;
use can_take::{MEMORY, Refusal, Weighing};

#[derive(Default)]
pub(super) struct Machines {
    /// Held while a machine's environments are read and a provision's memory
    /// is set aside, so two provisions never both take the last of it.
    turns: std::sync::Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    held: Arc<std::sync::Mutex<Held>>,
    /// What vessels said of the devices they were given.
    pub(super) devices: std::sync::Mutex<devices::Learned>,
}
#[derive(Default)]
struct Held {
    next: u64,
    provisions: BTreeMap<u64, Provisioning>,
}
/// A provision under way: whose environment it makes, and what is set aside.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Name {
    provider: String,
    holder: String,
}
#[derive(Clone)]
pub(super) struct Provisioning {
    machine: String,
    name: Name,
    bytes: u64,
    devices: Vec<DeviceRequest>,
}
impl Provisioning {
    fn holds(&self) -> Vec<GivenDevice> {
        asked_devices(&self.devices)
    }
}
/// What environments asking for `devices` hold of them.
fn asked_devices(devices: &[DeviceRequest]) -> Vec<GivenDevice> {
    let given = |d: &DeviceRequest| GivenDevice { name: d.name.clone(), memory_bytes: d.memory_bytes, limited: false };
    devices.iter().map(given).collect()
}
/// What is set aside for a provision, until this is dropped.
pub(super) struct Reserved {
    id: u64,
    held: Arc<std::sync::Mutex<Held>>,
}
impl Drop for Reserved {
    fn drop(&mut self) {
        self.held.lock().unwrap().provisions.remove(&self.id);
    }
}
impl Machines {
    fn turn(&self, machine: &str) -> Arc<Mutex<()>> {
        self.turns.lock().unwrap().entry(machine.to_owned()).or_default().clone()
    }
    fn under_way(&self, machine: &str) -> BTreeMap<Name, Provisioning> {
        let held = self.held.lock().unwrap();
        held.provisions.values().filter(|p| p.machine == machine).map(|p| (p.name.clone(), p.clone())).collect()
    }
    fn reserve(&self, provision: Provisioning) -> Reserved {
        let mut held = self.held.lock().unwrap();
        held.next += 1;
        let id = held.next;
        held.provisions.insert(id, provision);
        Reserved { id, held: self.held.clone() }
    }
}

/// Bytes as a person sizes memory, exact when they are not whole GiB.
pub(super) fn amount(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    if bytes.is_multiple_of(GIB) { format!("{} GiB", bytes / GIB) } else { format!("{:.2} GiB ({bytes} bytes)", bytes as f64 / GIB as f64) }
}

impl Daemon {
    /// The instances from `provider` up to its machine, itself first.
    fn ancestry<'a>(&'a self, provider: &'a str) -> Vec<&'a str> {
        let parent = |name: &&'a str| self.config.providers.get(*name)?.parent.as_ref().map(|parent| parent.instance.as_str());
        std::iter::successors(Some(provider), parent).collect()
    }
    /// The instance nearest the machine whose quota states its memory.
    fn machine_of<'a>(&'a self, provider: &'a str, statuses: &[crate::HostStatus]) -> Option<&'a str> {
        self.ancestry(provider).into_iter().rfind(|name| self.declared(name, statuses).capabilities.machine_memory)
    }
    /// `row`, saying so where its machine's journal says systemd-oomd killed
    /// it: no engine knows of that. The journal is read by the instance
    /// nearest the machine, as drydockd whoever asks.
    pub(super) async fn killed(&self, provider: &str, mut row: Environment) -> Environment {
        let (Some(resources), Some(at)) = (&mut row.resources, &row.timestamp) else { return row };
        let Some(unit) = resources.killed_unit.clone() else { return row };
        let statuses = self.statuses();
        let Some(reader) = self.ancestry(provider).into_iter().rfind(|name| self.declared(name, &statuses).ports.journal) else {
            return row;
        };
        let ended = EndedUnit { unit, at: at.clone() };
        let own = Self::from_inner(self.inner.clone());
        let read = async { own.runtime(reader)?.oomd_kill(reader, &ended).await };
        match read.await {
            Ok(said) => resources.oomd_kill = said,
            Err(error) => tracing::warn!(%provider, %reader, unit = %ended.unit, %error, "why a unit was killed could not be read"),
        }
        row
    }
    /// The memory of the machine `provider`'s environments run on, read from
    /// the instance nearest it.
    async fn machine_memory(&self, provider: &str) -> Result<MachineMemory, Error> {
        let quota = self.runtime(provider)?.quota(provider).await?;
        quota
            .machine_memory
            .ok_or_else(|| Error::Protocol(ProtocolError::unavailable(format!("{provider} did not state its machine's memory"), None)))
    }
    /// An instance's own figures, with the limit of the machine under it.
    pub(super) async fn machine_quota(&self, provider: &str) -> Result<Quota, Error> {
        let mut quota = self.runtime(provider)?.quota(provider).await?;
        let statuses = self.statuses();
        if let Some(memory) = &mut quota.machine_memory
            && let Some(machine) = self.machine_of(provider, &statuses).filter(|machine| *machine != provider)
        {
            memory.limit_bytes = Self::from_inner(self.inner.clone()).machine_memory(machine).await?.limit_bytes;
            for row in quota.resources.iter_mut().filter(|row| row.key.resource == ResourceKind::Memory) {
                row.limit = Some(memory.limit_bytes as f64);
            }
        }
        quota.resources.extend(self.device_quota(provider).await);
        Ok(quota)
    }
    /// The machine of the user's own whose memory `provider`'s environments
    /// take. None where the instance has none, or its machine is an environment
    /// counted already (a carried one).
    pub(super) fn shared_machine<'a>(&'a self, provider: &'a str, statuses: &[crate::HostStatus]) -> Option<&'a str> {
        let shares = self.config.providers.contains_key(provider) && self.declared(provider, statuses).capabilities.machine_memory;
        self.machine_of(provider, statuses).filter(|_| shares)
    }
    /// Sets aside what `request`, as [`chosen`](Self::chosen) gives it, asks
    /// for on the machine `provider`'s environments run on: its memory, and
    /// that of its devices. Refused when either does not fit beside all
    /// drydockd provisioned there. None where there is nothing to set aside.
    pub(super) async fn fits(&self, provider: &str, request: &ProvisionRequest) -> Result<Option<Reserved>, ProvisionError> {
        if self.shared_machine(provider, &self.statuses()).is_none() && request.devices.is_empty() {
            return Ok(None);
        }
        let root = self.root(provider);
        let turn = self.machines.turn(root);
        let _turn = turn.lock().await;
        let Weighing { mut refusals, aside } = self.weigh(provider, &request.into()).await?;
        if !refusals.is_empty() {
            let dimensions = refusals.iter().map(|refusal| refusal.told(provider)).collect();
            let lasting = refusals.iter().position(|refusal| refusal.lasting);
            let refusal = refusals.swap_remove(lasting.unwrap_or(0));
            return Err(match refusal.error {
                // One that no environment's end would change is not a quota to wait on.
                ProtocolError::QuotaExhausted { reason, .. } if lasting.is_some() => {
                    ProtocolError::Refused { reason: format!("{reason}; it could never fit, however long it waited") }
                }
                ProtocolError::QuotaExhausted { reason, .. } => ProtocolError::QuotaExhausted { reason, refusals: dimensions },
                error => error,
            }
            .into());
        }
        let name = Name { provider: provider.to_owned(), holder: request.holder() };
        let provisioning = |bytes| Provisioning { machine: root.to_owned(), name, bytes, devices: request.devices.clone() };
        Ok(aside.map(|bytes| self.machines.reserve(provisioning(bytes))))
    }
    /// Whether each thing `ask` asks for, as [`choose`](Self::choose) leaves
    /// it, fits on the machine `provider`'s environments run on beside all
    /// drydockd provisioned there and `ask`'s own still to come: its devices,
    /// then its memory where that is a machine of the user's own. This is what
    /// admits a provision ([`fits`](Self::fits)) and what answers whether one
    /// would be ([`would_take`](Self::would_take)). It sets nothing aside.
    pub(super) async fn weigh(&self, provider: &str, ask: &CanTakeRequest) -> Result<Weighing, Error> {
        let statuses = self.statuses();
        let machine = self.shared_machine(provider, &statuses);
        // drydockd reads the machine as itself, whoever asks.
        let own = Self::from_inner(self.inner.clone());
        let root = self.root(provider);
        // Set aside unweighed: the machine's other instances still count it.
        let overcommit = ask.overcommit.unwrap_or_default();
        let weighed_memory = machine.filter(|_| overcommit != Overcommit::Unbounded);
        if weighed_memory.is_none() && ask.devices.iter().all(|device| device.hold == Some(Hold::None)) {
            let bytes = match machine {
                Some(_) => own.machine_memory(provider).await?.held_by(&ask.size),
                None => 0,
            };
            return Ok(Weighing { refusals: vec![], aside: Some(bytes) });
        }
        // Read before the lists: a provision that ends meanwhile is in both, never in neither.
        let mut under_way = self.machines.under_way(root);
        let memories = async {
            let Some(machine) = machine else { return Ok(None) };
            let (memory, own_memory) = tokio::join!(own.machine_memory(machine), own.machine_memory(provider));
            Ok::<_, Error>(Some((memory?.limit_bytes, own_memory?)))
        };
        let (rows, memories) = tokio::join!(own.on_machine(root, provider, &statuses), memories);
        let (rows, memories) = (rows, memories?);

        // One already being made for the same label ends as one environment.
        if let Some(label) = &ask.label {
            under_way.remove(&Name { provider: provider.to_owned(), holder: holder(label, ask.caller.as_ref()) });
        }
        let mut taken = under_way.values().fold(0u64, |sum, p| sum.saturating_add(p.bytes));
        let mut environments = under_way.len();
        let mut holders: Vec<GivenDevice> = under_way.values().flat_map(Provisioning::holds).collect();
        let mut unread: Vec<String> = vec![];
        for (member, listed) in rows {
            let listed = listed.map_err(|error| {
                let reason = format!("{provider}'s machine also has the environments of {member}, which cannot be read: {error}");
                ProtocolError::unavailable(reason, None)
            })?;
            for row in listed {
                if member == provider && ask.names(&row) {
                    return Ok(Weighing::default());
                }
                let holder = holder(row.label.as_deref().unwrap_or_default(), row.caller.as_ref());
                if under_way.contains_key(&Name { provider: member.to_owned(), holder }) {
                    continue;
                }
                environments += 1;
                holders.extend(row.devices.iter().cloned());
                match &row.granted_size {
                    Some(size) => taken = taken.saturating_add(size.memory_bytes),
                    None if ask.owns(row.caller.as_ref()) => unread.push(format!("{} of {member}", row.id)),
                    None => unread.push(format!("one of {member}'s that is another caller's")),
                }
            }
        }
        // The client's own still to come count as if they were there.
        let beside: Vec<GivenDevice> = ask.beside.iter().flat_map(|beside| asked_devices(&beside.devices)).collect();
        holders.extend(beside.iter().cloned());
        let mut refusals: Vec<Refusal> =
            ask.devices.iter().filter_map(|device| self.device_refused(provider, device, &holders, &beside)).collect();
        let Some((limit, own_memory)) = memories else { return Ok(Weighing { refusals, aside: Some(0) }) };
        if weighed_memory.is_none() {
            return Ok(Weighing { refusals, aside: Some(own_memory.held_by(&ask.size)) });
        }
        let whole = own_memory.whole;
        let limit = overcommit.of(limit);
        let coming = ask.beside.iter().fold(0u64, |sum, beside| sum.saturating_add(own_memory.held_by(&beside.size)));
        taken = taken.saturating_add(coming);
        environments += ask.beside.len();
        let free = limit.saturating_sub(taken);
        // A machine granted whole takes any size, and only when nothing is on it.
        let (asked, room) = if whole { (limit, environments == 0) } else { (ask.size.memory_bytes, ask.size.memory_bytes <= free) };
        let refusal = if !unread.is_empty() {
            let reason = format!(
                "the memory left on {provider}'s machine is not known: no memory limit can be read of environment {}",
                unread.join(", ")
            );
            Some(Refusal::not_allowed(MEMORY, ProtocolError::Refused { reason }, false))
        } else if !room {
            let asks = if whole { format!("the whole machine's {}", amount(asked)) } else { amount(asked) };
            let holding = if environments == 1 { "1 environment holds".to_owned() } else { format!("{environments} environments hold") };
            let reason = format!(
                "{provider}'s machine has {} of memory free and this environment asks for {asks}: {holding} {} of its {}",
                amount(free),
                amount(taken),
                amount(limit)
            );
            Some(Refusal {
                dimension: MEMORY.into(),
                error: ProtocolError::QuotaExhausted { reason, refusals: vec![] },
                asked: Some(asked),
                free: Some(free),
                lasting: asked.saturating_add(coming) > limit,
            })
        } else {
            None
        };
        refusals.extend(refusal);
        Ok(Weighing { refusals, aside: Some(asked) })
    }
    /// What `provider`'s chain of parents ends at.
    pub(super) fn root<'a>(&'a self, provider: &'a str) -> &'a str {
        self.ancestry(provider).last().expect("an instance is in its own ancestry")
    }
    /// The environments drydock made on the machine `root`, by the instance
    /// that lists them, `first`'s own before the others'. Two instances of one
    /// engine, which one endpoint reaches, list the same ones: each is given once.
    pub(super) async fn on_machine<'a>(
        &'a self,
        root: &str,
        first: &'a str,
        statuses: &[crate::HostStatus],
    ) -> Vec<(&'a str, Result<Vec<Environment>, Error>)> {
        let mut members = self.members(root, statuses);
        members.retain(|member| *member != first);
        members.insert(0, first);
        let reads = members.into_iter().map(|member| async move { (member, async { self.runtime(member)?.list(member).await }.await) });
        let mut listed = futures::future::join_all(reads).await;
        let engine = |member: &str| {
            let provider = self.config.providers.get(member)?;
            Some((provider.module.clone(), provider.parent.as_ref().map(|p| (p.instance.clone(), p.endpoint.clone()))))
        };
        let mut seen = std::collections::HashSet::new();
        for (member, rows) in &mut listed {
            let Ok(rows) = rows else { continue };
            let engine = engine(member);
            rows.retain(|row| {
                row.label.is_some() && !matches!(row.state, Observation::Gone { .. }) && seen.insert((engine.clone(), row.id.clone()))
            });
        }
        listed
    }
    /// The configured instances whose environments take the memory of the
    /// machine `root` is or runs on, or its devices. One whose host does not declare it is
    /// counted in, so that what it holds is never passed over.
    fn members<'a>(&'a self, root: &str, statuses: &[crate::HostStatus]) -> Vec<&'a str> {
        let names = self.config.providers.keys().map(String::as_str);
        let here = names.filter(|name| self.ancestry(name).last() == Some(&root));
        here.filter(|name| {
            let declared = statuses.iter().any(|s| s.providers.iter().any(|p| p.provider == *name));
            let declaration = self.declared(name, statuses);
            !declared || declaration.capabilities.machine_memory || !declaration.devices.is_empty()
        })
        .collect()
    }
}
