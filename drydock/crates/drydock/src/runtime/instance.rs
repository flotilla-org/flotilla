//! One configured provider: readiness, admission, credential rejection and budgets.
use super::*;

pub(super) struct Authentication {
    pub(super) credentials: Credentials,
    pub(super) generation: u64,
    pub(super) rejected: bool,
    pub(super) rejection_error: Option<ProtocolError>,
}
pub(super) struct Instance {
    pub(super) name: String,
    pub(super) diagnostic_secrets: Arc<Mutex<DiagnosticSecrets>>,
    pub(super) config: ProviderConfiguration,
    pub(super) provider: Arc<dyn Provider>,
    // Synchronous metadata access only; never hold this guard across await.
    pub(super) auth: Arc<Mutex<Authentication>>,
    /// The declaration checked against the module's ports when it was
    /// configured, for [`Gate::supported`] alone. Anything else reads the
    /// provider's own, which changes with what its engine states.
    pub(super) gated: Capabilities,
    pub(super) rate_limits: Vec<RateLimit>,
    pub(super) poll_waiting: Mutex<BTreeSet<String>>,
    pub(super) budget: Mutex<BTreeMap<String, VecDeque<tokio::time::Instant>>>,
    pub(super) events: EventSink,
    pub(super) ways_in: Vec<WayIn>,
    /// The relay stream this instance reads, when the installation names one.
    pub(super) relay: Option<relay::Stream>,
    /// The vendor's heartbeat, when the module declares a feed this instance reads.
    pub(super) feed: Option<Option<u64>>,
    /// On a shared account, a vendor event alone cannot say whose an
    /// environment is: the module leaves ownership to drydockd's tag check.
    pub(super) foreign_possible: bool,
    pub(super) poll_interval: std::time::Duration,
    pub(super) poll_error: Mutex<Option<ProtocolError>>,
    pub(super) credential_changes: watch::Sender<Credentials>,
    pub(super) destroyed: Mutex<BTreeMap<String, DestroyState>>,
    pub(super) lifecycle_changes: watch::Sender<u64>,
    pub(super) inspected: Mutex<BTreeMap<String, Environment>>,
    pub(super) observation_generation: Mutex<u64>,
    pub(super) egress_measured_at: Mutex<BTreeMap<String, tokio::time::Instant>>,
    pub(super) request_timeout: std::time::Duration,
    /// The observer's view of this provider, as drydockd's waits read it.
    pub(super) observed: Arc<Observed>,
    /// The labels being provisioned, when the module does not hold them. A
    /// provision waits for its label before its call's deadline starts.
    pub(super) labels: Option<semantics::Labels>,
}
#[derive(Default)]
pub(super) struct DestroyState {
    pub(super) pending: usize,
    pub(super) confirmed: bool,
}
pub(super) struct DestroyAttempt {
    pub(super) instance: Arc<Instance>,
    pub(super) id: String,
    pub(super) active: bool,
}
impl DestroyAttempt {
    pub(super) fn begin(instance: Arc<Instance>, id: String) -> Self {
        instance.destroyed.recover().entry(id.clone()).or_default().pending += 1;
        Self { instance, id, active: true }
    }
    pub(super) fn finish(&mut self, confirmed: bool) {
        if !self.active {
            return;
        }
        let mut states = self.instance.destroyed.recover();
        if let Some(state) = states.get_mut(&self.id) {
            state.pending -= 1;
            state.confirmed |= confirmed;
            if state.pending == 0 && !state.confirmed {
                states.remove(&self.id);
            }
        }
        self.active = false;
        drop(states);
        self.instance.lifecycle_changes.send_modify(|generation| *generation += 1);
        self.instance.observed.released_now.notify_one();
    }
}
impl Drop for DestroyAttempt {
    fn drop(&mut self) {
        self.finish(false);
    }
}
#[derive(Clone, Copy)]
pub(super) enum Gate {
    Prepare,
    Provision,
    List,
    Inspect,
    Destroy,
    Reach,
    Relay,
    Suspend,
    Pause,
    Resume,
    Export,
    Exec,
    Files,
    PushAccess,
    Usage,
    Quota,
    Stream,
    Mounts,
    Feed,
    Journal,
}
impl Gate {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::Provision => "provision",
            Self::List => "list",
            Self::Inspect => "inspect",
            Self::Destroy => "destroy",
            Self::Reach => "reach",
            Self::Relay => "relay",
            Self::Suspend => "suspend",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Export => "export",
            Self::Exec => "exec",
            Self::Files => "files",
            Self::PushAccess => "push_access",
            Self::Usage => "usage",
            Self::Quota => "quota",
            Self::Stream => "stream",
            Self::Mounts => "mounts",
            Self::Feed => "feed",
            Self::Journal => "journal",
        }
    }
    /// What a [`TimeLimit`] calls it; none for one that has an ordinary call's time.
    fn operation(self) -> Option<Operation> {
        match self {
            Self::Prepare => Some(Operation::Prepare),
            Self::Provision => Some(Operation::Provision),
            Self::Destroy => Some(Operation::Destroy),
            Self::Reach => Some(Operation::Reach),
            Self::Suspend => Some(Operation::Suspend),
            Self::Pause => Some(Operation::Pause),
            Self::Resume => Some(Operation::Resume),
            Self::Export => Some(Operation::Export),
            Self::Files => Some(Operation::Files),
            _ => None,
        }
    }
    /// Calls whose interruption can leave vendor side effects.
    fn mutates(self) -> bool {
        matches!(
            self,
            Self::Prepare
                | Self::Provision
                | Self::Destroy
                | Self::Suspend
                | Self::Pause
                | Self::Resume
                | Self::Export
                | Self::Exec
                | Self::Files
                | Self::Mounts
        )
    }
    fn supported(self, c: &Capabilities) -> bool {
        match self {
            Self::Prepare | Self::Provision | Self::List | Self::Inspect | Self::Destroy | Self::Reach | Self::Relay => true,
            Self::Suspend | Self::Resume => c.suspend_resume,
            Self::Pause => c.pause,
            Self::Export => c.export,
            Self::Exec => c.fallback_runner,
            // The port itself is the declaration.
            Self::Files | Self::PushAccess | Self::Feed | Self::Journal => true,
            Self::Usage => c.usage,
            Self::Quota => c.quota,
            Self::Stream => !c.carries.is_empty(),
            Self::Mounts => c.attaches_running(),
        }
    }
}
pub(super) struct Availability {
    pub(super) readiness: Readiness,
    pub(super) may_call: bool,
}
/// Whether `provider` may be called with the credential drydockd holds.
pub(super) fn availability(provider: &dyn Provider, auth: &Authentication) -> Availability {
    if auth.rejected {
        let reason = auth.rejection_error.as_ref().map(ToString::to_string).unwrap_or_else(|| "credential rejected".into());
        return Availability { readiness: Readiness::MissingCredential { reason }, may_call: false };
    }
    let readiness = provider.readiness(&auth.credentials);
    Availability { may_call: matches!(readiness, Readiness::Ready), readiness }
}
impl Instance {
    // All callers, hello and refresh use this single derivation. Rejection is
    // sticky until a new credential generation.
    pub(super) fn availability(&self, auth: &Authentication) -> Availability {
        availability(&*self.provider, auth)
    }
    pub(super) fn readiness(&self, auth: &Authentication) -> Readiness {
        self.availability(auth).readiness
    }
    pub(super) fn ready(&self) -> Result<()> {
        let auth = self.auth.recover();
        if matches!(self.readiness(&auth), Readiness::Ready) {
            Ok(())
        } else {
            if auth.rejected
                && let Some(error @ ProtocolError::CredentialRejected { .. }) = self.poll_error.recover().clone()
            {
                return Err(error);
            }
            Err(ProtocolError::unavailable("provider is not ready; inspect hello", None))
        }
    }

