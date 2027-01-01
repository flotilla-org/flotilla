//! Another home's flotillad front door, reached through the Binding this account's Tender holds of
//! its publication: the way a command is run at, and a message admitted at, the home that owns it.
//! This host's Tender says whether its Binding reaches it. The home sees the call as this host's,
//! by the name its Trusted Group gives this host's instance, acting for the caller the call names.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use async_trait::async_trait;
use bytes::Bytes;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_core::owner_calls::{Called, HomeAnswer, NoAnswer, OwnerCalls};
use flotilla_protocol::{
    call::{CallEvent, CommandCall, UNREADABLE_COMMAND},
    result_set::{front_door_home, FLEET_HEADER},
    versions::{Interface, VersionRange, Versions, HEADER, HOSTS_NAME_UNREADABLE},
};
use flotilla_schema::{reads::operation, Token};
use futures::StreamExt;
use http_body_util::BodyExt;
use hyper::{body::Incoming, http::request::Builder, Response};
use rigging_http_wire::{Encoding, Items};
use tender_types::{api::BindingEntry, BindingState, UnavailableReason};
use tokio_util::task::AbortOnDropHandle;
use tracing::{debug, Instrument};

use super::tender_link::TenderControl;

/// Where other homes' front doors are.
#[async_trait]
pub trait FrontDoors: Send + Sync {
    /// The local endpoint of `home`'s front door, or why it is known unreachable.
    async fn door(&self, home: &str) -> Result<PathBuf, String>;

    /// The name of the host behind `home`'s front door, if this host's way there knows one.
    async fn name_of(&self, _home: &str) -> Option<String> {
        None
    }
}

/// Calls other homes' front doors, as `doors` finds them.
pub struct FrontDoorCalls {
    daemon: Weak<InProcessDaemon>,
    doors: Arc<dyn FrontDoors>,
}

impl FrontDoorCalls {
    pub fn new(daemon: &Arc<InProcessDaemon>, doors: Arc<dyn FrontDoors>) -> Self {
        Self { daemon: Arc::downgrade(daemon), doors }
    }
}

#[async_trait]
impl OwnerCalls for FrontDoorCalls {
    async fn call(&self, home: &str, call: CommandCall, progress: &mut (dyn FnMut(CallEvent) + Send)) -> Called {
        let Some(daemon) = self.daemon.upgrade() else { return Called::Unreachable("the daemon is shutting down".into()) };
        let named = daemon.home_named(home).await;
        let theirs = daemon.home_hosts_versions(home).await;
        let (versions, fleet) = (daemon.versions(), daemon.fleet_name());
        let speaking = match theirs.map(|theirs| versions.agree(Interface::Hosts, theirs, "this host", &named)) {
            Some(Ok(version)) => version,
            // Every version this host may call reads what the oldest of them is sent.
            None => versions.range(Interface::Hosts).oldest,
            Some(Err(refusal)) => {
                let refusal = refusal.to_string();
                daemon.tell_incompatible(home, &refusal);
                return Called::Incompatible(refusal);
            }
        };
        let door = match self.doors.door(home).await {
            Ok(door) => door,
            Err(reason) => return Called::Unreachable(reason),
        };
        match run(&door, &call, speaking, &Caller { versions, fleet }, progress).await {
            Ok(Ran::Called(called)) => called,
            Ok(Ran::BadRequest { unreadable, message }) if unreadable || theirs.is_some_and(reads_badly) => {
                debug!(%home, %message, "a home could not read a command");
                let refusal = older_build(&named);
                daemon.tell_incompatible(home, &refusal);
                Called::Incompatible(refusal)
            }
            Ok(Ran::BadRequest { message, .. }) => Called::Refused(message),
            Err(NoHead::NotOpened(reason)) => Called::Unreachable(format!("{}: {reason}", door_of(&named, home))),
            Err(NoHead::Unheard(reason)) => Called::Unheard(format!("{}: {reason}", door_of(&named, home))),
        }
    }

