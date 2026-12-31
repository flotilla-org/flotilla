use flotilla_agent::adapter::AgentAdapterRegistry;
use flotilla_ai_utility::AiUtility;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_cloud_agent::CloudAgentService;
use flotilla_discovery_api::{ProviderCategory, ProviderDescriptor};
use flotilla_environment::environment::{EnvironmentInput, EnvironmentProvider};
use flotilla_provider_runtime::CommandRunner;
use flotilla_terminal::TerminalPool;
use flotilla_vcs::vcs::Vcs;
use std::sync::Arc;

use indexmap::IndexMap;

use flotilla_issue_tracker::{provider_for_source, IssueProvider};

use flotilla_vcs::providers::CloneProvisioner;

/// Configured providers keyed by their qualified place and instance, never kind.
#[derive(Clone, Default)]
pub struct EnvironmentProviderRegistry {
    entries: std::collections::BTreeMap<flotilla_address::Address, Arc<dyn EnvironmentProvider>>,
}

impl EnvironmentProviderRegistry {
    pub fn insert(&mut self, address: flotilla_address::Address, provider: Arc<dyn EnvironmentProvider>) -> Result<(), String> {
        flotilla_resources::validate_environment_provider_address(&address)?;
        if self.entries.contains_key(&address) {
            return Err(format!("duplicate environment provider address {address}"));
        }
        self.entries.insert(address, provider);
        Ok(())
    }

    pub fn get(&self, address: &flotilla_address::Address) -> Result<Arc<dyn EnvironmentProvider>, String> {
        self.entries.get(address).cloned().ok_or_else(|| format!("environment provider unavailable at {address}"))
    }

    /// Adds the providers `place` offers. One already at its address stays: what uses it is not
    /// moved to another instance.
    pub fn register_place(
        &mut self,
        place: &flotilla_address::Address,
        providers: &ProviderSet<dyn EnvironmentProvider>,
    ) -> Result<(), String> {
        let entries = providers
            .inner
            .iter()
            .map(|(name, (_, provider))| {
                let address = place.child(flotilla_address::Kind::Provider, name).map_err(|error| error.to_string())?;
                flotilla_resources::validate_environment_provider_address(&address)?;
                Ok((address, Arc::clone(provider)))
            })
            .collect::<Result<Vec<_>, String>>()?;
        for (address, provider) in entries {
            self.entries.entry(address).or_insert(provider);
        }
        Ok(())
    }

    /// Old records may omit the instance or carry its historical label.
    /// Resolve only within the named place and require one compatible match.
    /// Shim `legacy-environment-input`.
    pub fn resolve_legacy(&self, host: &str, kind: EnvironmentInput, instance: Option<&str>) -> Result<flotilla_address::Address, String> {
        let candidates = self
            .entries
            .iter()
            .filter(|(address, provider)| {
                address.get(flotilla_address::Kind::Host) == Some(host)
                    && instance.is_none_or(|instance| address.name() == instance)
                    && provider.legacy_input() == Some(kind)
            })
            .map(|(address, _)| address.clone())
            .collect::<Vec<_>>();
        match candidates.as_slice() {
            [address] => Ok(address.clone()),
            _ => Err(format!("environment provider unavailable or ambiguous on host {host} (instance {instance:?}, input {kind:?})")),
        }
    }
}

/// Common accessors shared by all descriptor types.
///
/// Descriptor fields used by typed provider sets.
pub trait DescriptorFields {
    fn backend(&self) -> &str;
    fn display_name(&self) -> &str;
}

impl DescriptorFields for ProviderDescriptor {
    fn backend(&self) -> &str {
        &self.backend
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }
}

/// An ordered set of entries keyed by name, each pairing a descriptor with an
/// `Arc<T>` implementation.
///
/// Insertion order determines priority — the first entry is the "preferred"
/// entry for that category. All entries remain accessible by name or
/// by iteration.
pub struct TypedSet<D, T: ?Sized> {
    inner: IndexMap<String, (D, Arc<T>)>,
}

impl<D: Clone, T: ?Sized> Clone for TypedSet<D, T> {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone() }
    }
}