    // Instance owns the deadlines of the calls it makes. A readiness probe
    // that overruns keeps the last reported readiness.
    pub(super) async fn refresh_readiness(&self) {
        let credentials = self.auth.recover().credentials.clone();
        self.refresh_readiness_with(&credentials).await;
    }
    async fn refresh_readiness_with(&self, credentials: &Credentials) {
        let _ = tokio::time::timeout(self.request_timeout, self.provider.refresh_readiness(credentials)).await;
    }
    /// How long a call of `operation` may take. What the module declares is its
    /// own long step's; an ordinary call's time is added for the rest.
    fn deadline(&self, operation: Option<Operation>) -> std::time::Duration {
        let Some(operation) = operation else { return self.request_timeout };
        let declared = self
            .provider
            .time_limits()
            .into_iter()
            .map(|limit| TimeLimit { seconds: limit.seconds.saturating_add(self.request_timeout.as_secs()), ..limit });
        time_limit(&declared.collect::<Vec<_>>(), operation).map_or(self.request_timeout, |limit| limit.max(self.request_timeout))
    }
    /// The deadline of each operation a client must hear the end of, so that it
    /// waits longer.
    pub(super) fn time_limits(&self) -> Vec<TimeLimit> {
        Operation::ALL.map(|operation| TimeLimit::new(operation, self.deadline(Some(operation)).as_secs())).into()
    }
    /// An ordinary call ends at its deadline; the provider outcome is then unknown.
    /// Calls are never retried here: an `Unavailable` mutation may have happened.
    /// A `credential` is used instead of the held one, for this call only: it
    /// neither needs nor changes the held credential's admission state.
    pub(super) async fn call<T, E, F, Fut>(&self, gate: Gate, credential: Option<Secret>, f: F) -> std::result::Result<T, E>
    where
        T: Send,
        E: Failure,
        F: FnOnce(Arc<dyn Provider>, Credentials) -> Fut + Send,
        Fut: std::future::Future<Output = std::result::Result<T, E>> + Send,
    {
        use tracing::Instrument;
        let deadline = self.deadline(gate.operation());
        tokio::time::timeout(deadline, self.call_with_budget(gate, false, credential, f))
            .instrument(tracing::info_span!("provider_route", provider = %self.name, route = gate.name()))
            .await
            .unwrap_or_else(|_| {
                let unknown = if gate.mutates() { "; the provider outcome is unknown" } else { "" };
                let reason = format!("{} timed out after {}s{unknown}", gate.name(), deadline.as_secs());
                Err(E::timed_out(ProtocolError::unavailable(reason, None)))
            })
    }
    /// Resolve readiness, gate cached capabilities, enforce declared budgets, invoke,
    /// and update credential rejection state once for every route and host poll.
    pub(super) async fn call_with_budget<T, E, F, Fut>(
        &self,
        gate: Gate,
        poll: bool,
        credential: Option<Secret>,
        f: F,
    ) -> std::result::Result<T, E>
    where
        T: Send,
        E: Failure,
        F: FnOnce(Arc<dyn Provider>, Credentials) -> Fut + Send,
        Fut: std::future::Future<Output = std::result::Result<T, E>> + Send,
    {
        let (credentials, generation) = match credential {
            Some(value) => {
                let credentials = Credentials::new(Some(value));
                self.refresh_readiness_with(&credentials).await;
                let readiness = self.provider.readiness(&credentials);
                if !matches!(readiness, Readiness::Ready) {
                    let reason = format!("provider is not ready: {readiness}");
                    return Err(self
                        .diagnostic_error_for_token(ProtocolError::unavailable(reason, None), gate.name(), credentials.token())
                        .into());
                }
                (credentials, None)
            }
            None => {
                self.refresh_readiness().await;
                let auth = self.auth.recover();
                // Routes and polls use exactly the same admission gate.
                // A pending observation reservation can safely survive unready time:
                // no route can resume while polling remains disabled by readiness.
                let availability = self.availability(&auth);
                if !availability.may_call {
                    if let Some(error) = auth.rejection_error.as_ref().filter(|_| auth.rejected) {
                        // Already masked and contextualized at the original failure.
                        return Err(error.clone().into());
                    }
                    let reason = format!("provider is not ready: {}", availability.readiness);
                    return Err(self.diagnostic_error(ProtocolError::unavailable(reason, None), gate.name()).into());
                }
                (auth.credentials.clone(), Some(auth.generation))
            }
        };
        if !gate.supported(&self.gated) {
            return Err(refused("operation capability not declared").into());
        }
        self.reserve(gate.name(), poll)?;
        let call_token = credentials.token().cloned();
        // Nothing awaits between the provider's result and `finish_call`, so an
        // outer deadline drops only a call with no result yet; one that returned
        // (including CredentialRejected) is always recorded in the same poll.
        let result = f(self.provider.clone(), credentials)
            .await
            .map_err(|error| error.map(|error| self.diagnostic_error_for_token(error, gate.name(), call_token.as_ref())));
        if let Err(error) = &result {
            let error = error.error();
            tracing::warn!(provider = %self.name, route = gate.name(), error_class = error.class(), error = %error, "provider call failed");
        }
        if let Some(generation) = generation {
            self.finish_call(generation, poll, gate.name(), &result);
        }
        result
    }
    pub(super) fn finish_call<T, E: Failure>(&self, generation: u64, poll: bool, operation: &str, result: &std::result::Result<T, E>) {
        let result = result.as_ref().map_err(Failure::error);
        let mut auth = self.auth.recover();
        let before = self.readiness(&auth);
        if auth.generation == generation {
            if poll {
                *self.poll_error.recover() = result.err().cloned();
            }
            if matches!(result, Err(ProtocolError::CredentialRejected { .. })) {
                auth.rejection_error = result.err().cloned();
                auth.rejected = true;
                auth.generation += 1; // invalidate every call started before this rejection
            }
        }
        let after = self.readiness(&auth);
        if before != after {
            tracing::info!(provider = %self.name, route = operation, readiness = readiness_status(&after), "provider readiness changed");
        }
    }
    pub(super) fn diagnostic_error(&self, error: ProtocolError, operation: &str) -> ProtocolError {
        self.diagnostic_error_for_token(error, operation, None)
    }
    pub(super) fn diagnostic_error_for_token(&self, error: ProtocolError, operation: &str, token: Option<&Secret>) -> ProtocolError {
        let (mut masker, missing_token) = {
            let secrets = self.diagnostic_secrets.recover();
            (secrets.masker.clone(), token.filter(|token| !secrets.contains(token)))
        };
        if let Some(token) = missing_token {
            // A long-running call may outlive the recent-generation window.
            Arc::make_mut(&mut masker).remember(token.expose());
        }
        masker.context(error, &self.name, operation)
    }