    async fn get(&self, home: &str, target: &str, accept: &str) -> Result<HomeAnswer, NoAnswer> {
        let daemon = self.daemon.upgrade().ok_or_else(|| NoAnswer::Unreachable("the daemon is shutting down".into()))?;
        let named = daemon.home_named(home).await;
        if let Some(theirs) = daemon.home_hosts_versions(home).await {
            daemon
                .versions()
                .agree(Interface::Hosts, theirs, "this host", &named)
                .map_err(|refusal| NoAnswer::Incompatible(refusal.to_string()))?;
        }
        let door = self.doors.door(home).await.map_err(NoAnswer::Unreachable)?;
        let answer = get(&door, target, accept, &Caller { versions: daemon.versions(), fleet: daemon.fleet_name() }).await;
        answer.map_err(|(NoHead::NotOpened(reason) | NoHead::Unheard(reason))| {
            NoAnswer::Unreachable(format!("{}: {reason}", door_of(&named, home)))
        })
    }

    async fn name_of(&self, home: &str) -> Option<String> {
        self.doors.name_of(home).await
    }
}

/// Why a request to a front door has no answer.
enum NoHead {
    /// It was not sent.
    NotOpened(String),
    /// It was sent, or may have been, and the connection broke.
    Unheard(String),
}

impl From<String> for NoHead {
    fn from(reason: String) -> Self {
        Self::NotOpened(reason)
    }
}

/// What this host states of itself at a front door.
struct Caller<'a> {
    versions: Versions,
    fleet: Option<&'a str>,
}

/// Sends `request` with `body` to the front door whose local endpoint is `door`, as `from`: the response, and the connection it comes over, which ends when dropped.
async fn send(
    door: &Path,
    mut request: Builder,
    body: Vec<u8>,
    from: &Caller<'_>,
) -> Result<(Response<Incoming>, AbortOnDropHandle<hyper::Result<()>>), NoHead> {
    let stream = flotilla_transport::traffic::connect_unix(door).await.map_err(|error| error.to_string())?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.map_err(|error| error.to_string())?;
    let connection = AbortOnDropHandle::new(tokio::spawn(connection.instrument(operation("front door call"))));
    // The caller's trace continues at the home.
    for (name, value) in flotilla_tracing::inject() {
        request = request.header(name, value);
    }
    if let Some(fleet) = from.fleet {
        request = request.header(FLEET_HEADER, fleet);
    }
    let request = request
        .header(hyper::header::HOST, "flotilla.local")
        .header(HEADER, from.versions.range(Interface::Hosts).to_string())
        .body(http_body_util::Full::new(Bytes::from(body)))
        .map_err(|error| error.to_string())?;
    // The home answers through another process (Tender): its answer is the runtime's own work.
    let _busy = rigging_process::busy::busy();
    let response = sender.send_request(request).await.map_err(|error| NoHead::Unheard(error.to_string()))?;
    Ok((response, connection))
}