pub type ProviderSet<T> = TypedSet<ProviderDescriptor, T>;
impl<D, T: ?Sized> TypedSet<D, T> {
    pub fn new() -> Self {
        Self { inner: IndexMap::new() }
    }

    /// Insert an entry. If one with the same name already exists,
    /// it is replaced (retaining insertion position).
    pub fn insert(&mut self, name: impl Into<String>, desc: D, provider: Arc<T>) {
        self.inner.insert(name.into(), (desc, provider));
    }

    /// The preferred (first-registered) entry, if any.
    pub fn preferred(&self) -> Option<&Arc<T>> {
        self.inner.values().next().map(|(_, p)| p)
    }

    /// The preferred entry with its descriptor.
    pub fn preferred_with_desc(&self) -> Option<(&D, &Arc<T>)> {
        self.inner.values().next().map(|(d, p)| (d, p))
    }

    /// Look up a specific entry by name.
    pub fn get(&self, key: &str) -> Option<(&D, &Arc<T>)> {
        self.inner.get(key).map(|(d, p)| (d, p))
    }

    /// Iterate over all entries in priority order.
    pub fn iter(&self) -> impl Iterator<Item = (&D, &Arc<T>)> {
        self.inner.values().map(|(d, p)| (d, p))
    }

    /// Registered identity of this exact provider instance.
    /// Even zero-sized providers have distinct Arc allocations: the allocation
    /// includes reference counts, so this does not compare dangling ZST pointers.
    pub fn instance_name(&self, provider: &Arc<T>) -> Option<&str> {
        self.inner
            .iter()
            .find(|(_, (_, candidate))| Arc::as_ptr(candidate).cast::<()>() == Arc::as_ptr(provider).cast::<()>())
            .map(|(name, _)| name.as_str())
    }

    /// The name (key) of the preferred entry, if any.
    pub fn preferred_name(&self) -> Option<&str> {
        self.inner.keys().next().map(|s| s.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.inner.contains_key(key)
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// Reorder so that the entry with the given implementation key is first.
    /// Returns `true` if a match was found, `false` otherwise.
    pub fn prefer_by_implementation(&mut self, implementation: &str) -> bool {
        if let Some(idx) = self.inner.get_index_of(implementation) {
            if idx > 0 {
                self.inner.move_index(idx, 0);
            }
            true
        } else {
            false
        }
    }
}

impl<D: DescriptorFields, T: ?Sized> TypedSet<D, T> {
    /// Iterate display names of all entries.
    pub fn display_names(&self) -> impl Iterator<Item = &str> {
        self.inner.values().map(|(d, _)| d.display_name())
    }

    /// Reorder so that the first entry whose descriptor.backend matches is first.
    /// When multiple entries share a backend, the first-registered one is moved
    /// to front — registration order acts as a tiebreaker within a backend.
    /// Returns `true` if a match was found, `false` otherwise.
    pub fn prefer_by_backend(&mut self, backend: &str) -> bool {
        if let Some(idx) = self.inner.values().position(|(desc, _)| desc.backend() == backend) {
            if idx > 0 {
                self.inner.move_index(idx, 0);
            }
            true
        } else {
            false
        }
    }
}

impl<D, T: ?Sized> Default for TypedSet<D, T> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct ProviderRegistry {
    pub agent_adapters: AgentAdapterRegistry,
    pub clone_provisioners: ProviderSet<dyn CloneProvisioner>,
    pub vcs: ProviderSet<dyn Vcs>,
    pub change_requests: ProviderSet<dyn ChangeRequestTracker>,
    pub issue_trackers: ProviderSet<dyn IssueProvider>,
    pub cloud_agents: ProviderSet<dyn CloudAgentService>,
    pub ai_utilities: ProviderSet<dyn AiUtility>,
    pub terminal_pools: ProviderSet<dyn TerminalPool>,
    pub environment_providers: ProviderSet<dyn EnvironmentProvider>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            agent_adapters: AgentAdapterRegistry::default(),
            clone_provisioners: ProviderSet::new(),
            vcs: ProviderSet::new(),
            change_requests: ProviderSet::new(),
            issue_trackers: ProviderSet::new(),
            cloud_agents: ProviderSet::new(),
            ai_utilities: ProviderSet::new(),
            terminal_pools: ProviderSet::new(),
            environment_providers: ProviderSet::new(),
        }
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn issue_provider_for(&self, source: &flotilla_protocol::IssueSource) -> Option<Arc<dyn IssueProvider>> {
        provider_for_source(self.issue_trackers.iter().map(|(_, provider)| provider), source)
    }

    /// Build a list of provider info summaries for all registered providers.
    /// Category strings match the keys used in `compute_provider_health`.
    pub fn provider_infos(&self) -> Vec<(String, String)> {
        let mut infos = Vec::new();
        fn collect<T: ?Sized>(infos: &mut Vec<(String, String)>, set: &ProviderSet<T>) {
            for (desc, _) in set.iter() {
                infos.push((desc.category.slug().to_string(), desc.display_name.clone()));
            }
        }
        collect(&mut infos, &self.clone_provisioners);
        collect(&mut infos, &self.vcs);
        collect(&mut infos, &self.change_requests);
        collect(&mut infos, &self.issue_trackers);
        collect(&mut infos, &self.cloud_agents);
        collect(&mut infos, &self.ai_utilities);
        collect(&mut infos, &self.terminal_pools);
        collect(&mut infos, &self.environment_providers);
        infos
    }
}

impl ProviderSet<dyn EnvironmentProvider> {
    /// Resolve the configured instance without interpreting class or implementation.
    pub fn select(&self, instance: &str) -> Option<(&ProviderDescriptor, &Arc<dyn EnvironmentProvider>)> {
        self.get(instance)
    }