    fn longest_window(&self, operation: &str) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.rate_limits.iter().filter(|r| r.operation == operation).map(|r| r.period_seconds).max().unwrap_or(0),
        )
    }
    pub(super) fn reserve(&self, operation: &'static str, poll: bool) -> Result<()> {
        let mut budget = self.budget.recover();
        let mut waiting = self.poll_waiting.recover();
        let now = tokio::time::Instant::now();
        let limits: Vec<_> = self.rate_limits.iter().filter(|r| r.operation == operation || r.operation == "*").collect();
        for limit in &limits {
            let longest = self.longest_window(&limit.operation);
            if !poll && limit.requests == 1 && waiting.contains(&limit.operation) {
                return Err(ProtocolError::RateLimited {
                    reason: "slot reserved for pending observation".into(),
                    retry_after: Some(limit.period_seconds),
                });
            }
            if poll {
                let window = std::time::Duration::from_secs(limit.period_seconds);
                let times = budget.entry(format!("poll:{}", limit.operation)).or_default();
                times.retain(|at| now.duration_since(*at) < longest);
                if times.iter().filter(|at| now.duration_since(**at) < window).count() >= (limit.requests / 2).max(1) as usize {
                    return Err(ProtocolError::RateLimited {
                        reason: "observation share exhausted".into(),
                        retry_after: Some(limit.period_seconds),
                    });
                }
            }
            let times = budget.entry(limit.operation.clone()).or_default();
            while times.front().is_some_and(|at| now.duration_since(*at) >= longest) {
                times.pop_front();
            }
            let window = std::time::Duration::from_secs(limit.period_seconds);
            let active: Vec<_> = times.iter().filter(|at| now.duration_since(**at) < window).collect();
            if active.len() >= limit.requests as usize {
                if poll && limit.requests == 1 {
                    waiting.insert(limit.operation.clone());
                }
                let remaining = window.saturating_sub(now.duration_since(*active[0]));
                return Err(ProtocolError::RateLimited {
                    reason: "declared provider rate limit".into(),
                    retry_after: Some(remaining.as_secs().saturating_add(1)),
                });
            }
        }
        let scopes: BTreeSet<_> = limits.iter().map(|limit| limit.operation.clone()).collect();
        for scope in scopes {
            if poll {
                waiting.remove(&scope);
                budget.entry(format!("poll:{scope}")).or_default().push_back(now);
            }
            budget.entry(scope).or_default().push_back(now);
        }
        Ok(())
    }
}

