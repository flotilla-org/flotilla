//! What drydockd adds to a module's operations, in one place: waiting for a
//! state, idempotent lifecycle calls and the ownership of a shared account. A
//! module declares what its own operations guarantee ([`Semantics`]); an
//! instance's [`SemanticOptions`] and [`Ownership`] ask for the rest.
//!
//! A wait reads what drydockd's observer already sees of the provider: it
//! wakes on each change to the event log. On an instance that hears of
//! changes only by listing, it asks the observer to poll once. It makes no
//! vendor calls of its own.
//!
//! An operation drydockd starts on an environment (provision, suspend,
//! resume, destroy) has the observer watch that environment closely until the
//! vendor says it has settled ([`Watch`]), so its transition is seen within
//! moments of the vendor's switch rather than at the next list.
use super::*;
use module::{ByteStream, Exec, ExportOperation, GuestFiles, Mounts, Operations, Pause, ProvisionResult, Provisioned, SuspendResume};
use std::time::Duration;
use tokio::{sync::Notify, time::Instant};

/// The observer's view of one provider, as waits read it.
pub(super) struct Observed {
    log: EventLog,
    provider: String,
    /// Whether the vendor's events reach the observer as they happen.
    pushed: bool,
    /// The outcome of the observer's latest poll: `None` once it committed
    /// what the vendor listed, or the error the vendor answered.
    pub(super) polls: watch::Sender<Option<ProtocolError>>,
    /// Asks the observer to poll now rather than at its next interval.
    pub(super) poll_now: Notify,
    /// Tells the observer that a provision returned an id or a destroy ended,
    /// so that events held back for it may be applied.
    pub(super) released_now: Notify,
    /// What this instance provisioned and no list has shown yet: its first
    /// vendor event starts from this row, and it is this instance's own.
    pub(super) claimed: Mutex<BTreeMap<String, Environment>>,
    /// What this instance asked to suspend. Held in memory only: after a
    /// restart, a stop states only the cause the vendor gives.
    pub(super) suspended: Mutex<BTreeMap<String, Suspend>>,
    /// The credential drydockd holds for the provider, which the observer
    /// lists with.
    auth: Arc<Mutex<Authentication>>,
    /// The environments drydockd started an operation on and has not yet
    /// seen settle, which the observer watches closely.
    pub(super) watches: Mutex<BTreeMap<String, Watch>>,
    /// Tells the observer a watch began.
    pub(super) watch_now: Notify,
    /// The longest a watch lasts.
    watch_for: Duration,
}
impl Observed {
    pub(super) fn new(log: &EventLog, provider: &str, pushed: bool, auth: Arc<Mutex<Authentication>>, watch_for: Duration) -> Arc<Self> {
        Arc::new(Self {
            log: log.clone(),
            provider: provider.to_owned(),
            pushed,
            polls: watch::channel(None).0,
            poll_now: Notify::new(),
            released_now: Notify::new(),
            claimed: Mutex::default(),
            suspended: Mutex::default(),
            auth,
            watches: Mutex::default(),
            watch_now: Notify::new(),
            watch_for,
        })
    }
    pub(super) fn row(&self, id: &str) -> Option<Environment> {
        self.log.log.recover().inventories.get(&self.provider)?.iter().find(|row| row.id == id).cloned()
    }
    /// What the observer holds of `id`: its row, or what this instance's
    /// provision returned of it before any list showed it.
    pub(super) fn held(&self, id: &str) -> Option<Environment> {
        self.row(id).or_else(|| self.claimed.recover().get(id).cloned())
    }
    /// Watch `id` closely until the observer holds it as `settles` says,
    /// after drydockd's `operation` on it. An instance that hears of changes
    /// as they happen needs no watch.
    pub(super) fn watch(&self, id: &str, operation: &'static str, settles: Settles) {
        if self.pushed {
            return;
        }
        let now = Instant::now();
        let watch = Watch { operation, settles, started: now, until: now + self.watch_for, step: FIRST_PROBE, next: now + FIRST_PROBE };
        self.watches.recover().insert(id.to_owned(), watch);
        self.watch_now.notify_one();
    }
    /// When the next watched environment is due a probe.
    pub(super) fn next_probe(&self) -> Option<Instant> {
        self.watches.recover().values().map(|w| w.next).min()
    }
}

