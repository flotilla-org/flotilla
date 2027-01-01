//! `flotilla wait`: blocks until the agent session that runs it has a message. It is `session.wait`
//! called again and again, as the session `flotilla mcp` is from the same shell, so an agent whose
//! harness runs it in the background is woken by its crew.
use std::time::Duration;

#[cfg(unix)]
use flotilla_client::{
    crew_verbs::{self, Failed},
    DaemonEndpoint,
};
use flotilla_protocol::{output::OutputFormat, SessionOpen};
#[cfg(unix)]
use flotilla_protocol::{
    verbs::{read_outcome, Invocation},
    SessionCall,
};
use serde_json::Value;
#[cfg(unix)]
use serde_json::{json, Map};

use crate::cli::args::{Cli, WaitArgs};

/// Why a crew does not wait for its messages.
pub const TYPED_TO_A_CREW: &str = "a crew's messages are typed to it as its next turn, so it has none to wait for: end your turn instead";

/// Why whoever runs this has no messages it can wait for.
const NO_CONVERSATION: &str = "`flotilla wait` waits for an agent session's messages, and no agent's conversation is named here: its \
                               harness sets neither CLAUDE_CODE_SESSION_ID nor CODEX_THREAD_ID. A person's messages are in \
                               `flotilla message inbox`";

/// The exit status when the timeout passed with no news.
pub const NO_NEWS_EXIT: i32 = 3;

/// The longest one `session.wait` waits; it is called again to wait on.
#[cfg(unix)]
const ONE_CALL: Duration = Duration::from_secs(180);

/// Between looks for a daemon that went away.
#[cfg(unix)]
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// What a wait came to: `session.wait`'s answer, either way.
#[derive(Debug)]
pub enum Waited {
    News(Value),
    NoNews(Value),
}

