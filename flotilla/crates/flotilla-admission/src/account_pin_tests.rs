//! A start's pinned account against the home's binding pass (#5052): the pass wakes on a new
//! launch, and whatever it finds when it runs, the requester ends bound to the account the start
//! pinned.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use flotilla_protocol::ConvoyStartIntent;
use flotilla_resources::account_access::{BindingRecord, PendingBinding, Selection};
use flotilla_resources::convoy::engine::{
    Actor, ConvoyEnder, CrewRelaunch, Delivery, EngineConvoyPath, EngineConvoys, RelaunchCause, SettlementEvidence, VerdictScope,
};
use flotilla_resources::convoy::promises::{PromiseOperation, Promises};
use flotilla_resources::convoy_records::{ConvoyMemory, ConvoyRecord};
use flotilla_resources::{
    CredentialConsumer, CredentialGrant, CredentialGrantSelector, CredentialGrantSpec, CredentialLifecycle,
    CredentialPlacementRequirements, CredentialSource, CredentialSpec, CredentialSpecSpec, CrewSource, CrewSpec, InputMeta, PrincipalRef,
    Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec, Selector, VesselRequirement, WorkflowTemplate,
    WorkflowTemplateSpec,
};

use crate::convoy_admission::{handler_contract_fixture_with, register_host_direct_kind_with, HandlerContractFixture};
use crate::random::SeededRandom;

const CREDENTIALS: [&str; 4] = ["claude-a", "claude-b", "claude-c", "claude-d"];