/// The first probe of a watched environment comes this long after its
/// operation, and each next one twice as long after the last, up to
/// [`LAST_PROBE`].
const FIRST_PROBE: Duration = Duration::from_millis(250);
const LAST_PROBE: Duration = Duration::from_secs(2);

/// What a watched environment settles to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Settles {
    Running,
    Stopped,
    /// Stopped, and not with the disk alone: a vendor whose suspend keeps
    /// memory can pass through a stop that says it kept only the disk.
    /// Sprites' feed said `warm_stopped` for 125 ms before `suspended`
    /// (recorded live on 2027-01-01).
    Suspended,
    Gone,
}
impl Settles {
    pub(super) fn by(self, state: &Observation) -> bool {
        matches!(
            (self, state),
            (Self::Running, Observation::Running)
                | (Self::Stopped, Observation::Stopped { .. })
                | (Self::Suspended, Observation::Stopped { kept: None | Some(Kept::Memory), .. })
                | (Self::Gone, Observation::Gone { .. })
        )
    }
}

/// An environment drydockd started an operation on. The observer asks the
/// vendor about it alone, more slowly each time, and lists once the vendor
/// says it has settled. At `until` the watch ends, and the environment is
/// seen at the observer's usual interval.
pub(super) struct Watch {
    pub(super) operation: &'static str,
    pub(super) settles: Settles,
    pub(super) started: Instant,
    pub(super) until: Instant,
    step: Duration,
    pub(super) next: Instant,
}
impl Watch {
    /// Probe again later, twice as long after this probe as the last.
    pub(super) fn back_off(&mut self, now: Instant) {
        self.step = (self.step * 2).min(LAST_PROBE);
        self.next = now + self.step;
    }
}

/// How far the observer has seen a suspend this instance asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Suspend {
    Asked,
    Stopped,
}

/// `provider`, with what `config` asks for and its module does not declare.
pub(super) fn apply(config: &ProviderConfiguration, observed: Arc<Observed>, provider: Arc<dyn Provider>) -> Result<Arc<dyn Provider>> {
    let declared = provider.capabilities().semantics;
    let shared = config.ownership == Ownership::SharedAccount;
    if !shared && declared.owner_scoped {
        return Err(refused(format!(
            "provider {}: an owned account needs a module that leaves ownership to drydockd; this one checks its own",
            observed.provider
        )));
    }
    let o = &config.semantics;
    let added = Added {
        exclusive: provider.capabilities().exclusive_label,
        owner: (shared && !declared.owner_scoped).then(|| observed.provider.clone()),
        settle: o.settle && !declared.settles,
        idempotent: o.idempotent && !declared.idempotent,
        token_is_id: declared.token_is_id,
        stops_first: provider.capabilities().destroys_stopped_only,
        wait: Duration::from_secs(o.wait_seconds),
        observed,
        inner: provider,
    };
    // Applied even when it adds nothing: its provision tells the observer what
    // this instance made, so the environment's first delivery starts a row.
    Ok(Arc::new(added))
}

struct Added {
    inner: Arc<dyn Provider>,
    /// The module returns the environment a label names itself.
    exclusive: bool,
    /// The instance whose tag marks what it may list and act on by id, on a
    /// shared account.
    owner: Option<String>,
    settle: bool,
    idempotent: bool,
    token_is_id: bool,
    /// The vendor deletes only a stopped environment: the module's destroy
    /// stops a live one and answers unavailable until it can delete it.
    stops_first: bool,
    wait: Duration,
    observed: Arc<Observed>,
}