/// GETs `target` at the front door whose local endpoint is `door`, as `from`.
async fn get(door: &Path, target: &str, accept: &str, from: &Caller<'_>) -> Result<HomeAnswer, NoHead> {
    let request = hyper::Request::get(target).header(hyper::header::ACCEPT, accept);
    let (response, connection) = send(door, request, Vec::new(), from).await?;
    let content_type = response.headers().get(hyper::header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    Ok(HomeAnswer {
        status: response.status().as_u16(),
        content_type: content_type.unwrap_or_default().to_owned(),
        body: response
            .into_body()
            .into_data_stream()
            .map(move |bytes| {
                let _connection = &connection;
                bytes.map_err(io::Error::other)
            })
            .boxed(),
    })
}

/// Whether a build of `theirs` answers a command it cannot read as any other bad request.
///
/// Shim `hosts-without-unreadable-code`: retires when the interface's oldest version reaches
/// [`HOSTS_NAME_UNREADABLE`].
fn reads_badly(theirs: VersionRange) -> bool {
    theirs.current < HOSTS_NAME_UNREADABLE
}

/// Why `named`'s home did not run a command its build cannot read.
fn older_build(named: &str) -> String {
    format!("{named} runs an older build of flotilla that does not take this command: update flotilla on {named}")
}

/// What came of a call that was answered.
#[derive(Debug, PartialEq)]
enum Ran {
    Called(Called),
    /// The home refused it as a bad request: `unreadable` when it says its build cannot read the
    /// command.
    BadRequest {
        unreadable: bool,
        message: String,
    },
}

/// Makes `call` at the front door whose local endpoint is `door`, as `from`, in the version
/// `speaking` of the hosts' interface, following its progress until its outcome. `Err` is a call
/// that was never answered.
async fn run(
    door: &Path,
    call: &CommandCall,
    speaking: u32,
    from: &Caller<'_>,
    progress: &mut (dyn FnMut(CallEvent) + Send),
) -> Result<Ran, NoHead> {
    let request = hyper::Request::post("/v1/commands")
        .header(hyper::header::ACCEPT, Encoding::Cbor.sequence_type())
        .header(hyper::header::CONTENT_TYPE, Encoding::Cbor.content_type());
    // What a query answers follows the head through Tender, and is the runtime's own work too. A
    // command may wait on a timer at its home, which a runtime held busy would never reach.
    let _answer = call.command.action.is_query().then(rigging_process::busy::busy);
    // Dropping the call closes the connection, which cancels the command.
    let (response, _connection) = send(door, request, Interface::Hosts.speaking(speaking, || Encoding::Cbor.encode(call))?, from).await?;
    let status = response.status();
    let mut body = response.into_body();
    if !status.is_success() {
        let refusal = body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
        let refusal = flotilla_cbor::from_slice::<serde_json::Value>(&refusal, &rigging_http_wire::LIMITS)
            .ok()
            .or_else(|| serde_json::from_slice(&refusal).ok())
            .unwrap_or_default();
        let said = |field: &str| refusal.get(field).and_then(serde_json::Value::as_str);
        let message = said("message").map_or_else(|| status.to_string(), str::to_owned);
        return Ok(if status == hyper::StatusCode::BAD_REQUEST {
            Ran::BadRequest { unreadable: said("code") == Some(UNREADABLE_COMMAND), message }
        } else {
            Ran::Called(Called::Refused(message))
        });
    }
    let mut items = Items::new(Encoding::Cbor);
    loop {
        match body.frame().await {
            None => return Ok(Ran::Called(Called::Lost("its front door ended the call before the command finished".into()))),
            Some(Err(error)) => return Ok(Ran::Called(Called::Lost(format!("its front door's call broke: {error}")))),
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else { continue };
                items.push(&data);
            }
        }
        loop {
            match items.take::<CallEvent>() {
                Ok(None) => break,
                Ok(Some(CallEvent::Finished { result, written })) => {
                    let written = written.into_iter().map(|(home, position)| Token::new(home, position)).collect();
                    return Ok(Ran::Called(Called::Answered(Box::new(result), written)));
                }
                Ok(Some(event)) => progress(event),
                Err(error) => return Ok(Ran::Called(Called::Lost(format!("its front door's call is unreadable: {error}")))),
            }
        }
    }
}

/// Other homes' front doors through the Bindings this account's Tender instance holds of their
/// publications.
pub struct TenderDoors {
    daemon: Weak<InProcessDaemon>,
    /// This account's Tender runtime directory, or why there is none.
    tender: Result<PathBuf, String>,
    /// This host's fleet: only its front doors are called (#4980).
    fleet: String,
}

impl TenderDoors {
    pub fn new(daemon: &Arc<InProcessDaemon>, tender: Result<PathBuf, String>, fleet: String) -> Self {
        Self { daemon: Arc::downgrade(daemon), tender, fleet }
    }