// A module violating stable port declarations must produce a typed request
// refusal rather than panic after the cached capability gate has admitted it.
pub(super) fn operation_port<T: ?Sized>(port: Option<&T>) -> Result<&T> {
    port.ok_or_else(|| refused("operation port unavailable"))
}

/// A call's failure: a protocol error, or a provision's, which says what it
/// left at the vendor.
pub(super) trait Failure: From<ProtocolError> + Send {
    fn error(&self) -> &ProtocolError;
    fn map(self, f: impl FnOnce(ProtocolError) -> ProtocolError) -> Self;
    /// The call outlived its deadline, with no answer.
    fn timed_out(error: ProtocolError) -> Self {
        error.into()
    }
}
impl Failure for ProtocolError {
    fn error(&self) -> &ProtocolError {
        self
    }
    fn map(self, f: impl FnOnce(ProtocolError) -> ProtocolError) -> Self {
        f(self)
    }
}
impl Failure for ProvisionFailure {
    fn error(&self) -> &ProtocolError {
        &self.error
    }
    fn map(self, f: impl FnOnce(ProtocolError) -> ProtocolError) -> Self {
        Self { error: f(self.error), left: self.left }
    }
    fn timed_out(error: ProtocolError) -> Self {
        Self::unknown(error)
    }
}