fn described(e: &Environment) -> String {
    let state = serde_json::to_string(&e.state).unwrap_or_default();
    match &e.vendor {
        Some(v) => format!("{state} (the vendor says {:?})", v.state),
        None => state,
    }
}

impl Added {
    fn ours(&self, e: &Environment) -> bool {
        self.owner.as_ref().is_none_or(|owner| e.vendor.as_ref().and_then(|v| v.tags.as_ref()?.get(OWNER_TAG)) == Some(owner))
    }
    /// The environment once the observer sees it `what`. A wait ends early
    /// when the observer sees it gone or in an unknown state, and as
    /// unavailable at the deadline, naming the last poll's error if the
    /// observer's polls were failing. It answers at once, unavailable, when
    /// the observer cannot see the provider.
    async fn until(&self, id: &str, what: &str, done: impl Fn(&Observation) -> bool + Send) -> Result<Environment> {
        if let Some(readiness) = self.blind() {
            return Err(ProtocolError::unavailable(
                format!(
                    "drydockd cannot confirm environment {id} is {what}: it hears of no vendor events for provider {}, and cannot list it with the credential it holds ({readiness})",
                    self.observed.provider
                ),
                None,
            ));
        }
        let mut changes = self.observed.log.changed.subscribe();
        if !self.observed.pushed {
            // When the observer is mid-poll this stores a permit, so it polls
            // again straight after: the poll in flight may predate the change.
            self.observed.poll_now.notify_one();
        }
        let deadline = Instant::now() + self.wait;
        let mut last = None;
        loop {
            if let Some(e) = self.observed.row(id) {
                if done(&e.state) {
                    return Ok(e);
                }
                if matches!(e.state, Observation::Gone { .. } | Observation::Unknown { .. }) {
                    return Err(refused(format!("environment {id} is {} while waiting for it to be {what}", described(&e))));
                }
                last = Some(e);
            }
            tokio::select! {
                changed = changes.changed() => if changed.is_err() {
                    return Err(ProtocolError::unavailable("provider observation stopped", None));
                },
                _ = tokio::time::sleep_until(deadline) => {
                    let seen = last.as_ref().map_or_else(|| "not yet observed".to_owned(), |e| format!("still {}", described(e)));
                    let failed = self.observed.polls.borrow().clone();
                    let polling = failed.map_or_else(String::new, |e: ProtocolError| format!("; the last poll failed: {e}"));
                    return Err(ProtocolError::unavailable(
                        format!("environment {id} is {seen} after {}s waiting to be {what}{polling}", self.wait.as_secs()),
                        None,
                    ));
                },
            }
        }
    }
    /// On a shared account, refuses `id` unless the observer holds it as this
    /// instance's: provisioned here, or held with this instance's tag. An id
    /// the observer holds nothing of is refused, never assumed to be ours.
    fn guard(&self, id: &str) -> Result<()> {
        if self.owner.is_none() || self.observed.claimed.recover().contains_key(id) {
            return Ok(());
        }
        match self.observed.row(id) {
            Some(e) if self.ours(&e) => Ok(()),
            Some(_) => Err(refused(format!("environment {id} does not carry this instance's {OWNER_TAG} tag"))),
            None => Err(refused(format!("environment {id} is unknown to this instance"))),
        }
    }
    /// Why the observer cannot see the provider now, when it cannot: no
    /// vendor events reach it, and it may not list with the credential
    /// drydockd holds.
    fn blind(&self) -> Option<Readiness> {
        if self.observed.pushed {
            return None;
        }
        let availability = availability(&*self.inner, &self.observed.auth.recover());
        (!availability.may_call).then_some(availability.readiness)
    }
    /// Whether the observer last saw `id` in a state `skip` accepts.
    fn already(&self, id: &str, skip: fn(&Observation) -> bool) -> bool {
        self.idempotent && self.observed.held(id).is_some_and(|e| skip(&e.state))
    }
    /// Destroys `id` again, each time after the pause the module's
    /// unavailable answer asks for, until the vendor has stopped it and
    /// deletes it, or the instance's wait runs out: then the last answer.
    async fn destroy_once_stopped(&self, id: &str, c: &Credentials, mut result: Result<()>) -> Result<()> {
        let deadline = Instant::now() + self.wait;
        while let Err(ProtocolError::Unavailable { retry_after, .. }) = &result {
            let pause = Duration::from_secs(retry_after.unwrap_or(1).max(1));
            if Instant::now() + pause > deadline {
                break;
            }
            tokio::time::sleep(pause).await;
            result = self.inner.destroy(id, c).await;
        }
        result
    }
    /// What a suspend settles to, and its words for a wait: with its memory,
    /// where the module declares that a suspend keeps it.
    fn suspend_settles(&self) -> (Settles, &'static str) {
        match self.inner.capabilities().suspend_preserves_memory {
            Some(true) => (Settles::Suspended, "stopped with its memory"),
            _ => (Settles::Stopped, "stopped"),
        }
    }
    async fn running(&self, id: &str) -> Result<Environment> {
        self.until(id, "running", |s| matches!(s, Observation::Running)).await
    }
}

