//! A launch's decision document (#5047), through admission's public start path: written once the
//! launch is admitted, with every option's odds and each exclusion's reason, from the same working
//! the draws' spans log; a store refusing it never holds or fails the start.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use flotilla_protocol::decisions::{DecisionDocument, DECISION_FORMAT};
use flotilla_resources::account_access::{ppm_of, Selection};
use flotilla_resources::decision_documents::DecisionDocuments;
use flotilla_resources::{DispatchWeightsSpec, HarnessWeights, Weight};

use crate::at_limit_tests::{limit_elsewhere, open_binding, project, start};

/// A store that keeps what it is given, or refuses every write, and records each launch it was
/// asked to write.
#[derive(Default)]
pub(crate) struct Kept {
    documents: Mutex<Vec<DecisionDocument>>,
    refuse: bool,
    written: tokio::sync::watch::Sender<Vec<String>>,
}

impl Kept {
    /// Waits for the start's write of `launch`'s document: the write is spawned, and the start
    /// never waits for it. Its task reports the outcome before it yields, so once this returns the
    /// write and its report are done.
    async fn written(&self, launch: &str) {
        let mut asked = self.written.subscribe();
        let asked = asked.wait_for(|launches| launches.iter().any(|written| written == launch));
        tokio::time::timeout(std::time::Duration::from_secs(60), asked)
            .await
            .unwrap_or_else(|_| panic!("{launch}'s decision document was never written"))
            .expect("the store is kept");
    }
}

#[async_trait::async_trait]
impl DecisionDocuments for Kept {
    async fn write(&self, document: &DecisionDocument) -> Result<(), String> {
        self.written.send_modify(|launches| launches.push(document.launch.clone()));
        if self.refuse {
            return Err("blob store lab: access denied".to_owned());
        }
        self.documents.lock().unwrap().push(document.clone());
        Ok(())
    }

    async fn read(&self, launch: &str) -> Result<Option<DecisionDocument>, String> {
        Ok(self.documents.lock().unwrap().iter().find(|document| document.launch == launch).cloned())
    }
}

/// Keeps `fixture`'s launches' decision documents, as a host's blob store does.
pub(crate) fn keep(fixture: &crate::convoy_admission::HandlerContractFixture) -> Arc<Kept> {
    let kept = Arc::new(Kept::default());
    fixture.owner.set_decision_documents(Arc::clone(&kept) as Arc<dyn DecisionDocuments>);
    kept
}

/// Why `launch`'s coder account draw ruled out `credential`, as its decision document records.
pub(crate) async fn exclusion(kept: &Kept, launch: &str, credential: &str) -> Option<String> {
    kept.written(launch).await;
    let document = kept.read(launch).await.expect("read").expect("kept");
    document.roles["coder"].accounts.first().and_then(|working| working.excluded.get(credential).cloned())
}

/// How `launch`'s coder account draw judged `credential`, as its decision document records.
pub(crate) async fn pace(kept: &Kept, launch: &str, credential: &str) -> Option<flotilla_protocol::decisions::AccountPace> {
    kept.written(launch).await;
    let document = kept.read(launch).await.expect("read").expect("kept");
    document.roles["coder"].accounts.first().and_then(|working| working.paces.get(credential).cloned())
}

/// `code` on two families Claude Code runs, at weights 3 and 1, beside the builtin rows.
fn two_families() -> DispatchWeightsSpec {
    let mut weights = DispatchWeightsSpec::builtin();
    weights.models.insert("code".to_owned(), BTreeMap::from([("strong".to_owned(), Weight(3.0)), ("fast".to_owned(), Weight(1.0))]));
    weights.harnesses.insert(
        "claude-code".to_owned(),
        HarnessWeights { weight: Weight(1.0), models: [("strong".to_owned(), "opus".into()), ("fast".to_owned(), "sonnet".into())].into() },
    );
    weights
}