/// Waits as `args` say, prints what came and exits with its status.
pub async fn run_wait(cli: &Cli, args: WaitArgs, format: OutputFormat) -> color_eyre::Result<()> {
    use color_eyre::eyre::Report;
    super::connection::reset_sigpipe();
    let agent = may_wait(&args, &super::verbs::claims(), super::connection::running_agent()).map_err(Report::msg)?;
    #[cfg(unix)]
    {
        let daemon = super::connection::answering(cli).await.map_err(Report::msg)?;
        let timeout = args.timeout.map(Duration::from_secs);
        let (answer, news) = match wait(&daemon, &agent, &args.received, timeout).await.map_err(Report::msg)? {
            Waited::News(answer) => (answer, true),
            Waited::NoNews(answer) => (answer, false),
        };
        match format {
            OutputFormat::Human => println!("{}", serde_json::to_string_pretty(&answer)?),
            OutputFormat::Json => println!("{answer}"),
        }
        if !news {
            std::process::exit(NO_NEWS_EXIT);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (cli, agent, format);
        Err(Report::msg("wait reaches the daemon over a local Unix socket, which this platform does not host"))
    }
}

/// The agent whose messages `args` wait for, run with a crew's `claims` or in `agent`; else why not.
fn may_wait(
    args: &WaitArgs,
    claims: &std::collections::BTreeMap<String, String>,
    agent: Option<SessionOpen>,
) -> Result<SessionOpen, String> {
    for (flag, given) in [("--namespace", args.namespace.is_some()), ("--fresher-than", args.fresher_than.is_some())] {
        if given {
            return Err(format!("`{flag}` says more of a `--for` condition, and this wait has none: it is for this session's messages"));
        }
    }
    if claims.contains_key("FLOTILLA_CREW_ROLE") {
        return Err(TYPED_TO_A_CREW.into());
    }
    agent.ok_or_else(|| NO_CONVERSATION.into())
}

/// Waits on `daemon` for the messages of `agent`'s session, which has read `received`, at most
/// `timeout`. A daemon that goes away is waited for: the messages are stored, and wait for it too.
#[cfg(unix)]
pub async fn wait(daemon: &DaemonEndpoint, agent: &SessionOpen, received: &[String], timeout: Option<Duration>) -> Result<Waited, String> {
    let deadline = timeout.and_then(|timeout| tokio::time::Instant::now().checked_add(timeout));
    let mut received = received;
    let mut not_received = None;
    let mut told = false;
    loop {
        let why = match attend(daemon, agent, &mut received, &mut not_received, deadline).await {
            Ok(waited) => return Ok(waited),
            Err(Ended::Refused(why)) => return Err(why),
            Err(Ended::Away(why)) => why,
        };
        if !told {
            eprintln!("flotillad went away ({why}); waiting for it to come back");
            told = true;
        }
        let again = tokio::time::Instant::now() + LOOK_AGAIN;
        if let Some(deadline) = deadline.filter(|deadline| *deadline <= again) {
            tokio::time::sleep_until(deadline).await;
            return Err(format!("flotillad went away and was not back when the wait ended: {why}"));
        }
        tokio::time::sleep_until(again).await;
    }
}

/// Why one connection's waiting ended without an answer.
#[cfg(unix)]
enum Ended {
    Refused(String),
    /// The daemon stopped, and may have started again since.
    Away(String),
}

#[cfg(unix)]
impl From<Failed> for Ended {
    fn from(failed: Failed) -> Self {
        match failed {
            // 503: it is stopping. 409: the session's stream is closed, as when the daemon restarted since it was opened.
            Failed::Unsent(why) | Failed::Unanswered(why) | Failed::Refused { status: 409 | 503, message: why } => Self::Away(why),
            Failed::Refused { message, .. } | Failed::Unreadable(message) => Self::Refused(message),
        }
    }
}

/// Waits over one connection of the session, until news, `deadline`, or the daemon goes away.
/// `received` is emptied once the daemon has taken it, and what it could not take is in `not_received`.
#[cfg(unix)]
async fn attend(
    daemon: &DaemonEndpoint,
    agent: &SessionOpen,
    received: &mut &[String],
    not_received: &mut Option<Value>,
    deadline: Option<tokio::time::Instant>,
) -> Result<Waited, Ended> {
    let claims = Default::default();
    let stream = daemon.open().await.map_err(Ended::Away)?;
    let (opened, mut held) = crew_verbs::open_session(stream, agent, &claims).await?;
    let session = opened.session.ok_or_else(|| Ended::Refused(TYPED_TO_A_CREW.into()))?;
    let call = SessionCall { session, thread: agent.conversation.clone() };
    // Nothing more arrives on the session's stream: a read of it ends as the daemon closes it.
    let mut nothing = tokio::io::sink();
    let closed = tokio::io::copy(&mut held, &mut nothing);
    tokio::pin!(closed);
    loop {
        let left = deadline.map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()));
        let timeout = left.map_or(ONE_CALL, |left| left.min(ONE_CALL));
        let invocation = Invocation {
            invocation: uuid::Uuid::new_v4().to_string(),
            subjects: Vec::new(),
            params: Map::from_iter([
                ("received".to_owned(), json!(*received)),
                ("timeout".to_owned(), json!(format!("{}ms", timeout.as_millis()))),
            ]),
        };
        let stream = daemon.open().await.map_err(Ended::Away)?;
        let invoked = tokio::select! {
            biased;
            _ = &mut closed => return Err(Ended::Away("it closed this session's connection".into())),
            invoked = crew_verbs::asked(stream, "session.wait", &invocation, &claims, Some(&call)) => invoked?,
        };
        let outcome = invoked.outcomes.first().ok_or_else(|| Ended::Refused("session.wait answered nothing".into()))?;
        let mut answer = read_outcome(outcome).map_err(|not_done| Ended::Refused(not_done.to_string()))?.cloned().unwrap_or_default();
        *received = &[];
        if let Some(refused) = answer.get("not_received") {
            *not_received = Some(refused.clone());
        } else if let Some(refused) = &not_received {
            answer["not_received"] = refused.clone();
        }
        if answer["events"].as_array().is_some_and(|events| !events.is_empty()) {
            return Ok(Waited::News(answer));
        }
        if deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now()) {
            return Ok(Waited::NoNews(answer));
        }
    }
}
