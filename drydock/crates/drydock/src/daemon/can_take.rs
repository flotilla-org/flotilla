//! Whether drydockd would take a provision, asked without making one.
//!
//! On a machine of the user's own, and of the devices an instance lends,
//! drydockd is what admits: the answer is the one its own admission gives
//! ([`weigh`](Daemon::weigh)). At a vendor the vendor admits, and drydockd
//! passes every provision on: there the answer is read from the quota the
//! vendor reports, and is unknown where it reports none.
use super::*;

/// One of the things a request asks for that a provision is refused.
pub(super) struct Refusal {
    /// As [`RefusedDimension::dimension`].
    pub(super) dimension: String,
    pub(super) error: ProtocolError,
    /// How much was asked for and how much there was, where they are known.
    pub(super) asked: Option<u64>,
    pub(super) free: Option<u64>,
    /// No environment's end would change it.
    pub(super) lasting: bool,
}
impl Refusal {
    /// One not for want of room: the instance does not allow it, or what there
    /// is can't be told.
    pub(super) fn not_allowed(dimension: &str, error: ProtocolError, lasting: bool) -> Self {
        Self { dimension: dimension.to_owned(), error, asked: None, free: None, lasting }
    }
    pub(super) fn told(&self, provider: &str) -> RefusedDimension {
        let Self { dimension, asked, free, .. } = self;
        let shown = |n| if dimension == ENVIRONMENTS { format!("{n}") } else { memory::amount(n) };
        let reason = match (asked, free) {
            (Some(asked), Some(free)) => format!("{dimension}: {} free, {} asked", shown(*free), shown(*asked)),
            _ => self.error.clone().into_reason(),
        };
        RefusedDimension { provider: provider.to_owned(), dimension: dimension.clone(), asked: *asked, free: *free, reason }
    }
}
/// What weighing a request found.
#[derive(Default)]
pub(super) struct Weighing {
    pub(super) refusals: Vec<Refusal>,
    /// The memory a provision sets aside on its machine; none when it is
    /// there already.
    pub(super) aside: Option<u64>,
}
pub(super) const MEMORY: &str = "memory";
const ENVIRONMENTS: &str = "environments";

/// The answer, from all that `provider` refuses and all that is not known.
fn answer(provider: &str, refusals: Vec<Refusal>, unknown: Vec<String>) -> CanTake {
    let (answer, reasons) = match (refusals.is_empty(), unknown.is_empty()) {
        (false, _) => (Answer::No, refusals.iter().map(|refusal| refusal.error.clone().into_reason()).collect()),
        (true, false) => (Answer::Unknown, unknown),
        (true, true) => (Answer::Yes, vec![]),
    };
    CanTake {
        answer,
        reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
        lasting: refusals.iter().any(|refusal| refusal.lasting),
        refusals: refusals.iter().map(|refusal| refusal.told(provider)).collect(),
    }
}

