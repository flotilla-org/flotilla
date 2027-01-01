//! Whether drydockd would take a provision, asked without making one.
//!
//! On a machine of the user's own, and of the devices an instance lends,
//! drydockd is what admits: the answer is the one its own admission gives
//! ([`weigh`](Daemon::weigh)). At a vendor the vendor admits, and drydockd
//! passes every provision on: there the answer is read from the quota the
//! vendor reports, and is unknown where it reports none.
use super::*;

/// What was found of one of the things a request asks for.
pub(super) struct Weighed {
    pub(super) key: QuotaKey,
    /// Why a provision is refused it; none where it is not.
    pub(super) refusal: Option<Refusal>,
}
pub(super) struct Refusal {
    pub(super) error: ProtocolError,
    /// No environment's end would change it.
    pub(super) lasting: bool,
}
/// All that was weighed of a request. Empty when nothing is counted of it: the
/// environment it names is there, and has it all.
#[derive(Default)]
pub(super) struct Weighing {
    pub(super) weighed: Vec<Weighed>,
    /// The memory a provision sets aside on its machine; none when it is
    /// there already.
    pub(super) aside: Option<u64>,
}
pub(super) fn memory_key() -> QuotaKey {
    QuotaKey { region: None, class: None, resource: ResourceKind::Memory }
}
/// As the quota keys the device's row.
pub(super) fn device_key(name: &str) -> QuotaKey {
    QuotaKey { region: None, class: Some(name.to_owned()), resource: ResourceKind::Gpu }
}
fn dimension(key: QuotaKey, refusal: Option<Refusal>) -> Dimension {
    let (answer, lasting) = refusal.as_ref().map_or((Answer::Yes, false), |refusal| (Answer::No, refusal.lasting));
    Dimension { key: Some(key), answer, reason: refusal.map(|refusal| refusal.error.into_reason()), lasting }
}
fn unknown(reason: String) -> Dimension {
    Dimension { key: None, answer: Answer::Unknown, reason: Some(reason), lasting: false }
}

impl Daemon {
    pub(super) async fn would_take(&self, provider: &str, request: &CanTakeRequest) -> Result<CanTake, Error> {
        match self.runtime(provider) {
            Err(error @ Error::Protocol(_)) => return Err(error),
            Err(not_ready) => return Ok(vec![unknown(not_ready.to_string())].into()),
            Ok(_) => {}
        }
        let mut ask = request.clone();
        if let Err(not_allowed) = self.choose(provider, &mut ask) {
            let (key, error) = *not_allowed;
            let Error::Protocol(error) = error else { return Err(error) };
            return Ok(vec![dimension(key, Some(Refusal { error, lasting: true }))].into());
        }
        let machine = self.shared_machine(provider, &self.statuses()).is_some();
        let mut dimensions = vec![];
        if machine || !ask.devices.is_empty() {
            match self.weigh(provider, &ask).await {
                Ok(Weighing { aside: None, .. }) => return Ok(vec![].into()),
                Ok(Weighing { weighed, .. }) => dimensions.extend(weighed.into_iter().map(|w| dimension(w.key, w.refusal))),
                // A provision now would fail as this did, but not for want of room.
                Err(error) => dimensions.push(unknown(error.to_string())),
            }
        }
        if !machine {
            dimensions.extend(self.vendor_room(provider, &ask).await);
        }
        Ok(dimensions.into())
    }
    /// What the vendor's own figures say of `ask`, which drydockd does not
    /// admit by: the vendor does.
    async fn vendor_room(&self, provider: &str, ask: &CanTakeRequest) -> Vec<Dimension> {
        if self.carrier(provider).is_some() {
            return vec![unknown(format!("drydockd does not count what {provider}'s environments hold: it runs in an environment"))];
        }
        let runtime = match self.runtime(provider) {
            Ok(runtime) => runtime,
            Err(error) => return vec![unknown(error.to_string())],
        };
        if ask.label.is_some() {
            match runtime.list(provider).await {
                Ok(rows) if rows.iter().any(|row| ask.names(row)) => return vec![],
                Ok(_) => {}
                Err(error) => return vec![unknown(error.to_string())],
            }
        }
        let none = || vec![unknown(format!("{provider} reports no quota to weigh this by"))];
        if !self.declared(provider, &self.statuses()).capabilities.quota {
            return none();
        }
        let quota = match runtime.quota(provider).await {
            Ok(quota) => quota,
            Err(error) => return vec![unknown(format!("{provider}'s quota could not be read: {error}"))],
        };
        let found = reported(provider, &quota, ask);
        if found.is_empty() { none() } else { found }
    }
}

/// Each thing `quota` states a limit and a use of, against what `ask` asks of it.
fn reported(provider: &str, quota: &Quota, ask: &CanTakeRequest) -> Vec<Dimension> {
    let sizes = || std::iter::once(&ask.size).chain(ask.beside.iter().map(|beside| &beside.size));
    let total = |of: fn(&Size) -> f64| sizes().map(of).sum::<f64>();
    let mut found = vec![];
    if let (Some(in_use), Some(limit)) = (quota.concurrency_in_use, quota.concurrency_limit) {
        let wanted = 1 + ask.beside.len() as u64;
        let refusal = (in_use.saturating_add(wanted) > limit).then(|| Refusal {
            error: ProtocolError::QuotaExhausted { reason: format!("{provider} reports {in_use} of its {limit} environments in use") },
            lasting: wanted > limit,
        });
        found.push(dimension(QuotaKey { region: None, class: None, resource: ResourceKind::Environments }, refusal));
    }
    let bytes = |n: f64| memory::amount(n as u64);
    for (resource, what, asked, words) in [
        (ResourceKind::Cpu, "CPUs", total(|size| size.cpus), (|n| n.to_string()) as fn(f64) -> String),
        (ResourceKind::Memory, "memory", total(|size| size.memory_bytes as f64), bytes),
        (ResourceKind::Disk, "disk", total(|size| size.disk_bytes.unwrap_or_default() as f64), bytes),
    ] {
        // A row for each region or class there is: one with room is enough.
        let rows: Vec<_> = quota.resources.iter().filter(|row| row.key.resource == resource).collect();
        let Some(free) = rows.iter().map(|row| Some(row.limit? - row.in_use?)).collect::<Option<Vec<_>>>() else { continue };
        let Some(free) = free.into_iter().reduce(f64::max) else { continue };
        let most = rows.iter().filter_map(|row| row.limit).fold(0.0, f64::max);
        let refusal = (asked > free).then(|| Refusal {
            error: ProtocolError::QuotaExhausted {
                reason: format!("{provider} reports {} of {what} free and {} is asked for", words(free.max(0.0)), words(asked)),
            },
            lasting: asked > most,
        });
        found.push(dimension(QuotaKey { region: None, class: None, resource }, refusal));
    }
    found
}
