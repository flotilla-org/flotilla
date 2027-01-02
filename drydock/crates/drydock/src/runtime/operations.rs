//! Typed provider operations: the single implementation of server policy.
use super::*;
use crate::{
    api::{ConfigUpdate, ObservationStream, ProviderApi, Provisioned},
    client::{Error, ProvisionError},
};
use module::{
    ByteStream, check_mount,
    egress::{normal_cidr, normal_host},
    prepare_for_platform,
};
type ApiResult<T> = std::result::Result<T, Error>;

/// A request's destinations as every module receives them: host names
/// lowercase with no final dot, an IPv4 literal host as its /32, and IPv4
/// CIDRs with their host bits cleared.
fn normal(egress: &EgressRequest) -> EgressRequest {
    let EgressRequest::DenyAll { direct } = egress else { return egress.clone() };
    let host = |host: &HostAddress| -> HostAddress { normal_host(host.as_str()).parse().expect("a host stays one in lowercase") };
    let cidr = |cidr: &str| normal_cidr(cidr).map(|cidr| cidr.parse::<Cidr>().expect("an IPv4 CIDR"));
    let direct = direct
        .iter()
        .map(|destination| match destination {
            Destination::Host { host: name } => {
                let name = host(name);
                cidr(name.as_str()).map_or(Destination::Host { host: name }, |cidr| Destination::Cidr { cidr })
            }
            Destination::HostPort { host: name, port } => Destination::HostPort { host: host(name), port: *port },
            Destination::Cidr { cidr: given } => Destination::Cidr { cidr: cidr(given.as_str()).unwrap_or(given.clone()) },
        })
        .collect();
    EgressRequest::DenyAll { direct }
}

impl Runtime {
    fn declaration(&self, name: &str, i: &Instance, masker: &DiagnosticMasker) -> ProviderDeclaration {
        // Readiness first: a refresh in between then never shows a provider
        // ready with the capabilities it had before.
        let readiness = mask_readiness(i.readiness(&i.auth.recover()), masker);
        ProviderDeclaration {
            provider: name.to_owned(),
            module: i.config.module.clone(),
            capabilities: i.provider.capabilities(),
            readiness,
            rate_limits: i.rate_limits.clone(),
            time_limits: i.time_limits(),
            ports: i.provider.operations().into(),
            ways_in: Some(i.ways_in.clone()),
            endpoint: i.config.endpoint.clone(),
            parent: None,
            storage_host: i.config.storage_host.clone(),
            devices: i.provider.devices(),
            device_choices: None,
            overcommit: None,
        }
    }
}