    /// The name Tender's trusted group gives the member that publishes `home`'s front door.
    async fn member_name(&self, home: &str) -> Option<String> {
        let control = TenderControl::open(self.tender.as_ref().ok()?).ok()?;
        let bindings = control.bindings().await.ok()?;
        let owner = bindings
            .iter()
            .find(|binding| front_door_home(&self.fleet, &binding.publication.name) == Some(home))
            .and_then(|binding| binding.publication.scope.owner())?;
        let members = control.trusted().await.ok()?;
        members.into_iter().find(|member| member.fingerprint == owner).map(|member| member.instance.name)
    }
}

#[async_trait]
impl FrontDoors for TenderDoors {
    async fn name_of(&self, home: &str) -> Option<String> {
        self.member_name(home).await
    }

    async fn door(&self, home: &str) -> Result<PathBuf, String> {
        let daemon = self.daemon.upgrade().ok_or("the daemon is shutting down")?;
        let door = door_of(&daemon.home_named(home).await, home);
        let runtime = self.tender.as_ref().map_err(|reason| format!("this host reaches no Tender instance: {reason}"))?;
        let bindings = TenderControl::open(runtime)?
            .bindings()
            .await
            .map_err(|error| format!("this host's Tender instance did not list its Bindings: {error}"))?;
        // The Binding whose publication names `home` in this fleet; of several, an available one first.
        let binding = bindings
            .into_iter()
            .filter(|binding: &BindingEntry| front_door_home(&self.fleet, &binding.publication.name) == Some(home))
            .min_by_key(|binding| !matches!(binding.state, BindingState::Available { .. }));
        match binding.map(|binding| (binding.state, binding.local_endpoint, binding.unnamed)) {
            Some((BindingState::Available { .. }, endpoint, _)) => Ok(endpoint),
            Some((BindingState::Unavailable { .. }, _, Some(cause))) => {
                Err(format!("{door}: its Tender refuses every connection, as it can't name their callers: {cause}"))
            }
            Some((BindingState::Unavailable { reason, .. }, _, None)) => Err(format!(
                "{door}: {}",
                match reason {
                    UnavailableReason::PublisherUnavailable => "its publisher is unavailable",
                    UnavailableReason::RouteUnavailable => "no route reaches it",
                    UnavailableReason::Withdrawn => "it is withdrawn",
                }
            )),
            Some((BindingState::Revoked, ..)) => Err(format!("{door}: its audience no longer admits this machine")),
            None => Err(format!("{door}: this host holds no Binding of it")),
        }
    }
}

