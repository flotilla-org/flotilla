//! What one caller has of drydockd: its own environments, on every route.
//! Another caller's answer as absent ones do.
//!
//! Who made an environment is read from the environment itself, where its
//! module recorded it, so it outlives drydockd. An environment nobody is
//! recorded for is the local caller's ([`Caller::owns`]), and an instance
//! carried into an environment is that environment's caller's.
use super::*;
use crate::api::{Provisioned, Served};
use futures::StreamExt;

#[derive(Clone)]
pub(super) struct Scoped {
    pub(super) daemon: Daemon,
    pub(super) caller: Caller,
}

/// The caller each environment was made for, by its instance and id. An id is
/// never another caller's later, so what was read once stays right.
#[derive(Default)]
pub(super) struct Owners(std::sync::Mutex<BTreeMap<String, BTreeMap<String, Option<Caller>>>>);
impl Owners {
    fn of(&self, provider: &str, id: &str) -> Option<Option<Caller>> {
        self.0.lock().unwrap().get(provider)?.get(id).cloned()
    }
    fn saw(&self, provider: &str, row: &Environment) {
        self.0.lock().unwrap().entry(provider.to_owned()).or_default().insert(row.id.clone(), row.caller.clone());
    }
    /// A complete list: what is in none is forgotten.
    fn listed(&self, provider: &str, rows: &[Environment]) {
        let rows = rows.iter().map(|row| (row.id.clone(), row.caller.clone())).collect();
        self.0.lock().unwrap().insert(provider.to_owned(), rows);
    }
    pub(super) fn forget(&self, provider: &str) {
        self.0.lock().unwrap().remove(provider);
    }
    fn destroyed(&self, provider: &str, id: &str) {
        if let Some(held) = self.0.lock().unwrap().get_mut(provider) {
            held.remove(id);
        }
    }
}

fn no_environment() -> Error {
    Error::Protocol(ProtocolError::NotFound { reason: "unknown environment".into(), missing: Some(Missing::Environment) })
}

impl Scoped {
    /// The API and the caller this request is served with.
    pub(super) fn serve(self, request: &mut Request) {
        request.extensions_mut().insert(Served(Arc::new(self.clone())));
        request.extensions_mut().insert(self);
    }
    /// An instance carried into another caller's environment is unknown.
    fn sees(&self, provider: &str) -> bool {
        let carriage = self.daemon.carrier(provider).and_then(|c| c.carriage.clone());
        carriage.is_none_or(|carriage| self.caller.owns(carriage.caller.as_ref()))
    }
    fn instance(&self, provider: &str) -> Result<&Daemon, Error> {
        if self.sees(provider) { Ok(&self.daemon) } else { Err(Error::Protocol(ProtocolError::unknown_provider())) }
    }
    /// The daemon, for an operation on `id`, unless `id` is another caller's.
    /// One the vendor does not hold is the operation's own to answer.
    async fn environment(&self, provider: &str, id: &str) -> Result<&Daemon, Error> {
        let daemon = self.instance(provider)?;
        let made_for = match daemon.owners.of(provider, id) {
            Some(caller) => caller,
            None => match ProviderApi::inspect(daemon, provider, id).await {
                Ok(row) => {
                    daemon.owners.saw(provider, &row);
                    row.caller
                }
                Err(Error::Protocol(ProtocolError::NotFound { .. })) => return Ok(daemon),
                Err(error) => return Err(error),
            },
        };
        if self.caller.owns(made_for.as_ref()) { Ok(daemon) } else { Err(no_environment()) }
    }
    pub(super) async fn prepare(&self, provider: &str, options: &LaunchOptions) -> Result<Prepared, Error> {
        Ok(self.instance(provider)?.prepare(provider, options).await?.0)
    }
    pub(super) async fn launch(&self, provider: &str, options: &LaunchOptions) -> Result<Environment, ProvisionError> {
        self.instance(provider)?.launch_for(provider, options, self.caller.clone()).await
    }
    pub(super) async fn shell(&self, provider: &str, id: &str) -> Result<crate::shell::Session, Error> {
        self.environment(provider, id).await?.shell(provider, id).await
    }
    /// `record` as this caller may see it.
    fn shown(&self, record: ObserveRecord) -> Option<ObserveRecord> {
        match record {
            ObserveRecord::Event { event } => {
                (self.caller.owns(event.caller.as_ref()) && self.sees(&event.provider)).then_some(ObserveRecord::Event { event })
            }
            ObserveRecord::Snapshot { cursor, mut environments, mut unavailable_providers } => {
                environments.retain(|row| self.caller.owns(row.caller.as_ref()) && self.sees(&row.provider));
                unavailable_providers.retain(|name, _| self.sees(name));
                Some(ObserveRecord::Snapshot { cursor, environments, unavailable_providers })
            }
        }
    }
}