#[async_trait::async_trait]
impl ProviderApi for Runtime {
    async fn hello(&self) -> ApiResult<Hello> {
        let registry = self.registry.recover().clone();
        Ok(Hello {
            protocol_version: PROTOCOL_VERSION.into(),
            host_version: env!("CARGO_PKG_VERSION").into(),
            loadable_modules: registry
                .iter()
                .map(|(name, module)| LoadableModule {
                    name: name.clone(),
                    version: module.version().into(),
                    smallest_size: module.smallest_size(),
                    takes_endpoint: module.takes_endpoint(),
                    recipe: module.recipe(),
                })
                .collect(),
            publication: None,
            tells_declarations: false,
        })
    }
    async fn configure(&self, update: ConfigUpdate) -> ApiResult<()> {
        Ok(Runtime::configure(self, update).await?)
    }
    async fn providers(&self) -> ApiResult<Vec<ProviderDeclaration>> {
        let instances: Vec<_> = self.config.read().await.providers.clone().into_iter().collect();
        futures::future::join_all(instances.iter().map(|(_, instance)| instance.refresh_readiness())).await;
        let masker = self.diagnostic_secrets.recover().masker.clone();
        Ok(instances.iter().map(|(name, i)| self.declaration(name, i, &masker)).collect())
    }
    async fn provider(&self, p: &str) -> ApiResult<ProviderDeclaration> {
        let instance = self.instance(p).await?;
        instance.refresh_readiness().await;
        let masker = self.diagnostic_secrets.recover().masker.clone();
        Ok(self.declaration(p, &instance, &masker))
    }
    async fn credential(&self, p: &str, value: Secret) -> ApiResult<()> {
        Ok(Runtime::credential(self, p, value).await?)
    }
    fn with_credential(&self, credential: Secret) -> Arc<dyn ProviderApi> {
        Arc::new(self.credentialed(Some(credential)))
    }
    async fn observe(&self, since: Option<&str>) -> ApiResult<ObservationStream> {
        Ok(self.observation(since).await?)
    }
    async fn prepare(&self, p: &str, r: &PrepareRequest) -> ApiResult<Prepared> {
        let r = r.clone();
        Ok(self
            .instance(p)
            .await?
            .call(Gate::Prepare, self.credential.clone(), |p, c| async move { prepare_for_platform(&*p, r, &c).await })
            .await?)
    }
    async fn provision(&self, p: &str, r: &ProvisionRequest) -> std::result::Result<Provisioned<Environment>, ProvisionError> {
        if r.prepared.provider != p {
            return Err(refused("invalid size, label or prepared provider").into());
        }
        let instance = self.instance(p).await?;
        let capabilities = instance.provider.capabilities();
        for (n, mount) in r.mounts.iter().enumerate() {
            check_mount(&capabilities, mount, Attach::Provision)?;
            if r.mounts[..n].iter().any(|m| m.target == mount.target) {
                return Err(refused(format!("two mounts at {}", mount.target)).into());
            }
        }
        let r = ProvisionRequest { egress: normal(&r.egress), ..r.clone() };
        let _held = match &instance.labels {
            Some(labels) => Some(labels.hold(r.holder()).await),
            None => None,
        };
        let generation = *instance.observation_generation.recover();
        let result = instance.call(Gate::Provision, self.credential.clone(), |p, c| async move { p.provision(r, &c).await }).await?;
        let (Provisioned::Created(row) | Provisioned::Existing(row)) = &result;
        cache_observation(&instance, row, generation);
        Ok(result)
    }
    async fn list(&self, p: &str) -> ApiResult<Vec<Environment>> {
        let instance = self.instance(p).await?;
        let generation = *instance.observation_generation.recover();
        let mut rows = instance.call(Gate::List, self.credential.clone(), |p, c| async move { p.list(&c).await }).await?;
        carry_egress(&instance, &mut rows, generation);
        Ok(rows)
    }
    async fn inspect(&self, p: &str, id: &str) -> ApiResult<Environment> {
        let instance = self.instance(p).await?;
        let generation = *instance.observation_generation.recover();
        let id = id.to_owned();
        let row = instance.call(Gate::Inspect, self.credential.clone(), |p, c| async move { p.inspect(&id, &c).await }).await?;
        cache_observation(&instance, &row, generation);
        Ok(row)
    }
    async fn destroy(&self, p: &str, id: &str) -> ApiResult<()> {
        let instance = self.instance(p).await?;
        let mut attempt = DestroyAttempt::begin(instance.clone(), id.to_owned());
        let target = id.to_owned();
        let result = instance.call(Gate::Destroy, self.credential.clone(), |p, c| async move { p.destroy(&target, &c).await }).await;
        attempt.finish(result.is_ok());
        result?;
        // Watched once the destroy is confirmed, so the list that settles it
        // also attributes the destruction to the request.
        instance.observed.watch(id, "destroy", semantics::Settles::Gone);
        evict_observation(&instance, id);
        Ok(())
    }
    async fn reach(&self, p: &str, id: &str) -> ApiResult<Reach> {
        let target = id.to_owned();
        Ok(self.instance(p).await?.call(Gate::Reach, self.credential.clone(), |p, c| async move { p.reach(&target, &c).await }).await?)
    }
    async fn suspend(&self, p: &str, id: &str) -> ApiResult<ResumeToken> {
        let id = id.to_owned();
        let instance = self.instance(p).await?;
        Ok(instance
            .call(Gate::Suspend, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().suspend_resume)?.suspend(&id, &c).await
            })
            .await?)
    }
    async fn pause(&self, p: &str, id: &str) -> ApiResult<ResumeToken> {
        let id = id.to_owned();
        let instance = self.instance(p).await?;
        Ok(instance
            .call(Gate::Pause, self.credential.clone(), |p, c| async move { operation_port(p.operations().pause)?.pause(&id, &c).await })
            .await?)
    }
    async fn resume(&self, p: &str, id: &str, token: &ResumeToken) -> ApiResult<()> {
        let instance = self.instance(p).await?;
        let generation = *instance.observation_generation.recover();
        let (target, token) = (id.to_owned(), token.clone());
        instance
            .call(Gate::Resume, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().suspend_resume)?.resume(&target, token, &c).await
            })
            .await?;
        // The resume happened. A failed cache refresh is left for the observer.
        let target = id.to_owned();
        match instance.call(Gate::Inspect, self.credential.clone(), |p, c| async move { p.inspect(&target, &c).await }).await {
            Ok(row) => cache_observation(&instance, &row, generation),
            Err(error) => tracing::warn!(provider = %p, environment = %id, %error, "post-resume inspect failed"),
        }
        Ok(())
    }
    async fn export(&self, p: &str, id: &str) -> ApiResult<Export> {
        let id = id.to_owned();
        let instance = self.instance(p).await?;
        Ok(instance
            .call(Gate::Export, self.credential.clone(), |p, c| async move { operation_port(p.operations().export)?.export(&id, &c).await })
            .await?)
    }
    async fn quota(&self, p: &str) -> ApiResult<Quota> {
        Ok(self
            .instance(p)
            .await?
            .call(Gate::Quota, self.credential.clone(), |p, c| async move { operation_port(p.operations().quota)?.quota(&c).await })
            .await?)
    }
    async fn usage(&self, p: &str, period: &Period) -> ApiResult<Usage> {
        let period = period.clone();
        let instance = self.instance(p).await?;
        Ok(instance
            .call(Gate::Usage, self.credential.clone(), |p, c| async move { operation_port(p.operations().usage)?.usage(period, &c).await })
            .await?)
    }
    async fn relay(&self, p: &str, id: &str) -> ApiResult<ByteStream> {
        let id = id.to_owned();
        Ok(self.instance(p).await?.call(Gate::Relay, self.credential.clone(), |p, c| async move { p.relay(&id, &c).await }).await?)
    }
    async fn exec(&self, p: &str, id: &str, command: &ExecRequest) -> ApiResult<ByteStream> {
        let (id, command) = (id.to_owned(), command.clone());
        let instance = self.instance(p).await?;
        Ok(instance
            .call(
                Gate::Exec,
                self.credential.clone(),
                |p, c| async move { operation_port(p.operations().exec)?.exec(&id, command, &c).await },
            )
            .await?)
    }
    async fn attach(&self, p: &str, id: &str, mount: &Mount) -> ApiResult<Provisioned<Mount>> {
        let instance = self.instance(p).await?;
        check_mount(&instance.provider.capabilities(), mount, Attach::Running)?;
        let (id, asked) = (id.to_owned(), mount.clone());
        let attached = instance
            .call(Gate::Mounts, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().mounts)?.attach(&id, asked, &c).await
            })
            .await?;
        Ok(Provisioned::new(attached, mount.clone()))
    }
    async fn detach(&self, p: &str, id: &str, target: &str) -> ApiResult<()> {
        let instance = self.instance(p).await?;
        if !is_normal_path(target) {
            return Err(refused(format!("a mount's target is an absolute, normal path, not {target:?}")).into());
        }
        if !instance.provider.capabilities().attaches_running() {
            return Err(refused(format!("{p} attaches and detaches storage only when it makes an environment")).into());
        }
        let (id, target) = (id.to_owned(), target.to_owned());
        Ok(instance
            .call(Gate::Mounts, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().mounts)?.detach(&id, &target, &c).await
            })
            .await?)
    }
    async fn stream(&self, p: &str, endpoint: &Carried) -> ApiResult<ByteStream> {
        let instance = self.instance(p).await?;
        if !instance.provider.capabilities().carries.contains(&endpoint.kind()) {
            return Err(refused(format!("{p} carries no {} endpoints", endpoint.kind())).into());
        }
        let endpoint = endpoint.clone();
        Ok(instance
            .call(
                Gate::Stream,
                self.credential.clone(),
                |p, c| async move { operation_port(p.operations().streams)?.open(&endpoint, &c).await },
            )
            .await?)
    }
    async fn put_file(&self, p: &str, id: &str, file: &GuestFile, content: module::Content) -> ApiResult<()> {
        let (id, file) = (id.to_owned(), file.clone());
        let instance = self.instance(p).await?;
        Ok(instance
            .call(Gate::Files, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().files)?.put(&id, file, content, &c).await
            })
            .await?)
    }
    async fn oomd_kill(&self, p: &str, ended: &EndedUnit) -> ApiResult<Option<String>> {
        let instance = self.instance(p).await?;
        let ended = ended.clone();
        Ok(instance
            .call(Gate::Journal, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().journal)?.oomd_kill(&ended, &c).await
            })
            .await?)
    }
    async fn push_access(&self, p: &str) -> ApiResult<PushAccess> {
        let instance = self.instance(p).await?;
        Ok(instance
            .call(Gate::PushAccess, self.credential.clone(), |p, c| async move {
                operation_port(p.operations().push_access)?.push_access(&c).await
            })
            .await?)
    }
}