// Behaviour (#5047): after a drawn start, the launch's document holds, for its role, the odds of
// every family, harness and version drawn among with what was ruled out, and its account draw:
// every candidate, each usable one's odds, the excluded one's reason, the account drawn and its
// chance, which the binding records as its one number. It names credentials, never an account
// email, and carries the format, the weights version and the seed.
#[tokio::test(start_paused = true)]
async fn a_drawn_start_keeps_every_options_odds_and_each_exclusions_reason() {
    let fixture = project(two_families()).await;
    limit_elsewhere(&fixture, "claude-b").await;
    let kept = keep(&fixture);
    let launch = start(&fixture, 3, "decided").await.expect("started");
    kept.written(&launch).await;

    let document = kept.read(&launch).await.expect("read").expect("kept");
    assert_eq!((document.format, document.launch.as_str(), document.seed), (DECISION_FORMAT, launch.as_str(), 3));
    let version = document.weights_version.as_deref().expect("the weights version");
    assert!(version.starts_with("fleet@"), "the fleet weights record's version: {version}");
    let coder = &document.roles["coder"];
    let agent = coder.agent.as_ref().expect("the agent draw's working");
    let drawn = agent.drawn.as_ref().expect("drawn");
    assert_eq!(agent.models.keys().map(String::as_str).collect::<Vec<_>>(), ["fast", "strong"], "{agent:?}");
    assert_eq!(agent.harnesses.keys().map(String::as_str).collect::<Vec<_>>(), ["claude-code"], "{agent:?}");
    assert!(!agent.versions.is_empty(), "{agent:?}");
    let codex = agent.dropped_harnesses.iter().find(|dropped| dropped.name == "codex").expect("codex ruled out");
    assert_eq!(codex.reason, "the role pins another harness");
    assert_eq!(coder.pins["agent"].value, "claude-code");
    for odds in [&agent.models, &agent.harnesses, &agent.versions] {
        assert!((odds.values().sum::<f64>() - 1.0).abs() < 1e-9, "each distribution is whole: {odds:?}");
    }
    assert_eq!(agent.models.get(&drawn.model), Some(&drawn.model_p));
    let account = coder.accounts.first().expect("the account draw's working");
    assert_eq!(account.candidates, ["claude-a", "claude-b", "claude-c", "claude-d"]);
    assert!(account.excluded["claude-b"].contains("usage limit"), "{account:?}");
    assert_eq!(account.odds.keys().map(String::as_str).collect::<Vec<_>>(), ["claude-a", "claude-c", "claude-d"]);
    let chosen = account.drawn.as_deref().expect("drawn");
    let binding = open_binding(&fixture, &launch).await;
    assert_eq!(binding.spec.credential.0.as_ref(), chosen);
    assert_eq!(account.binding.as_deref(), Some(binding.name.as_str()), "the working names the binding it opened");
    let Selection::Draw { chance_ppm, .. } = binding.spec.selection else { panic!("a drawn account") };
    assert_eq!(chance_ppm, Some(ppm_of(account.odds[chosen])), "the binding's one number is the document's chance");
    let encoded = String::from_utf8(document.encode().expect("encoded")).expect("text");
    assert!(!encoded.contains("@example.com"), "no account email: {encoded}");
}

// Behaviour (#5047): with the blob store refusing writes, the start succeeds, its binding is
// written, and the failure is reported, naming the launch.
#[tokio::test(start_paused = true)]
async fn a_refused_write_never_fails_the_start_and_is_reported() {
    let fixture = project(DispatchWeightsSpec::builtin()).await;
    let kept = Arc::new(Kept { refuse: true, ..Kept::default() });
    fixture.owner.set_decision_documents(Arc::clone(&kept) as Arc<dyn DecisionDocuments>);
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _default = tracing::dispatcher::set_default(&dispatch);
    let launch = start(&fixture, 3, "refused").await.expect("the start succeeds");
    kept.written(&launch).await;
    assert!(open_binding(&fixture, &launch).await.spec.state.value.is_open());
    let logs = logs.text();
    assert!(logs.contains("decision document was not written") && logs.contains("access denied") && logs.contains(&launch), "{logs}");
}
