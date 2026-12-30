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

/// How long an inspect waits for a machine's journal.
const JOURNAL: Duration = Duration::from_secs(10);
/// How long after a kill the journal may still be without it.
const SETTLED: chrono::TimeDelta = chrono::TimeDelta::seconds(2);

#[derive(Default)]
pub(super) struct Machines {
    /// Held while a machine's environments are read and a provision's memory
    /// is set aside, so two provisions never both take the last of it.
    turns: std::sync::Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    held: Arc<std::sync::Mutex<Held>>,
}
#[derive(Default)]
struct Held {
    next: u64,
    provisions: BTreeMap<u64, Provisioning>,
}
/// A provision under way: whose environment it makes, and the memory set aside.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    provider: String,
    holder: String,
}
#[derive(Clone)]
struct Provisioning {
    machine: String,
    name: Name,
    bytes: u64,
}
/// Memory set aside for a provision, until this is dropped.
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
    fn under_way(&self, machine: &str) -> BTreeMap<Name, u64> {
        let held = self.held.lock().unwrap();
        held.provisions.values().filter(|p| p.machine == machine).map(|p| (p.name.clone(), p.bytes)).collect()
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
fn amount(bytes: u64) -> String {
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
        let read = async {
            let own = Self::from_inner(self.inner.clone()).runtime(reader)?;
            let said = own.oomd_kill(reader, &ended).await?;
            if said.is_some() || chrono::Utc::now() - ended.at.instant() > SETTLED {
                return Ok::<_, Error>(said);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            own.oomd_kill(reader, &ended).await
        };
        match tokio::time::timeout(JOURNAL, read).await {
            Ok(Ok(Some(said))) => {
                resources.out_of_memory = Some(true);
                resources.oomd_kill = Some(said);
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => tracing::warn!(%provider, %reader, unit = %ended.unit, %error, "why a unit was killed could not be read"),
            Err(_) => {
                tracing::warn!(%provider, %reader, unit = %ended.unit, "the journal did not say within {JOURNAL:?} why a unit was killed")
            }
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
        Ok(quota)
    }
    /// Sets aside the memory `request` asks for on the machine `provider`'s
    /// environments run on, or refuses it when that does not fit beside all
    /// drydockd provisioned there and the instance does not overcommit. None where there is nothing to set aside:
    /// the instance has no machine of the user's own, its machine is an
    /// environment counted already (a carried one), or the environment the
    /// request names is there and has its memory.
    pub(super) async fn fits(&self, provider: &str, request: &ProvisionRequest) -> Result<Option<Reserved>, ProvisionError> {
        let statuses = self.statuses();
        if !self.config.providers.contains_key(provider) || !self.declared(provider, &statuses).capabilities.machine_memory {
            return Ok(None);
        }
        let Some(machine) = self.machine_of(provider, &statuses) else { return Ok(None) };
        // drydockd reads the machine as itself, whoever asks.
        let own = Self::from_inner(self.inner.clone());
        let root = *self.ancestry(provider).last().expect("an instance is in its own ancestry");
        let mine = Name { provider: provider.to_owned(), holder: request.holder() };
        let turn = self.machines.turn(root);
        let _turn = turn.lock().await;
        // Set aside unweighed: the machine's other instances still count it.
        if self.config.providers[provider].overcommit {
            let memory = own.machine_memory(provider).await?;
            let bytes = if memory.whole { memory.limit_bytes } else { request.size.memory_bytes };
            return Ok(Some(self.machines.reserve(Provisioning { machine: root.to_owned(), name: mine, bytes })));
        }
        // Read before the lists: a provision that ends meanwhile is in both, never in neither.
        let mut under_way = self.machines.under_way(root);
        let reads = self.members(root, &statuses).into_iter().map(|member| {
            let own = &own;
            async move {
                let rows = async { own.runtime(member)?.list(member).await }.await;
                (member, rows)
            }
        });
        let (rows, memory, own_memory) =
            tokio::join!(futures::future::join_all(reads), own.machine_memory(machine), own.machine_memory(provider));
        let (limit, whole) = (memory?.limit_bytes, own_memory?.whole);

        // One already being made for the same label ends as one environment.
        under_way.remove(&mine);
        let mut taken = under_way.values().fold(0u64, |sum, bytes| sum.saturating_add(*bytes));
        let mut environments = under_way.len();
        let mut unread: Vec<String> = vec![];
        // Two instances of one engine, which one endpoint reaches, list the same containers.
        let engine = |member: &str| {
            let provider = &self.config.providers[member];
            (provider.module.clone(), provider.parent.as_ref().map(|p| (p.instance.clone(), p.endpoint.clone())))
        };
        let mut seen = std::collections::HashSet::new();
        for (member, listed) in rows {
            let listed = listed.map_err(|error| {
                let reason = format!("{provider}'s machine also has the environments of {member}, which cannot be read: {error}");
                ProvisionError::from(ProtocolError::unavailable(reason, None))
            })?;
            for row in listed {
                let Some(label) = row.label.as_deref().filter(|_| !matches!(row.state, Observation::Gone { .. })) else { continue };
                if member == provider && request.names(&row) {
                    return Ok(None);
                }
                let name = Name { provider: member.to_owned(), holder: holder(label, row.caller.as_ref()) };
                if under_way.contains_key(&name) || !seen.insert((engine(member), row.id.clone())) {
                    continue;
                }
                environments += 1;
                match &row.granted_size {
                    Some(size) => taken = taken.saturating_add(size.memory_bytes),
                    None if request.owns(row.caller.as_ref()) => unread.push(format!("{} of {member}", row.id)),
                    None => unread.push(format!("one of {member}'s that is another caller's")),
                }
            }
        }
        if !unread.is_empty() {
            let reason = format!(
                "the memory left on {provider}'s machine is not known: no memory limit can be read of environment {}",
                unread.join(", ")
            );
            return Err(ProtocolError::Refused { reason }.into());
        }
        let free = limit.saturating_sub(taken);
        // A machine granted whole takes any size, and only when nothing is on it.
        let (asked, room) = if whole { (limit, environments == 0) } else { (request.size.memory_bytes, request.size.memory_bytes <= free) };
        if !room {
            let asks = if whole { format!("the whole machine's {}", amount(asked)) } else { amount(asked) };
            let holding = if environments == 1 { "1 environment holds".to_owned() } else { format!("{environments} environments hold") };
            let reason = format!(
                "{provider}'s machine has {} of memory free and this environment asks for {asks}: {holding} {} of its {}",
                amount(free),
                amount(taken),
                amount(limit)
            );
            return Err(ProtocolError::QuotaExhausted { reason }.into());
        }
        Ok(Some(self.machines.reserve(Provisioning { machine: root.to_owned(), name: mine, bytes: asked })))
    }
    /// The configured instances whose environments take the memory of the
    /// machine `root` is or runs on. One whose host does not declare it is
    /// counted in, so that what it holds is never passed over.
    fn members<'a>(&'a self, root: &str, statuses: &[crate::HostStatus]) -> Vec<&'a str> {
        let names = self.config.providers.keys().map(String::as_str);
        let here = names.filter(|name| self.ancestry(name).last() == Some(&root));
        here.filter(|name| {
            let declared = statuses.iter().any(|s| s.providers.iter().any(|p| p.provider == *name));
            !declared || self.declared(name, statuses).capabilities.machine_memory
        })
        .collect()
    }
}
