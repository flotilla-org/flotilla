use std::{collections::BTreeMap, sync::Arc};

use flotilla_protocol::CrewCommandContext;
use flotilla_provisioning_testkit::OtherHome;
use flotilla_resources::{
    engine_records::KindRecords, ConvoySpec, CrewWorkPhase, InputMeta, Project, ProjectSpec, Repository, RepositoryKey,
    TerminalSession as ResourceTerminalSession,
};
use flotilla_store::kind_ports::ApplyMeta;

use super::{fixture, spec_fixture, Held};

/// Declares Project `island` as `spec` at the fixture's home, or at `origin` whose log the home
/// then receives.
async fn declare_island(held: &Held, origin: Option<&OtherHome>, spec: &ProjectSpec) {
    match origin {
        None => {
            held.engine.keyed::<Project>().apply("flotilla", ApplyMeta::named("island"), spec.clone()).await.expect("live Project");
        }
        Some(origin) => {
            origin.project("island", &BTreeMap::new(), &BTreeMap::new(), spec).await;
            held.engine.home.engine.receive(origin);
        }
    }
}

/// Removes Project `island` where [`declare_island`] declared it.
async fn remove_island(held: &Held, origin: Option<&OtherHome>) {
    match origin {
        None => drop(held.engine.keyed::<Project>().delete("flotilla", "island").await.expect("remove Project")),
        Some(origin) => {
            let projects = flotilla_provisioning::engine::projects::EngineProjects::open(
                Arc::clone(origin.service()),
                Arc::new(flotilla_store_testkit::PausedClock::start()),
            )
            .expect("origin projects");
            KindRecords::<Project>::delete(&projects, "island").await.expect("remove Project at its home");
            held.engine.home.engine.receive(origin);
        }
    }
}

#[hegel::test]
fn orientation_follows_live_project(tc: hegel::TestCase) {
    use flotilla_resources::{ProjectRepositoryRole, ProjectRepositorySpec};
    use hegel::generators as gs;
    // Sequences cover empty membership, additions/removals, members with and without a live
    // Repository, and every role (including multiple roles). A Project names a repository once.
    let replicated = tc.draw(gs::booleans());
    let steps = tc.draw(gs::integers::<usize>().min_value(2).max_value(5));
    let operations: Vec<_> = (0..steps)
        .map(|_| (tc.draw(gs::integers::<usize>().min_value(0).max_value(3)), tc.draw(gs::integers::<usize>().min_value(0).max_value(7))))
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).role("crew".into()).project_ref("island".into()).build();
        let (crew, surface, _probe, held) = spec_fixture(CrewWorkPhase::Working, spec).await;
        let admission = held.convoy().await;
        let repository_spec = flotilla_resources::RepositorySpec::remote("https://github.com/example/live").expect("repository spec");
        let repository_key = repository_spec.key();
        surface
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(repository_key.0.clone()).build(), repository_spec.clone())
            .await
            .expect("live Repository");
        let origin = replicated.then(|| held.engine.home.engine.other_home("project-home"));
        let origin = origin.as_deref();
        let context =
            CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();
        let unavailable = crew.crew_list_internal(&context).await.expect("crew state with missing Project");
        assert!(unavailable.project.is_none());
        assert!(unavailable.project_error.as_deref().expect("explicit charter error").contains("live Project"));
        assert_eq!(unavailable.members[0].role, "coder");
        let mut spec = ProjectSpec::builder().display_name("Island".into()).default_workflow_ref("workflow".into()).build();
        declare_island(&held, origin, &spec).await;
        for (count, role_bits) in operations {
            spec.repositories = (0..count)
                .map(|index| {
                    ProjectRepositorySpec::builder()
                        .repo(if index == 0 { repository_key.clone() } else { RepositoryKey(format!("missing-repo-{index}")) })
                        .alias(format!("member-{index}"))
                        .subpath(format!("part-{index}"))
                        .default_branch("main".into())
                        .roles(
                            [ProjectRepositoryRole::Code, ProjectRepositoryRole::Ops, ProjectRepositoryRole::Knowledge]
                                .into_iter()
                                .enumerate()
                                .filter_map(|(bit, role)| (role_bits & (1 << bit) != 0).then_some(role))
                                .collect(),
                        )
                        .build()
                })
                .collect();
            declare_island(&held, origin, &spec).await;
            let ambient = CrewCommandContext::builder().crew_id(held.session.clone()).build();
            let result = crew.crew_list_internal(&ambient).await.expect("orientation through crew identity");
            assert_eq!(result, crew.crew_list_internal(&context).await.expect("explicit orientation"));
            assert!(result.project_error.is_none(), "successful orientation clears the charter error");
            let charter = result.project.expect("live charter");
            assert_eq!((charter.namespace.as_str(), charter.name.as_str()), ("flotilla", "island"));
            assert_eq!(charter.repositories.len(), spec.repositories.len());
            for (actual, expected) in charter.repositories.iter().zip(&spec.repositories) {
                assert_eq!(actual.key, expected.repo);
                assert_eq!(actual.roles, expected.roles);
                assert_eq!(actual.alias, expected.alias);
                assert_eq!(actual.subpath, expected.subpath);
                assert_eq!(actual.default_branch, expected.default_branch);
                if actual.key == repository_key {
                    assert_eq!(actual.remotes, repository_spec.remotes());
                } else {
                    assert!(actual.remotes.is_empty(), "missing Repository retains declared membership");
                }
            }
            let current = held.convoy().await;
            assert_eq!(current.metadata.resource_version, admission.metadata.resource_version);
            assert_eq!(current.spec, admission.spec);
            assert_eq!(current.status, admission.status);
        }
        remove_island(&held, origin).await;
        let removed = crew.crew_list_internal(&context).await.expect("crew state after Project removal");
        assert!(removed.project.is_none(), "a removed charter must not fall back to admission");
        assert!(removed.project_error.is_some());
        assert_eq!(removed.members, unavailable.members);
    });
}