    /// Bridge unlabelled preceding-generation specs until #3108. An omitted
    /// instance resolves only when exactly one provider accepts the stored input.
    /// Shim `legacy-environment-input`.
    /// Explicit legacy bindings must also accept the stored input, because recovery
    /// can call list/destroy without preparing an environment first.
    pub fn select_legacy_input(
        &self,
        kind: EnvironmentInput,
        instance: Option<&str>,
    ) -> Option<(&ProviderDescriptor, &Arc<dyn EnvironmentProvider>)> {
        if let Some(instance) = instance {
            return self.select(instance).filter(|(_, provider)| provider.legacy_input() == Some(kind));
        }
        let mut matches = self.iter().filter(|(_, provider)| provider.legacy_input() == Some(kind));
        let selected = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(selected)
    }

    /// Host records carry this data in their existing capabilities map.
    pub async fn advertisements(&self) -> Vec<flotilla_environment::environment::ProviderAdvertisement> {
        let mut advertisements = Vec::new();
        for (instance, (_, provider)) in &self.inner {
            // Readiness reads what the instance declares, so its capabilities follow it.
            let readiness =
                tokio::time::timeout(std::time::Duration::from_secs(5), provider.detect_readiness()).await.unwrap_or_else(|_| {
                    flotilla_environment::environment::ProviderReadiness::Unknown { reason: "provider readiness probe timed out".into() }
                });
            // An instance that has declared nothing is unready, with its readiness's reason.
            let capabilities = provider.capabilities().unwrap_or_default();
            let capture = provider.capture().map(|capture| flotilla_protocol::provider::ProviderCapture {
                unmet: (capabilities.egress_route != flotilla_protocol::provider::EgressRoute::TransparentProxy)
                    .then(|| "its provider cannot capture its vessels' egress".to_owned()),
                purser: capture.purser,
            });
            advertisements.push(flotilla_environment::environment::ProviderAdvertisement {
                instance: instance.clone(),
                kind: Some(provider.kind()),
                capabilities,
                readiness,
                drydock: provider.drydock(),
                capture,
            });
        }
        advertisements
    }