/// The engine's convoy path, holding each launch admission writes until the test lets it go: the
/// test runs the home's binding pass while admission waits on the launch's write.
struct Interleaved {
    inner: EngineConvoyPath,
    /// Each launch written, as its write returned.
    written: tokio::sync::mpsc::UnboundedSender<String>,
    /// Whether it refuses to admit, as an engine whose store fails does.
    refuses: bool,
    /// Lets the held write return.
    release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

impl Interleaved {
    async fn hold(&self, launch: &str) {
        let _ = self.written.send(launch.to_owned());
        let release = self.release.lock().expect("release").take();
        if let Some(release) = release {
            let _ = release.await;
        }
    }
}

#[async_trait]
impl EngineConvoys for Interleaved {
    fn holds(&self, convoy: &ConvoyRecord) -> bool {
        self.inner.holds(convoy)
    }
    async fn reserve(&self, launch_of: &str) -> Result<String, String> {
        self.inner.reserve(launch_of).await
    }
    async fn admit_reserved(&self, convoy: &ConvoyRecord, bindings: &[PendingBinding]) -> Result<(), String> {
        if self.refuses {
            return Err("the store is full".into());
        }
        self.inner.admit_reserved(convoy, bindings).await?;
        self.hold(&convoy.name).await;
        Ok(())
    }
    async fn promise(
        &self,
        convoy: &ConvoyRecord,
        vessel: &str,
        role: &str,
        operation: &PromiseOperation,
        actor: Actor,
    ) -> Result<(), String> {
        self.inner.promise(convoy, vessel, role, operation, actor).await
    }
    async fn reassign(&self, convoy: &ConvoyRecord, from: (&str, &str), to: (&str, &str), promises: &[String]) -> Result<(), String> {
        self.inner.reassign(convoy, from, to, promises).await
    }
    async fn keep_by_verdict(
        &self,
        convoy: &ConvoyRecord,
        scope: &VerdictScope,
        principal: &str,
        reason: &str,
    ) -> Result<Vec<String>, String> {
        self.inner.keep_by_verdict(convoy, scope, principal, reason).await
    }
    async fn verdict(&self, convoy: &ConvoyRecord, label: &str, keep: bool, principal: &str, reason: &str) -> Result<(), String> {
        self.inner.verdict(convoy, label, keep, principal, reason).await
    }
    fn position(&self) -> Result<BTreeMap<String, u64>, String> {
        self.inner.position()
    }
    async fn deliver(&self, convoy: &ConvoyRecord, disposition: &str, evidence: &SettlementEvidence) -> Result<Delivery, String> {
        self.inner.deliver(convoy, disposition, evidence).await
    }
    fn delivered(&self, convoy: &ConvoyRecord) -> Option<String> {
        self.inner.delivered(convoy)
    }
    async fn abandon(&self, convoy: &ConvoyRecord, principal: &str, reason: &str) -> Result<(), String> {
        self.inner.abandon(convoy, principal, reason).await
    }
    async fn end_delivered(&self, convoy: &ConvoyRecord, ender: &ConvoyEnder, reason: &str) -> Result<(), String> {
        self.inner.end_delivered(convoy, ender, reason).await
    }
    async fn delete(&self, convoy: &ConvoyRecord, principal: &str) -> Result<BTreeSet<String>, String> {
        self.inner.delete(convoy, principal).await
    }
    async fn fail(&self, convoy: &ConvoyRecord, principal: &str, reason: &str) -> Result<(), String> {
        self.inner.fail(convoy, principal, reason).await
    }
    async fn fail_seat(&self, convoy: &ConvoyRecord, vessel: &str, role: &str, principal: &str, reason: &str) -> Result<(), String> {
        self.inner.fail_seat(convoy, vessel, role, principal, reason).await
    }
    async fn link(
        &self,
        convoy: &ConvoyRecord,
        subject: &flotilla_protocol::Subject,
        source: flotilla_resources::convoy::SubjectDiscoverySource,
        principal: &str,
    ) -> Result<(), String> {
        self.inner.link(convoy, subject, source, principal).await
    }
    async fn unlink(&self, convoy: &ConvoyRecord, subject: &flotilla_protocol::Subject, principal: &str) -> Result<(), String> {
        self.inner.unlink(convoy, subject, principal).await
    }
    async fn rename(&self, convoy: &ConvoyRecord, title: &str, principal: &str) -> Result<(), String> {
        self.inner.rename(convoy, title, principal).await
    }
    fn recorded_promises(&self, convoy: &ConvoyRecord) -> Result<Option<Promises>, String> {
        self.inner.recorded_promises(convoy)
    }
    async fn relaunch(
        &self,
        convoy: &ConvoyRecord,
        works: &[String],
        cause: RelaunchCause,
        reason: &str,
        configured: Option<&ConvoyRecord>,
        bindings: &[PendingBinding],
    ) -> Result<Vec<String>, String> {
        self.inner.relaunch(convoy, works, cause, reason, configured, bindings).await
    }
    fn relaunches(&self, convoy: &ConvoyRecord) -> Result<Vec<CrewRelaunch>, String> {
        self.inner.relaunches(convoy)
    }
    fn changes(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.inner.changes()
    }
    fn memory(&self) -> &ConvoyMemory {
        self.inner.memory()
    }
}

/// A project whose one `coder` role runs `claude-code`, which needs a `claude:subscription`
/// account, with four Claude credentials granted to the project and held by its one host. Its
/// convoy path holds each launch's write until `release` fires, telling `written` of it first.
pub(crate) async fn fixture(
    written: tokio::sync::mpsc::UnboundedSender<String>,
    release: tokio::sync::oneshot::Receiver<()>,
) -> HandlerContractFixture {
    fixture_over(|inner| Interleaved { inner, written, refuses: false, release: Mutex::new(Some(release)) }).await
}

/// [`fixture`], over the convoy path `path` makes.
async fn fixture_over(path: impl FnOnce(EngineConvoyPath) -> Interleaved) -> HandlerContractFixture {
    let fixture = handler_contract_fixture_with(|inner| Arc::new(path(inner)) as EngineConvoyPath).await;
    flotilla_engine_messages_testkit::designate_fleet(fixture.engine.reads(), "flotilla").await;
    register_host_direct_kind_with(&fixture.engine.engine, "host", BTreeSet::new(), |status| {
        status.capabilities.insert(flotilla_resources::AGENT_ADAPTERS_CAPABILITY.into(), serde_json::json!(["claude-code"]));
        status.capabilities.insert(flotilla_resources::HELD_CREDENTIALS_CAPABILITY.into(), serde_json::json!(CREDENTIALS));
    })
    .await;
    let reads = fixture.engine.reads();
    for name in CREDENTIALS {
        let spec = CredentialSpecSpec {
            consumer: CredentialConsumer::ClaudeOauth { account_email: format!("{name}@example.com").into() },
            source: CredentialSource::Env { name: "CLAUDE_TOKEN".into() },
            lifecycle: CredentialLifecycle::Static,
            placement: CredentialPlacementRequirements::default(),
            authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
        };
        reads
            .keyed::<CredentialSpec>()
            .create("flotilla", &InputMeta::builder().name(name.into()).build(), spec)
            .await
            .expect("credential");
    }
    let grant = CredentialGrantSpec::builder()
        .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["project".to_owned()])).build())
        .credentials(CREDENTIALS.iter().map(|name| (*name).to_owned()).collect())
        .build();
    reads.keyed::<CredentialGrant>().create("flotilla", &InputMeta::builder().name("claude".into()).build(), grant).await.expect("grant");
    let repository = RepositorySpec::remote("https://example.com/owner/repo").expect("remote identity");
    let key = repository.key();
    reads
        .listed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), repository)
        .await
        .expect("repository");
    let selector = Selector { capability: "code".into(), adapter: Some("claude-code".into()), model: None, shape: None };
    let agent = CrewSource::Agent { selector, prompt: Some("work".into()), brief_template: None };
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder()
            .name("work".into())
            .crew(vec![CrewSpec::builder().role("coder".into()).source(agent).build()])
            .build()])
        .build();
    reads
        .listed::<WorkflowTemplate>()
        .create("flotilla", &InputMeta::builder().name("work".into()).build(), workflow)
        .await
        .expect("workflow");
    let project = ProjectSpec::builder()
        .display_name("Project".into())
        .default_workflow_ref("work".into())
        .repositories(vec![ProjectRepositorySpec::builder().repo(key).default_branch("main".into()).build()])
        .build();
    reads.listed::<Project>().create("flotilla", &InputMeta::builder().name("project".into()).build(), project).await.expect("project");
    fixture
}