/// `home`'s front door as a refusal names it: by the host behind it, and by the home too when the
/// host is named otherwise, since one host's Tender can carry several homes' doors.
fn door_of(named: &str, home: &str) -> String {
    if named == home {
        format!("{home}'s front door")
    } else {
        format!("{named}'s front door for home {home}")
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{Command, CommandAction, CommandValue};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
    };

    use super::*;

    const FROM: Caller<'_> = Caller { versions: Versions::BUILD, fleet: None };

    /// What a home answering `body`, a bad request, makes of a call.
    async fn answered(body: &str) -> Ran {
        let sockets = tempfile::Builder::new().prefix("fd-").tempdir_in("/tmp").expect("socket directory");
        let door = sockets.path().join("door.sock");
        let listener = UnixListener::bind(&door).expect("a door");
        let answer = format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
        let home = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("a call");
            let _ = stream.read(&mut [0; 4096]).await;
            stream.write_all(answer.as_bytes()).await.expect("the answer");
        });
        let action = CommandAction::ProjectRolesRead { project: "app".into() };
        let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: None };
        let Ok(ran) = run(&door, &call, Interface::Hosts.range().current, &FROM, &mut |_| {}).await else { panic!("no answer") };
        home.await.expect("the home answered");
        ran
    }

    // Behaviour (#5633): a home that cannot read a command says so by a code; one on a build before
    // the code is known by its version, and its answer, which lists every command it reads, is not
    // passed on.
    #[tokio::test]
    async fn a_command_an_older_build_cannot_read_is_told_from_a_bad_request() {
        let message = "unknown variant `project_roles_read`, expected one of `checkout`, `refresh`".to_owned();
        let before = answered(&serde_json::json!({"code": "command_error", "message": message}).to_string()).await;
        assert_eq!(before, Ran::BadRequest { unreadable: false, message: message.clone() });
        let named = answered(&serde_json::json!({"code": UNREADABLE_COMMAND, "message": message}).to_string()).await;
        assert_eq!(named, Ran::BadRequest { unreadable: true, message });
        assert!(reads_badly(VersionRange::new(23, 25)) && !reads_badly(Interface::Hosts.range()));
        assert_eq!(older_build("kiwi"), "kiwi runs an older build of flotilla that does not take this command: update flotilla on kiwi");
    }

    // Behaviour (#6129): a query's answer is waited for to its end with the paused clock still, so a
    // deadline around the call does not lapse while the answer is on its way, however long after
    // its head. The home sends each event only once the one before it was read.
    #[tokio::test(start_paused = true)]
    async fn a_deadline_does_not_lapse_while_a_querys_answer_is_on_its_way() {
        use std::{
            io::{Read, Write},
            time::Duration,
        };
        const EVENTS: usize = 50;
        let directory = tempfile::Builder::new().prefix("fd-").tempdir_in("/tmp").expect("a socket directory");
        let door = directory.path().join("door.sock");
        let listener = std::os::unix::net::UnixListener::bind(&door).expect("a door");
        let (read, was_read) = std::sync::mpsc::channel();
        let home = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("the call");
            assert!(stream.read(&mut [0; 4096]).expect("its request") > 0);
            stream.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n").expect("the head");
            let repo_identity = flotilla_protocol::RepoIdentity { authority: "local".into(), path: "/repo".into() };
            let started = CallEvent::Started { repo_identity, repo: None, description: "asked".into() };
            for _ in 0..EVENTS {
                stream.write_all(&Encoding::Cbor.encode_item(&started).expect("an event")).expect("the event");
                was_read.recv().expect("the event is read");
            }
            let finished = CallEvent::finished(CommandValue::Ok);
            stream.write_all(&Encoding::Cbor.encode_item(&finished).expect("the outcome")).expect("the outcome");
            stream
        });
        let action = CommandAction::QueryCrewStalls { full: true };
        let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: None };
        let mut progress = |_| read.send(()).expect("the home waits");
        let speaking = Interface::Hosts.range().current;
        let called = tokio::time::timeout(Duration::from_secs(3), run(&door, &call, speaking, &FROM, &mut progress)).await;
        let Ok(Ok(Ran::Called(Called::Answered(value, _)))) = called else { panic!("no answer in time") };
        assert_eq!(*value, CommandValue::Ok);
        drop(home.join().expect("the home answered"));
    }

    // Behaviour (#5921): a call is said to be unsent only where no connection was opened. One whose
    // connection breaks before any answer may have been run.
    #[tokio::test]
    async fn a_call_that_was_sent_is_not_said_to_be_unsent() {
        let directory = tempfile::Builder::new().prefix("fd-").tempdir_in("/tmp").expect("a socket directory");
        let door = directory.path().join("door.sock");
        let action = CommandAction::QueryBlob { digest: "any".into() };
        let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: None };
        assert!(matches!(run(&door, &call, Interface::Hosts.range().current, &FROM, &mut |_| {}).await, Err(NoHead::NotOpened(_))));

        let listener = UnixListener::bind(&door).expect("a door");
        let home = async {
            let (mut stream, _) = listener.accept().await.expect("the call");
            assert!(stream.read(&mut [0; 1024]).await.expect("its request") > 0);
        };
        let mut progress = |_| {};
        let (called, ()) = tokio::join!(run(&door, &call, Interface::Hosts.range().current, &FROM, &mut progress), home);
        assert!(matches!(called, Err(NoHead::Unheard(_))));
    }
}