/// One provision of a request's [`holder`](ProvisionRequest::holder) at a time, within this drydockd.
#[derive(Default)]
pub(crate) struct Labels(Mutex<BTreeMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>);
impl Labels {
    pub(crate) async fn hold(&self, holder: String) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.0.recover();
            locks.retain(|_, lock| lock.strong_count() > 0);
            let lock = locks.get(&holder).and_then(std::sync::Weak::upgrade).unwrap_or_default();
            locks.insert(holder, Arc::downgrade(&lock));
            lock
        };
        lock.lock_owned().await
    }
}

#[async_trait::async_trait]
impl Provider for Added {
    fn operations(&self) -> Operations<'_> {
        let mut ops = self.inner.operations();
        if ops.suspend_resume.is_some() {
            ops.suspend_resume = Some(self);
        }
        if ops.exec.is_some() {
            ops.exec = Some(self);
        }
        if ops.files.is_some() {
            ops.files = Some(self);
        }
        if ops.export.is_some() {
            ops.export = Some(self);
        }
        if ops.pause.is_some() {
            ops.pause = Some(self);
        }
        if ops.mounts.is_some() {
            ops.mounts = Some(self);
        }
        ops
    }
    /// What the operations guarantee with drydockd's additions.
    fn capabilities(&self) -> Capabilities {
        let mut capabilities = self.inner.capabilities();
        let s = &mut capabilities.semantics;
        s.settles |= self.settle;
        s.idempotent |= self.idempotent;
        s.owner_scoped |= self.owner.is_some();
        capabilities.exclusive_label = true;
        capabilities
    }
    fn ways_in(&self) -> Vec<WayIn> {
        self.inner.ways_in()
    }
    fn readiness(&self, c: &Credentials) -> Readiness {
        self.inner.readiness(c)
    }
    async fn refresh_readiness(&self, c: &Credentials) {
        self.inner.refresh_readiness(c).await
    }
    fn rate_limits(&self) -> Vec<RateLimit> {
        self.inner.rate_limits()
    }
    fn devices(&self) -> Vec<OfferedDevice> {
        self.inner.devices()
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        // What drydockd waits for once the module has answered is time the operation takes too.
        let mut limits = self.inner.time_limits();
        if self.settle {
            use Operation::*;
            for limit in limits.iter_mut().filter(|limit| matches!(limit.operation, Provision | Suspend | Pause | Resume)) {
                limit.seconds = limit.seconds.saturating_add(self.wait.as_secs());
            }
            if self.stops_first {
                limits.push(TimeLimit::new(Operation::Destroy, self.wait.as_secs()));
            }
        }
        limits
    }
    async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        self.inner.prepare(r, c).await
    }
    /// The live environment of this instance the label already names, or
    /// the module's provision. An environment whose wait fails is left, and
    /// so is one taken up stopped or in an unknown state.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        let label = r.label.clone();
        let named = match self.exclusive {
            true => None,
            false => self.list(c).await?.into_iter().find(|e| r.names(e) && e.live()),
        };
        let (e, created) = match named {
            Some(e) => (e, false),
            None => match self.inner.provision(r, c).await? {
                Provisioned::Created(e) => {
                    self.observed.claimed.recover().insert(e.id.clone(), e.clone());
                    self.observed.released_now.notify_one();
                    (e, true)
                }
                Provisioned::Existing(e) => {
                    // The provision that made it may have been cut off before it answered, so the
                    // observer may not have seen it yet.
                    if self.ours(&e) && self.observed.row(&e.id).is_none() {
                        self.observed.claimed.recover().insert(e.id.clone(), e.clone());
                        self.observed.released_now.notify_one();
                    }
                    (e, false)
                }
            },
        };
        let left = |error| ProvisionFailure::made(error, &self.observed.provider, &e.id);
        let unusable = matches!(
            e.state,
            Observation::Stopped { .. } | Observation::Transitioning { phase: TransitionPhase::Stopping } | Observation::Unknown { .. }
        );
        if !created && unusable {
            return Err(left(refused(format!(
                "environment {} under label {label} is {}; destroy it to provision the label again",
                e.id,
                described(&e)
            ))));
        }
        if created || e.state != Observation::Running {
            self.observed.watch(&e.id, "provision", Settles::Running);
        }
        let e = match self.settle && (created || e.state != Observation::Running) {
            true => self.running(&e.id).await.map_err(left)?,
            false => e,
        };
        Ok(if created { Provisioned::Created(e) } else { Provisioned::Existing(e) })
    }
    /// This instance's rows. One being destroyed that claims no egress keeps
    /// what the observer holds of it: a vendor can stop answering for an
    /// environment's rules before it is gone, which is no change of them.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        let mut rows = self.inner.list(c).await?;
        rows.retain(|e| self.ours(e));
        for row in &mut rows {
            if matches!(row.state, Observation::Transitioning { phase: TransitionPhase::Destroying })
                && row.egress == Enforcement::Advisory
                && row.egress_policy.is_none()
                && let Some(held) = self.observed.held(&row.id)
            {
                (row.egress, row.egress_policy) = (held.egress, held.egress_policy);
            }
        }
        Ok(rows)
    }
    // Inspect is not owner-checked: it changes nothing, and the observer
    // inspects whatever a client asks about.
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.inner.inspect(id, c).await
    }
    /// Idempotent: absent at the vendor, or already being destroyed, is
    /// destroyed. An id the observer does not hold is still refused on a
    /// shared account.
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.guard(id)?;
        let mut result = self.inner.destroy(id, c).await;
        if self.settle && self.stops_first {
            result = self.destroy_once_stopped(id, c, result).await;
        }
        match result {
            Err(ProtocolError::NotFound { .. }) if self.idempotent => Ok(()),
            Err(busy @ ProtocolError::Unavailable { .. }) if self.idempotent => match self.inner.inspect(id, c).await {
                Err(ProtocolError::NotFound { .. }) => Ok(()),
                Ok(e) if !e.live() => Ok(()),
                // Still live, or unreadable: the vendor's busy answer is the
                // one the client can act on.
                _ => Err(busy),
            },
            result => result,
        }
    }
    async fn reach(&self, id: &str, c: &Credentials) -> Result<Reach> {
        self.guard(id)?;
        self.inner.reach(id, c).await
    }
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        self.guard(id)?;
        self.inner.relay(id, c).await
    }
}