impl Daemon {
    pub(super) async fn would_take(&self, provider: &str, request: &CanTakeRequest) -> Result<CanTake, Error> {
        match self.runtime(provider) {
            Err(error @ Error::Protocol(_)) => return Err(error),
            Err(not_ready) => return Ok(answer(provider, vec![], vec![not_ready.to_string()])),
            Ok(_) => {}
        }
        let mut ask = request.clone();
        if let Err(not_allowed) = self.choose(provider, &mut ask) {
            let (dimension, error) = *not_allowed;
            let Error::Protocol(error) = error else { return Err(error) };
            return Ok(answer(provider, vec![Refusal::not_allowed(&dimension, error, true)], vec![]));
        }
        let machine = self.shared_machine(provider, &self.statuses()).is_some();
        let (mut refusals, mut unknown) = (vec![], vec![]);
        if machine || !ask.devices.is_empty() {
            match self.weigh(provider, &ask).await {
                Ok(Weighing { aside: None, .. }) => return Ok(answer(provider, vec![], vec![])),
                Ok(weighing) => refusals = weighing.refusals,
                // A provision now would fail as this did, but not for want of room.
                Err(error) => unknown.push(error.to_string()),
            }
        }
        if !machine {
            match self.vendor_room(provider, &ask).await {
                Ok(refused) => refusals.extend(refused),
                Err(reason) => unknown.push(reason),
            }
        }
        Ok(answer(provider, refusals, unknown))
    }
    /// What the vendor's own figures refuse of `ask`, or why they don't say.
    /// drydockd does not admit by them: the vendor does.
    async fn vendor_room(&self, provider: &str, ask: &CanTakeRequest) -> Result<Vec<Refusal>, String> {
        if self.carrier(provider).is_some() {
            return Err(format!("drydockd does not count what {provider}'s environments hold: it runs in an environment"));
        }
        let runtime = self.runtime(provider).map_err(|error| error.to_string())?;
        if ask.label.is_some() {
            let rows = runtime.list(provider).await.map_err(|error| error.to_string())?;
            if rows.iter().any(|row| ask.names(row)) {
                return Ok(vec![]);
            }
        }
        let none = || format!("{provider} reports no quota to weigh this by");
        if !self.declared(provider, &self.statuses()).capabilities.quota {
            return Err(none());
        }
        let quota = runtime.quota(provider).await.map_err(|error| format!("{provider}'s quota could not be read: {error}"))?;
        reported(provider, &quota, ask).ok_or_else(none)
    }
}

/// What is refused of `ask` by the limits and uses `quota` states; none where
/// it states none of them.
fn reported(provider: &str, quota: &Quota, ask: &CanTakeRequest) -> Option<Vec<Refusal>> {
    let sizes = || std::iter::once(&ask.size).chain(ask.beside.iter().map(|beside| &beside.size));
    let total = |of: fn(&Size) -> f64| sizes().map(of).sum::<f64>();
    let mut stated = false;
    let mut refusals = vec![];
    if let (Some(in_use), Some(limit)) = (quota.concurrency_in_use, quota.concurrency_limit) {
        stated = true;
        let wanted = 1 + ask.beside.len() as u64;
        if in_use.saturating_add(wanted) > limit {
            refusals.push(Refusal {
                dimension: ENVIRONMENTS.into(),
                error: ProtocolError::QuotaExhausted {
                    reason: format!("{provider} reports {in_use} of its {limit} environments in use"),
                    refusals: vec![],
                },
                asked: Some(wanted),
                free: Some(limit.saturating_sub(in_use)),
                lasting: wanted > limit,
            });
        }
    }
    for (resource, dimension, asked) in [
        (ResourceKind::Cpu, "cpu", total(|size| size.cpus)),
        (ResourceKind::Memory, MEMORY, total(|size| size.memory_bytes as f64)),
        (ResourceKind::Disk, "disk", total(|size| size.disk_bytes.unwrap_or_default() as f64)),
    ] {
        // A row for each region or class there is: one with room is enough.
        let rows: Vec<_> = quota.resources.iter().filter(|row| row.key.resource == resource).collect();
        let Some(free) = rows.iter().map(|row| Some(row.limit? - row.in_use?)).collect::<Option<Vec<_>>>() else { continue };
        let Some(free) = free.into_iter().reduce(f64::max).map(|free| free.max(0.0)) else { continue };
        stated = true;
        if asked <= free {
            continue;
        }
        let most = rows.iter().filter_map(|row| row.limit).fold(0.0, f64::max);
        // CPUs can be fractions, which only the words give.
        let bytes = |n: f64| (resource != ResourceKind::Cpu).then_some(n as u64);
        let words = |n: f64| bytes(n).map_or_else(|| n.to_string(), memory::amount);
        refusals.push(Refusal {
            dimension: dimension.into(),
            error: ProtocolError::QuotaExhausted {
                reason: format!("{provider} reports {} of {dimension} free and {} is asked for", words(free), words(asked)),
                refusals: vec![],
            },
            asked: bytes(asked),
            free: bytes(free),
            lasting: asked > most,
        });
    }
    stated.then_some(refusals)
}