// A delivered-open subject suppresses the next intent. Admission returns the
// predecessor's durable reference so producers cannot latch an absent Message.

// #2952: orientation reports crew state without Message bodies: an empty history and one with
// many unrelated messages and messages for this crew give identical output.
#[tokio::test]
async fn crew_list_is_independent_of_message_history() {
    use flotilla_resources::MessageRelation;

    let (crew, _reads, _, held) = fixture(CrewWorkPhase::Working).await;
    let context = CrewCommandContext {
        crew_id: None,
        namespace: Some("flotilla".into()),
        convoy: Some(held.launch.clone()),
        vessel_ref: Some(held.vessel.clone()),
        role: Some("coder".into()),
    };
    let expected = crew.crew_list_internal(&context).await.unwrap();
    assert_eq!(expected.members[0].role, "coder");
    // History on the engine, past several pages of its scans and index reads: messages to other
    // convoys' seats and to this crew's own.
    let primitives = held.messages().primitives();
    for index in 0..103 {
        let receiver = if index < 100 { format!("flotilla/other-{index}/work/coder") } else { held.receiver("work", "coder") };
        let inbox = flotilla_resources::convoy::engine::role_inbox(&receiver).unwrap();
        let sender = flotilla_engine_messages_testkit::party("system:turn-rules");
        primitives
            .admit(&format!("inbox-{index}"), &flotilla_messaging::Intent::new(sender, inbox, MessageRelation::System, "test"))
            .await
            .unwrap();
    }
    let response = crew.crew_list_internal(&context).await.unwrap();
    assert_eq!(response, expected, "history must not affect crew state");
    assert!(serde_json::to_value(response).unwrap()["members"][0].get("messages").is_none(), "orientation has no inbox wire field");
}

/// Seats a vessel serves, answered from a fixed map, as the engine's port would.
struct FixedSeats(BTreeMap<String, flotilla_resources::ReadResourceObject<ResourceTerminalSession>>);

#[async_trait::async_trait]
impl flotilla_resources::vessel_seats::VesselSeats for FixedSeats {
    async fn seats(
        &self,
        _namespace: &str,
        _vessel_ref: &str,
    ) -> Result<BTreeMap<String, flotilla_resources::ReadResourceObject<ResourceTerminalSession>>, String> {
        Ok(self.0.clone())
    }
}

// Behaviour (#3629 layer 8): `crew list` asks which seats the vessel serves through one read port.
#[tokio::test(start_paused = true)]
async fn crew_list_reads_a_vessels_seats_through_one_port() {
    let (mut crew, surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
    let context = CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build();

    // The port's answer: another session serving the seat, stopped.
    let mut session = surface.keyed::<ResourceTerminalSession>().get("flotilla", "session").await.expect("session");
    session.metadata.name = "session-launch-2".into();
    session.status =
        Some(flotilla_resources::TerminalSessionStatus { phase: flotilla_resources::TerminalSessionPhase::Stopped, ..Default::default() });
    let seats = BTreeMap::from([(
        "coder".to_owned(),
        flotilla_resources::ReadResourceObject { object: session, provenance: flotilla_resources::ResourceProvenance::Local },
    )]);
    Arc::get_mut(&mut crew).expect("unique service").vessel_seats = Arc::new(FixedSeats(seats));
    let served = crew.crew_list_internal(&context).await.expect("crew state");
    assert_eq!(served.members[0].state, "stopped", "the port's answer");
}