    pub fn for_legacy_input(&self, kind: EnvironmentInput) -> Option<(&ProviderDescriptor, &Arc<dyn EnvironmentProvider>)> {
        self.select_legacy_input(kind, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_discovery_api::ProviderCategory;

    #[test]
    fn provider_infos_from_empty_registry() {
        let registry = ProviderRegistry::new();
        let infos = registry.provider_infos();
        assert!(infos.is_empty());
    }

    // Helper: create a ProviderDescriptor with specific backend/implementation for testing.
    fn test_desc(backend: &str, implementation: &str) -> ProviderDescriptor {
        ProviderDescriptor::labeled(ProviderCategory::Vcs, backend, implementation, implementation, "", "", "")
    }

    // A trivial trait we can use for test ProviderSet entries.
    trait Dummy: Send + Sync {}
    struct DummyImpl;
    impl Dummy for DummyImpl {}

    fn make_set_with_entries(entries: &[(&str, &str, &str)]) -> ProviderSet<dyn Dummy> {
        let mut set = ProviderSet::<dyn Dummy>::new();
        for (key, backend, implementation) in entries {
            set.insert(key.to_string(), test_desc(backend, implementation), Arc::new(DummyImpl) as Arc<dyn Dummy>);
        }
        set
    }

    // Registered identity follows the exact Arc allocation, including cloned
    // trait objects, and never another instance with the same descriptor.
    #[test]
    fn instance_name_uses_allocation_identity() {
        let set = make_set_with_entries(&[("a", "same", "same"), ("b", "same", "same")]);
        let provider = Arc::clone(set.get("b").expect("b").1);
        assert_eq!(set.instance_name(&provider), Some("b"));
        let other: Arc<dyn Dummy> = Arc::new(DummyImpl);
        assert_eq!(set.instance_name(&other), None);
    }

    #[test]
    fn prefer_by_backend_moves_matching_entry_to_front() {
        let mut set = make_set_with_entries(&[("a", "alpha", "a"), ("b", "beta", "b"), ("c", "beta", "c")]);
        assert_eq!(set.preferred_name(), Some("a"));

        set.prefer_by_backend("beta");
        assert_eq!(set.preferred_name(), Some("b"));
    }

    #[test]
    fn prefer_by_backend_noop_when_already_first() {
        let mut set = make_set_with_entries(&[("a", "alpha", "a"), ("b", "beta", "b")]);
        set.prefer_by_backend("alpha");
        assert_eq!(set.preferred_name(), Some("a"));
    }

    #[test]
    fn prefer_by_backend_noop_when_not_found() {
        let mut set = make_set_with_entries(&[("a", "alpha", "a"), ("b", "beta", "b")]);
        set.prefer_by_backend("gamma");
        assert_eq!(set.preferred_name(), Some("a"));
    }

    #[test]
    fn prefer_by_implementation_moves_matching_entry_to_front() {
        let mut set = make_set_with_entries(&[("a", "alpha", "a"), ("b", "beta", "b"), ("c", "gamma", "c")]);
        assert_eq!(set.preferred_name(), Some("a"));

        set.prefer_by_implementation("c");
        assert_eq!(set.preferred_name(), Some("c"));
    }

    #[test]
    fn prefer_by_implementation_noop_when_already_first() {
        let mut set = make_set_with_entries(&[("a", "alpha", "a"), ("b", "beta", "b")]);
        set.prefer_by_implementation("a");
        assert_eq!(set.preferred_name(), Some("a"));
    }

    #[test]
    fn prefer_by_implementation_noop_when_not_found() {
        let mut set = make_set_with_entries(&[("a", "alpha", "a"), ("b", "beta", "b")]);
        set.prefer_by_implementation("z");
        assert_eq!(set.preferred_name(), Some("a"));
    }
}

/// Compose detection-only endpoint providers with their canonical instance
/// descriptors. This is for callers without a discovered provider registry.
pub fn command_provider_registry(kinds: &[EnvironmentInput], runner: Arc<dyn CommandRunner>) -> ProviderRegistry {
    let mut registry = ProviderRegistry::new();
    for &kind in kinds {
        let name = match kind {
            EnvironmentInput::Docker => "docker",
            EnvironmentInput::HostDirect => "host-direct",
        };
        registry.environment_providers.insert(
            name,
            ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, name),
            flotilla_environment::environment::command_provider(kind, runner.clone()),
        );
    }
    registry
}

#[cfg(test)]
mod environment_tests {
    use std::sync::Arc;
    // Explicit selection uses the instance independently of legacy input grouping. Generate zero through three
    // same-kind instances, including ambiguity, exact hits and an absent identity.
    #[hegel::test]
    fn provider_selection_is_kind_and_instance_scoped(tc: hegel::TestCase) {
        use crate::registry::ProviderRegistry;
        use flotilla_discovery_api::ProviderCategory;
        use flotilla_discovery_api::ProviderDescriptor;
        use flotilla_environment::environment::{
            docker::DockerEnvironmentProvider, host_direct::HostDirectEnvironmentProvider, EnvironmentInput,
        };
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        let mut registry = ProviderRegistry::new();
        let runner = Arc::new(flotilla_replay_testkit::testing::MockRunner::new(vec![]));
        registry.environment_providers.insert(
            "direct",
            ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "direct"),
            Arc::new(HostDirectEnvironmentProvider::new(runner.clone(), Default::default())),
        );
        for index in 0..count {
            let identity = format!("endpoint-{index}");
            registry.environment_providers.insert(
                &identity,
                ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, &identity),
                Arc::new(DockerEnvironmentProvider::new(runner.clone())),
            );
        }
        assert_eq!(registry.environment_providers.select_legacy_input(EnvironmentInput::Docker, None).is_some(), count == 1);
        assert_eq!(registry.environment_providers.select("endpoint-0").is_some(), count > 0);
        assert!(registry.environment_providers.select("direct").is_some());
        // A mislabelled legacy Docker record must not reach host adoption during
        // recovery, which does not call prepare. Instance-only lookup stays open.
        assert!(registry.environment_providers.select_legacy_input(EnvironmentInput::Docker, Some("direct")).is_none());
        assert_eq!(registry.environment_providers.select_legacy_input(EnvironmentInput::Docker, Some("endpoint-0")).is_some(), count > 0);
        assert!(registry.environment_providers.select_legacy_input(EnvironmentInput::HostDirect, Some("endpoint-0")).is_none());
        assert!(registry.environment_providers.select("absent").is_none());
        assert!(registry.environment_providers.select_legacy_input(EnvironmentInput::HostDirect, None).is_some());
    }
}