#[async_trait::async_trait]
impl ProviderApi for Scoped {
    async fn hello(&self) -> Result<Hello, Error> {
        Ok(self.daemon.hello())
    }
    async fn configure(&self, update: crate::api::ConfigUpdate) -> Result<(), Error> {
        self.daemon.configure(update).await
    }
    async fn providers(&self) -> Result<Vec<ProviderDeclaration>, Error> {
        Ok(self.daemon.providers().into_iter().filter(|d| self.sees(&d.provider)).collect())
    }
    async fn provider(&self, p: &str) -> Result<ProviderDeclaration, Error> {
        self.instance(p)?.provider(p).await
    }
    async fn credential(&self, p: &str, value: Secret) -> Result<(), Error> {
        self.instance(p)?.credential(p, value).await
    }
    fn with_credential(&self, credential: Secret) -> Arc<dyn ProviderApi> {
        let daemon = Daemon { inner: self.daemon.inner.clone(), credential: Some(credential) };
        Arc::new(Self { daemon, caller: self.caller.clone() })
    }
    async fn observe(&self, since: Option<&str>) -> Result<crate::api::ObservationStream, Error> {
        let (scope, records) = (self.clone(), self.daemon.observation_stream(since));
        Ok(Box::pin(records.filter_map(move |record| std::future::ready(record.map(|record| scope.shown(record)).transpose()))))
    }
    async fn prepare(&self, p: &str, request: &PrepareRequest) -> Result<Prepared, Error> {
        ProviderApi::prepare(self.instance(p)?, p, request).await
    }
    async fn provision(&self, p: &str, request: &ProvisionRequest) -> Result<Provisioned<Environment>, ProvisionError> {
        if request.caller.is_some() {
            return Err(launch::refused("a request states no caller: drydockd takes it from the connection").into());
        }
        let request = ProvisionRequest { caller: Some(self.caller.clone()), ..request.clone() };
        self.instance(p)?.provision(p, &request).await
    }
    async fn list(&self, p: &str) -> Result<Vec<Environment>, Error> {
        let mut rows = self.instance(p)?.list(p).await?;
        self.daemon.owners.listed(p, &rows);
        rows.retain(|row| self.caller.owns(row.caller.as_ref()));
        Ok(rows)
    }
    async fn inspect(&self, p: &str, id: &str) -> Result<Environment, Error> {
        let row = self.instance(p)?.inspect(p, id).await?;
        self.daemon.owners.saw(p, &row);
        if self.caller.owns(row.caller.as_ref()) { Ok(row) } else { Err(no_environment()) }
    }
    async fn destroy(&self, p: &str, id: &str) -> Result<(), Error> {
        self.environment(p, id).await?.destroy(p, id).await?;
        self.daemon.owners.destroyed(p, id);
        Ok(())
    }
    async fn reach(&self, p: &str, id: &str) -> Result<Reach, Error> {
        self.environment(p, id).await?.reach(p, id).await
    }
    async fn suspend(&self, p: &str, id: &str) -> Result<ResumeToken, Error> {
        self.environment(p, id).await?.suspend(p, id).await
    }
    async fn pause(&self, p: &str, id: &str) -> Result<ResumeToken, Error> {
        self.environment(p, id).await?.pause(p, id).await
    }
    async fn resume(&self, p: &str, id: &str, token: &ResumeToken) -> Result<(), Error> {
        self.environment(p, id).await?.resume(p, id, token).await
    }
    async fn export(&self, p: &str, id: &str) -> Result<Export, Error> {
        self.environment(p, id).await?.export(p, id).await
    }
    async fn quota(&self, p: &str) -> Result<Quota, Error> {
        self.instance(p)?.quota(p).await
    }
    async fn usage(&self, p: &str, period: &Period) -> Result<Usage, Error> {
        self.instance(p)?.usage(p, period).await
    }
    async fn relay(&self, p: &str, id: &str) -> Result<rigging_stream::ByteStream, Error> {
        self.environment(p, id).await?.relay(p, id).await
    }
    async fn exec(&self, p: &str, id: &str, command: &ExecRequest) -> Result<rigging_stream::ByteStream, Error> {
        self.environment(p, id).await?.exec(p, id, command).await
    }
    async fn put_file(&self, p: &str, id: &str, file: &GuestFile, bytes: bytes::Bytes) -> Result<(), Error> {
        self.environment(p, id).await?.put_file(p, id, file, bytes).await
    }
    async fn attach(&self, p: &str, id: &str, mount: &Mount) -> Result<Provisioned<Mount>, Error> {
        self.environment(p, id).await?.attach(p, id, mount).await
    }
    async fn detach(&self, p: &str, id: &str, target: &str) -> Result<(), Error> {
        self.environment(p, id).await?.detach(p, id, target).await
    }
    async fn push_access(&self, p: &str) -> Result<PushAccess, Error> {
        self.instance(p)?.push_access(p).await
    }
    /// The name is refused while another caller's instance has it, which a
    /// client learns from no list of its own.
    async fn put_provider(&self, name: &str, body: &Carry) -> Result<Provisioned<ProviderDeclaration>, ProvisionError> {
        if !self.sees(name) {
            return Err(launch::refused(format!("the name {name} is taken; carry the instance under another")).into());
        }
        if let Some(environment) = &body.parent.environment {
            self.environment(&body.parent.instance, environment).await?;
        }
        self.daemon.carry(name, body, Some(self.caller.clone())).await
    }
    async fn remove_provider(&self, name: &str) -> Result<(), Error> {
        // Removing an absent instance succeeds.
        if self.sees(name) { self.daemon.uncarry(name).await } else { Ok(()) }
    }
    async fn put_service(&self, p: &str, id: &str, name: &str, service: &Service) -> Result<Provisioned<ServiceInfo>, Error> {
        self.environment(p, id).await?.put_service(p, id, name, service).await
    }
    async fn service(&self, p: &str, id: &str, name: &str) -> Result<ServiceInfo, Error> {
        self.environment(p, id).await?.service(p, id, name).await
    }
    async fn services(&self, p: &str, id: &str) -> Result<Vec<ServiceInfo>, Error> {
        self.environment(p, id).await?.services(p, id).await
    }
    async fn remove_service(&self, p: &str, id: &str, name: &str, grace_ms: Option<u64>) -> Result<ServiceInfo, Error> {
        self.environment(p, id).await?.remove_service(p, id, name, grace_ms).await
    }
    async fn put_inward(&self, p: &str, id: &str, name: &str, request: &InwardRequest) -> Result<Exposed<Inward>, Error> {
        self.environment(p, id).await?.put_inward(p, id, name, request).await
    }
    async fn inward(&self, p: &str, id: &str, name: &str) -> Result<Inward, Error> {
        self.environment(p, id).await?.inward(p, id, name).await
    }
    async fn inwards(&self, p: &str, id: &str) -> Result<Vec<Inward>, Error> {
        self.environment(p, id).await?.inwards(p, id).await
    }
    async fn remove_inward(&self, p: &str, id: &str, name: &str) -> Result<(), Error> {
        self.environment(p, id).await?.remove_inward(p, id, name).await
    }
    async fn put_outward(&self, p: &str, id: &str, name: &str, request: &OutwardRequest) -> Result<Exposed<Outward>, Error> {
        self.environment(p, id).await?.put_outward(p, id, name, request).await
    }
    async fn outward(&self, p: &str, id: &str, name: &str) -> Result<Outward, Error> {
        self.environment(p, id).await?.outward(p, id, name).await
    }
    async fn outwards(&self, p: &str, id: &str) -> Result<Vec<Outward>, Error> {
        self.environment(p, id).await?.outwards(p, id).await
    }
    async fn remove_outward(&self, p: &str, id: &str, name: &str) -> Result<(), Error> {
        self.environment(p, id).await?.remove_outward(p, id, name).await
    }
    async fn put_egress(&self, p: &str, id: &str, request: &EgressCaptureRequest) -> Result<EgressCapture, Error> {
        self.environment(p, id).await?.put_egress(p, id, request).await
    }
    async fn egress(&self, p: &str, id: &str) -> Result<EgressCapture, Error> {
        self.environment(p, id).await?.egress(p, id).await
    }
    async fn remove_egress(&self, p: &str, id: &str) -> Result<(), Error> {
        self.environment(p, id).await?.remove_egress(p, id).await
    }
}
