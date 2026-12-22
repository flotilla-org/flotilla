//! A launch's decision document (#5047), kept beside the session logs in the fleet's blob store:
//! `convoy explain` shows it, read from the store, before and after a restart, and the daemon serves
//! the same document to other clients; with no store, explain says it cannot be read.

use std::collections::BTreeMap;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::{
    catalog::{CrewMix, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER,
};
use flotilla_protocol::{commands::CommandValue, decisions::DecisionDocument, CommandAction, ConvoyExplanation, ExplainedDecisions};
use flotilla_resources::{dispatch_weights::FLEET_WEIGHTS, DispatchWeights, DispatchWeightsSpec, HarnessWeights, Weight};

/// The fleet's weights, as an operator applies them: `coding` over two families the dummy harness
/// runs, at 3 to 1, and Claude Code beside it, which the dummy crews' pin on their harness rules out.
fn weights() -> DispatchWeightsSpec {
    let families = BTreeMap::from([("strong".to_owned(), Weight(3.0)), ("fast".to_owned(), Weight(1.0))]);
    let runs = |strong: &str, fast: &str| [("strong".to_owned(), strong.into()), ("fast".to_owned(), fast.into())].into();
    DispatchWeightsSpec {
        models: BTreeMap::from([("coding".to_owned(), families)]),
        harnesses: BTreeMap::from([
            (DUMMY_AGENT_ADAPTER.to_owned(), HarnessWeights { weight: Weight(1.0), models: runs("dummy-strong", "dummy-fast") }),
            ("claude-code".to_owned(), HarnessWeights { weight: Weight(1.0), models: runs("opus", "sonnet") }),
        ]),
        ..DispatchWeightsSpec::default()
    }
}

async fn explain(daemon: &TestDaemon, convoy: &str) -> ConvoyExplanation {
    match daemon.execute(CommandAction::QueryExplainConvoy { namespace: None, name: convoy.to_owned() }).await {
        CommandValue::ConvoyExplanation(explanation) => *explanation,
        other => panic!("explain {convoy}: {other:?}"),
    }
}

/// The launch's document as `convoy explain` reads it.
async fn explained(daemon: &TestDaemon, convoy: &str) -> DecisionDocument {
    match explain(daemon, convoy).await.decisions {
        Some(ExplainedDecisions::Kept { document }) => *document,
        other => panic!("no decision document for {convoy}: {other:?}"),
    }
}

// Behaviour (#5047): after a drawn start, `convoy explain` shows the launch's document from the
// blob store: its role's odds of every family, harness and version, and each harness and family
// ruled out with why. The daemon's read serves the same document, and after a restart the earlier
// launch is still explained.
#[tokio::test(start_paused = true)]
async fn a_drawn_launch_is_explained_from_the_blob_store_after_a_restart() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().session_log_store(true).start().await;
    daemon.apply::<DispatchWeights>(FLEET_WEIGHTS, weights()).await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // The write runs off the start's path: the daemon says when it has kept the document.
    crate::logged(&logs, &["kept the launch's decision document", &convoy]).await;
    let document = explained(&daemon, &convoy).await;
    assert_eq!(document.launch, convoy);
    assert!(document.weights_version.as_deref().is_some_and(|version| version.starts_with("fleet@")), "{document:?}");
    let (role, decision) = document.roles.iter().next().expect("the crew's role");
    let agent = decision.agent.as_ref().unwrap_or_else(|| panic!("{role}: the agent draw's working"));
    let drawn = agent.drawn.as_ref().expect("drawn");
    assert_eq!((agent.models.get("strong"), agent.models.get("fast")), (Some(&0.75), Some(&0.25)), "{agent:?}");
    assert_eq!(agent.models.get(&drawn.model), Some(&drawn.model_p));
    assert_eq!(agent.harnesses.keys().map(String::as_str).collect::<Vec<_>>(), [DUMMY_AGENT_ADAPTER]);
    let claude = agent.dropped_harnesses.iter().find(|dropped| dropped.name == "claude-code").expect("claude-code ruled out");
    assert_eq!(claude.reason, "the role pins another harness");
    let served = daemon.execute(CommandAction::QueryDecisionDocument { launch: convoy.clone() }).await;
    assert_eq!(served, CommandValue::Decisions(Box::new(ExplainedDecisions::Kept { document: Box::new(document.clone()) })));

    let daemon = daemon.restart().await;
    assert_eq!(explained(&daemon, &convoy).await, document, "an earlier launch is still explained after a restart");
}

// Behaviour (#5047): on a host with no blob store, the start succeeds and `convoy explain` says
// the document cannot be read, and why, rather than showing no options.
#[tokio::test(start_paused = true)]
async fn without_a_blob_store_explain_says_the_document_is_unavailable() {
    let daemon = TestDaemon::builder().start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    match explain(&daemon, &convoy).await.decisions {
        Some(ExplainedDecisions::Unavailable { launch, reason }) => {
            assert_eq!(launch, convoy);
            assert!(reason.contains("[[blob_stores]]"), "{reason}");
        }
        other => panic!("unavailable: {other:?}"),
    }
}
