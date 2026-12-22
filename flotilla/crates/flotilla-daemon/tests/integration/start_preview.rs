//! What a start would use, and what it would refuse: workflows describe themselves and their
//! inputs, and a start is refused for an input its workflow does not take. Every test drives a
//! real daemon as an operator through the verb route, on virtual time.
use flotilla_daemon_testkit::{daemon::TestDaemon, front_door::invoke_verb};
use flotilla_dummy_fleet::catalog::{self, DUMMY_FULFILMENT_KIND};
use flotilla_resources::{Convoy, InputDefinition, InputType, WorkflowStart, WorkflowTemplate};
use serde_json::{json, Value};

/// A daemon whose main socket an operator's verbs are sent through.
struct Fleet {
    fleet: TestDaemon,
    socket: std::path::PathBuf,
    _serving: flotilla_daemon_testkit::daemon::MainSocket,
    _directory: tempfile::TempDir,
}

async fn fleet() -> Fleet {
    let fleet = TestDaemon::builder().start().await;
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let serving = fleet.serve_socket(&socket);
    Fleet { fleet, socket, _serving: serving, _directory: directory }
}

impl Fleet {
    /// `verb` on the fleet's project with `params`, as an operator: its one outcome.
    async fn on_project(&self, verb: &str, params: Value) -> Value {
        let project = format!("project:{}", catalog::FLEET_PROJECT);
        let (status, answer) = invoke_verb(&self.socket, verb, &project, params).await;
        assert_eq!(status, 200, "{verb}: {answer}");
        answer["outcomes"][0].clone()
    }

    /// Gives the fleet's project its own `build` workflow: offered as "Build it", with a required
    /// choice of target platform.
    async fn with_build_workflow(&self) {
        let mut workflow = flotilla_resources::single_agent_workflow_spec();
        workflow.start = Some(WorkflowStart {
            label: "Build it".into(),
            help: Some("One agent builds the target".into()),
            prompt: Some("What should be built?".into()),
        });
        workflow.inputs = vec![InputDefinition {
            name: "target".into(),
            label: Some("Target platform".into()),
            description: Some("Which build to change".into()),
            input_type: InputType::Choice,
            options: vec!["macos".into(), "linux".into()],
            ..Default::default()
        }];
        self.fleet.apply::<WorkflowTemplate>(&format!("{}--build", catalog::FLEET_PROJECT), workflow).await;
    }
}

fn start_params(inputs: Option<Value>) -> Value {
    let mut params = json!({
        "brief": "Make the build reproducible.",
        "workflow": "build",
        "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
        "placement": DUMMY_FULFILMENT_KIND,
    });
    if let Some(inputs) = inputs {
        params["intent"] = json!({ "inputs": inputs });
    }
    params
}

// Behaviour: a start that leaves out a required input, or gives a choice input a value it does not
// offer, is refused at once with the input named, and admits nothing; with a value it offers, it
// is admitted with that input.
#[tokio::test(start_paused = true)]
async fn a_start_is_refused_for_an_input_its_workflow_does_not_take() {
    let fleet = fleet().await;
    fleet.with_build_workflow().await;

    for (inputs, expected) in
        [(None, "input `target`: this workflow needs it"), (Some(json!([["target", "windows"]])), "`windows` is not one of macos, linux")]
    {
        let outcome = fleet.on_project("convoy.start", start_params(inputs)).await;
        assert_eq!(outcome["status"], json!("refused"), "{outcome}");
        assert!(outcome["reason"].as_str().unwrap_or_default().contains(expected), "{outcome}");
    }
    assert!(fleet.fleet.list::<Convoy>().await.is_empty(), "nothing is admitted for a refused start");

    let outcome = fleet.on_project("convoy.start", start_params(Some(json!([["target", "linux"]])))).await;
    assert_eq!(outcome["status"], json!("done"), "{outcome}");
    let [convoy] = fleet.fleet.list::<Convoy>().await.try_into().expect("one convoy");
    assert_eq!(
        convoy.spec.inputs.get("target").map(|value| format!("{value:?}")),
        Some(format!("{:?}", flotilla_resources::InputValue::String("linux".into())))
    );
}
