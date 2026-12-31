//! The listing of stalled crews over homes that answer, do not, and have none.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_core::owner_calls::{Called, HomeAnswer, NoAnswer, OwnerCalls};
use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
use flotilla_protocol::{
    call::{CallEvent, CommandCall},
    Command, CommandAction, CommandValue, CrewStallRow, CrewStallsResponse,
};
use flotilla_resources::ConvoySpec;
use flotilla_state_machines::machines::{
    awaiting_reply::{Awaited, AwaitingReplySpec},
    message::MessageRef,
};

use super::{empty_daemon_named, make_remote_command_router};

/// Home `home` with one convoy, named after it; with `stalled`, its crew's open stall record too.
async fn home_with_a_convoy(home: &str, stalled: bool) -> (EngineHome, String) {
    let engine = EngineHome::open(home);
    let spec = ConvoySpec::builder().workflow_ref("scratch".into()).project_ref("flotilla".into()).role(home.into()).build();
    let launch = engine.admit(&format!("work-{home}"), spec, single_agent("coder")).await;
    if stalled {
        let project = flotilla_address::Address::project("flotilla").expect("project");
        let seat = flotilla_resources::convoy::engine::seat_address(&project, &launch, "coder").expect("the coder's seat");
        let record = AwaitingReplySpec {
            message: MessageRef::new("stall-report", home),
            sender: seat.clone(),
            recipient: "project:flotilla/role:governor".parse().expect("recipient"),
            subject: Some(seat),
            kind: flotilla_resources::STALL_KIND.into(),
            awaited: Awaited::Reply,
            deadline: None,
            report: Some("replicated".into()),
            stall_reason: None,
            proposed_disposition: None,
        };
        let records = flotilla_engine_messages::awaiting::AwaitingReplies::open(home, engine.service()).expect("records");
        records.record(record, flotilla_schema::Timestamp(0)).expect("the stall record");
    }
    (engine, launch)
}

/// `convoy`'s stall as its home notes it.
fn noted(convoy: &str) -> CrewStallRow {
    CrewStallRow::builder()
        .namespace("flotilla".into())
        .project("flotilla".into())
        .convoy(convoy.into())
        .convoy_display_name(convoy.into())
        .vessel("work".into())
        .role("coder".into())
        .evidence("noted".into())
        .age_seconds(60)
        .cause_group("noted".into())
        .shared_cause_count(1)
        .artifacts(Vec::new())
        .build()
}

/// Homes of which only `prompt` answers, with `rows`; it keeps which were asked.
struct Homes {
    asked: Mutex<Vec<String>>,
    rows: Vec<CrewStallRow>,
}

#[async_trait]
impl OwnerCalls for Homes {
    async fn call(&self, home: &str, call: CommandCall, _: &mut (dyn FnMut(CallEvent) + Send)) -> Called {
        assert_eq!(call.command.action, CommandAction::QueryCrewStalls { full: true });
        self.asked.lock().expect("asked").push(home.to_owned());
        if home != "prompt" {
            return std::future::pending().await;
        }
        let stalls = CrewStallsResponse { rows: self.rows.clone(), ..Default::default() };
        Called::Answered(Box::new(CommandValue::CrewStalls(Box::new(stalls))), Default::default())
    }

    async fn get(&self, _: &str, _: &str, _: &str) -> Result<HomeAnswer, NoAnswer> {
        Err(NoAnswer::Unreachable("no reads here".into()))
    }
}

// Behaviour (#5961): the homes with a stall listed here are asked at once, within one limit, and no
// other home is. Homes that hang cost the listing that limit once, and their rows keep what replicated
// and name them. A row a home gives of another home's convoy, as an
// earlier build does, is not listed, whether or not that convoy has a stall here.
#[tokio::test(start_paused = true)]
async fn homes_that_hang_hold_the_stalls_up_once_and_are_named() {
    let (_temp, daemon) = empty_daemon_named("here").await;
    let mut launches = Vec::new();
    for (home, stalled) in [("prompt", true), ("hangs", true), ("hangs-too", true), ("calm", false)] {
        let (engine, launch) = home_with_a_convoy(home, stalled).await;
        flotilla_provisioning_testkit::replicate_home(engine.service(), home, &daemon.decided_store());
        launches.push(launch);
    }
    let homes = Arc::new(Homes { asked: Mutex::default(), rows: [&launches[0], &launches[1], &launches[3]].map(|of| noted(of)).to_vec() });
    daemon.install_owner_calls(Arc::clone(&homes) as _).expect("the way to other homes");

    let query = Command::builder().action(CommandAction::QueryCrewStalls { full: true }).build();
    let began = tokio::time::Instant::now();
    let listed = make_remote_command_router(&daemon).dispatch_query(query, uuid::Uuid::nil()).await.expect("stalls");
    let took = began.elapsed();
    let CommandValue::CrewStalls(listed) = listed else { panic!("{listed:?}") };
    assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(4), "two homes hang within one limit: {took:?}");

    let mut asked = homes.asked.lock().expect("asked").clone();
    asked.sort();
    assert_eq!(asked, ["hangs", "hangs-too", "prompt"]);
    let row = |launch: &str| {
        let rows: Vec<_> = listed.rows.iter().filter(|row| row.convoy == launch).collect();
        <[_; 1]>::try_from(rows).unwrap_or_else(|rows| panic!("one row of {launch}: {rows:?}"))[0].clone()
    };
    assert_eq!(listed.rows.len(), 3, "{:?}", listed.rows);
    assert_eq!(row(&launches[0]), noted(&launches[0]));
    for (home, launch) in [("hangs", &launches[1]), ("hangs-too", &launches[2])] {
        let row = row(launch);
        assert_eq!((row.vessel.as_deref(), row.evidence.as_deref()), (Some("work"), Some("replicated")));
        let why = format!("{home} did not answer: nothing came within 3 seconds");
        assert_eq!(row.not_known_here.as_deref(), Some(why.as_str()));
    }
}