#[async_trait::async_trait]
impl Exec for Added {
    async fn exec(&self, id: &str, request: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        let port = self.inner.operations().exec.ok_or_else(|| refused("exec is not supported"))?;
        self.guard(id)?;
        port.exec(id, request, c).await
    }
}

#[async_trait::async_trait]
impl GuestFiles for Added {
    async fn put(&self, id: &str, file: GuestFile, content: module::Content, c: &Credentials) -> Result<()> {
        let port = self.inner.operations().files.ok_or_else(|| refused("file upload is not supported"))?;
        self.guard(id)?;
        port.put(id, file, content, c).await
    }
}

#[async_trait::async_trait]
impl Mounts for Added {
    async fn attach(&self, id: &str, mount: Mount, c: &Credentials) -> Result<bool> {
        let port = self.inner.operations().mounts.ok_or_else(|| refused("attach is not supported"))?;
        self.guard(id)?;
        port.attach(id, mount, c).await
    }
    async fn detach(&self, id: &str, target: &str, c: &Credentials) -> Result<()> {
        let port = self.inner.operations().mounts.ok_or_else(|| refused("detach is not supported"))?;
        self.guard(id)?;
        port.detach(id, target, c).await
    }
}

#[async_trait::async_trait]
impl ExportOperation for Added {
    async fn export(&self, id: &str, c: &Credentials) -> Result<Export> {
        let port = self.inner.operations().export.ok_or_else(|| refused("export is not supported"))?;
        self.guard(id)?;
        port.export(id, c).await
    }
}