/// The requester's open bindings.
fn open(bindings: &[BindingRecord]) -> Vec<&BindingRecord> {
    bindings.iter().filter(|binding| matches!(binding.spec.state.value, flotilla_resources::account_access::BindingState::Open)).collect()
}

// Behaviour (#5052): the home's binding pass runs once the start's launch is written and before
// the start returns, as the pass woken by the new launch can. The coder ends bound to the account
// the start pinned, selected as a pin, with no other binding open beside it. Over the seeds the
// pass's own draw would land on every credential, so a draw that wins is seen.
#[tokio::test(start_paused = true)]
async fn a_pinned_account_is_bound_whenever_the_binding_pass_runs() {
    for (seed, pinned) in CREDENTIALS.iter().cycle().take(8).enumerate() {
        let (written, mut launches) = tokio::sync::mpsc::unbounded_channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let fixture = fixture(written, held).await;
        fixture.owner.set_account_random(Arc::new(SeededRandom::new(seed as u64)));
        let intent = ConvoyStartIntent::builder()
            .project_ref("project".into())
            .name("pinned".into())
            .branch("pinned".into())
            .account_pins(vec![("coder".into(), (*pinned).to_owned())])
            .build();
        let principal = PrincipalRef::implicit_for_namespace("flotilla");
        let start = fixture.owner.admit_convoy_start("flotilla", &intent, &principal);
        let pass = async {
            let launch = launches.recv().await.expect("a launch written");
            let changes = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("the binding pass");
            let _ = release.send(());
            (launch, changes)
        };
        let (started, (launch, _)) = tokio::join!(start, pass);
        let (name, ..) = started.expect("the start is admitted");
        assert_eq!(name, launch);
        let bindings = fixture.engine.engine.ports.accounts.convoy_bindings("flotilla", &launch, true).await.expect("bindings");
        let open = open(&bindings);
        assert_eq!(open.len(), 1, "seed {seed}: one open binding: {open:#?}");
        assert_eq!(open[0].spec.credential.0, *pinned, "seed {seed}: the pinned account is bound");
        assert!(matches!(open[0].spec.selection, Selection::Pin { .. }), "seed {seed}: {:?}", open[0].spec.selection);
    }
}

// Behaviour: a start the engine refuses leaves none of the snapshots written for its launch: no
// convoy's teardown would release them.
#[tokio::test(start_paused = true)]
async fn a_refused_start_leaves_no_prepared_snapshot() {
    let (written, _launches) = tokio::sync::mpsc::unbounded_channel();
    let fixture = fixture_over(|inner| Interleaved { inner, written, refuses: true, release: Mutex::new(None) }).await;
    let reads = fixture.engine.reads();
    let held = async || {
        let workflows = reads.listed::<WorkflowTemplate>().local("flotilla").await.expect("workflows");
        let kinds = reads.listed::<flotilla_resources::FulfilmentKind>().local("flotilla").await.expect("kinds");
        let names = workflows.into_iter().map(|held| held.metadata.name).chain(kinds.into_iter().map(|held| held.metadata.name));
        names.collect::<BTreeSet<_>>()
    };
    let before = held().await;
    let intent = ConvoyStartIntent::builder().project_ref("project".into()).name("refused".into()).branch("refused".into()).build();
    let principal = PrincipalRef::implicit_for_namespace("flotilla");
    let refused = fixture.owner.admit_convoy_start("flotilla", &intent, &principal).await.expect_err("the engine refuses it");
    assert!(refused.contains("the store is full"), "{refused}");
    assert_eq!(held().await, before);
}