#[cfg(test)]
mod advertisement_tests {
    use super::*;
    use flotilla_environment::environment::{dummy::DummyEnvironmentProvider, EnvironmentClass};

    // Glue: advertisements copy each configured key, including aliases of the
    // same object, and retain the provider's independent class and declaration.
    #[tokio::test]
    async fn advertisements_preserve_configured_instance_aliases() {
        let provider: Arc<dyn EnvironmentProvider> = Arc::new(DummyEnvironmentProvider::new(Default::default()));
        let mut set = ProviderSet::<dyn EnvironmentProvider>::new();
        for instance in ["first", "second"] {
            set.insert(instance, ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "dummy"), provider.clone());
        }
        let advertisements = set.advertisements().await;
        assert_eq!(advertisements.iter().map(|entry| entry.instance.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        for entry in advertisements {
            assert_eq!(entry.kind.as_ref().unwrap().class, EnvironmentClass::Dummy);
            assert_eq!(Some(entry.capabilities), provider.capabilities());
        }
    }
}

#[cfg(test)]
mod address_registry_tests {
    use super::*;
    use flotilla_address::{Address, Kind};
    use flotilla_environment::environment::host_direct::HostDirectEnvironmentProvider;
    use hegel::generators as gs;

    // Registration is one startup operation: a collision must not leave an
    // earlier, non-conflicting instance installed from the rejected batch.
    #[test]
    fn register_place_keeps_the_provider_already_at_an_address() {
        let mut registry = EnvironmentProviderRegistry::default();
        let place = Address::root(Kind::Host, "home").expect("place");
        let host_direct = || -> Arc<dyn EnvironmentProvider> {
            let runner = Arc::new(flotilla_replay_testkit::testing::MockRunner::new(vec![]));
            Arc::new(HostDirectEnvironmentProvider::new(runner, Default::default()))
        };
        let (provider, later) = (host_direct(), host_direct());
        let occupied = place.child(Kind::Provider, "occupied").expect("address");
        registry.insert(occupied.clone(), provider.clone()).expect("existing instance");
        let mut providers = ProviderSet::new();
        for name in ["new", "occupied"] {
            providers.insert(name, ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, name), later.clone());
        }
        registry.register_place(&place, &providers).expect("valid addresses");
        let new = place.child(Kind::Provider, "new").expect("address");
        assert!(Arc::ptr_eq(&registry.get(&new).expect("the new instance"), &later));
        assert!(Arc::ptr_eq(&registry.get(&occupied).expect("original retained"), &provider));
    }