#[async_trait::async_trait]
impl SuspendResume for Added {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        let port = self.inner.operations().suspend_resume.ok_or_else(|| refused("suspend is not supported"))?;
        self.guard(id)?;
        // A stop that kept the disk only is not what a suspend keeps: the
        // vendor is asked, and says what it makes of it.
        let skip = self.token_is_id
            && self.already(id, |s| {
                matches!(s, Observation::Stopped { .. } | Observation::Transitioning { phase: TransitionPhase::Stopping })
                    && !matches!(s, Observation::Stopped { kept: Some(Kept::Disk), .. })
            });
        let token = if skip {
            ResumeToken { token: Secret::new(id) }
        } else {
            // Marked before the call: the vendor's event can arrive before its answer.
            self.observed.suspended.recover().entry(id.to_owned()).or_insert(Suspend::Asked);
            port.suspend(id, c).await.inspect_err(|_| {
                let mut suspended = self.observed.suspended.recover();
                if suspended.get(id) == Some(&Suspend::Asked) {
                    suspended.remove(id);
                }
            })?
        };
        let (settles, what) = self.suspend_settles();
        self.observed.watch(id, "suspend", settles);
        if self.settle {
            self.until(id, what, |s| settles.by(s)).await?;
        }
        Ok(token)
    }
    async fn resume(&self, id: &str, token: ResumeToken, c: &Credentials) -> Result<()> {
        let port = self.inner.operations().suspend_resume.ok_or_else(|| refused("resume is not supported"))?;
        self.guard(id)?;
        if !self.already(id, |s| matches!(s, Observation::Running | Observation::Transitioning { phase: TransitionPhase::Starting })) {
            port.resume(id, token, c).await?;
        }
        self.observed.suspended.recover().remove(id);
        self.observed.watch(id, "resume", Settles::Running);
        if self.settle {
            self.running(id).await?;
        }
        Ok(())
    }
}

/// A pause drydockd asks for is watched and settled like a suspend: it
/// answers, under `settle`, once drydockd observes the environment stopped.
#[async_trait::async_trait]
impl Pause for Added {
    async fn pause(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        let port = self.inner.operations().pause.ok_or_else(|| refused("pause is not supported"))?;
        self.guard(id)?;
        let token = port.pause(id, c).await?;
        self.observed.watch(id, "pause", Settles::Stopped);
        if self.settle {
            self.until(id, "stopped", |s| matches!(s, Observation::Stopped { .. })).await?;
        }
        Ok(token)
    }
}