    // ADR 0058: equal instance names at distinct places are independent;
    // account and SSH-host entries use the same resolution as local entries.
    #[hegel::test]
    fn qualified_provider_registry_isolates_places(tc: hegel::TestCase) {
        let instance = tc.draw(gs::text().alphabet("aZ09 /:%é").min_size(1).max_size(16));
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
        // Subprocess boundary only: selection never executes this runner.
        let runner = Arc::new(flotilla_replay_testkit::testing::MockRunner::new(vec![]));
        let mut registry = EnvironmentProviderRegistry::default();
        let mut expected = Vec::new();
        for index in 0..count {
            let kind = if index % 2 == 0 { Kind::Host } else { Kind::Account };
            let address =
                Address::root(kind, &format!("place-{index}")).and_then(|place| place.child(Kind::Provider, &instance)).expect("address");
            let provider: Arc<dyn EnvironmentProvider> = Arc::new(HostDirectEnvironmentProvider::new(runner.clone(), Default::default()));
            registry.insert(address.clone(), provider.clone()).expect("unique entry");
            assert!(registry.insert(address.clone(), provider.clone()).is_err(), "duplicates must not silently replace a provider");
            expected.push((address, provider));
        }
        for (address, provider) in expected {
            assert!(Arc::ptr_eq(&registry.get(&address).expect("registered provider"), &provider));
            if address.get(Kind::Host).is_some() {
                assert_eq!(
                    registry
                        .resolve_legacy(address.get(Kind::Host).unwrap(), EnvironmentInput::HostDirect, Some(&instance))
                        .expect("legacy"),
                    address
                );
            }
        }
        let missing = Address::root(Kind::Host, "absent").and_then(|place| place.child(Kind::Provider, &instance)).expect("address");
        assert!(registry.get(&missing).is_err());
        assert!(registry.resolve_legacy("absent", EnvironmentInput::HostDirect, None).is_err());
        assert!(registry
            .insert(Address::project("invalid").unwrap(), Arc::new(HostDirectEnvironmentProvider::new(runner, Default::default())))
            .is_err());
    }
}

#[cfg(test)]
mod legacy_address_tests {
    use super::*;
    use flotilla_address::{Address, Kind};
    use flotilla_environment::environment::{docker::DockerEnvironmentProvider, host_direct::HostDirectEnvironmentProvider};
    use hegel::generators as gs;

    // Legacy records resolve only a unique compatible provider at their own
    // place; labels never select a provider accepting the wrong stored input.
    #[hegel::test]
    fn legacy_provider_addresses_fail_closed_on_ambiguity(tc: hegel::TestCase) {
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
        // Process boundary; resolving an address must not run a command.
        let runner = Arc::new(flotilla_replay_testkit::testing::MockRunner::new(vec![]));
        let mut registry = EnvironmentProviderRegistry::default();
        for index in 0..count {
            let address =
                Address::root(Kind::Host, "home").and_then(|place| place.child(Kind::Provider, &format!("docker-{index}"))).unwrap();
            registry.insert(address, Arc::new(DockerEnvironmentProvider::new(runner.clone()))).unwrap();
        }
        registry
            .insert("host:home/provider:direct".parse().unwrap(), Arc::new(HostDirectEnvironmentProvider::new(runner, Default::default())))
            .unwrap();
        assert_eq!(registry.resolve_legacy("home", EnvironmentInput::Docker, None).is_ok(), count == 1);
        assert_eq!(registry.resolve_legacy("home", EnvironmentInput::Docker, Some("docker-0")).is_ok(), count > 0);
        assert!(registry.resolve_legacy("home", EnvironmentInput::Docker, Some("direct")).is_err());
        assert!(registry.resolve_legacy("away", EnvironmentInput::Docker, Some("docker-0")).is_err());
    }
}
