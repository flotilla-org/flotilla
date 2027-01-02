//! Joining a fleet by an invite and a reply, and approving a reply, through
//! this machine's Tender (docs/mac-app.md, "Joining a fleet").

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::{env, fs, io, thread};

use binnacle_described_http::Options;
use fleet_doors::front_door;
use rigging_process::atomic_write::{write_atomic, Durability};
use serde::{Deserialize, Serialize};
use tender_client::{ControlError, TenderControl};
use tender_types::api::{Event, Invite, OpenInvite, Parts, PeerState, Reply, EVENTS};
use tender_types::{BindingState, PublicationId, Route};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use wheelhouse_tables::{Ask, Came, Slot};

use crate::route::control;
use crate::watcher::Watcher;
use crate::Wake;

/// What Wheelhouse puts in an invite and a reply beside Tender's own: the
/// fleet's name, who invites, whom, and on which day (`2026-12-31`).
const FLEET: &str = "fleet";
const INVITER: &str = "inviter";
const PERSON: &str = "person";
const INVITED: &str = "invited";

const FEED: Slot = 0;

/// How far this machine is in joining one fleet.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Nobody is trusted: its person hasn't said whether the numbers match.
    Compare,
    /// They match. Tender dials until the other side approves.
    Waiting,
    /// The fleet lets this machine in.
    In,
}

/// One fleet this machine is joining. It is kept in a file, so closing the
/// page, or Wheelhouse, stops nothing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Join {
    pub stage: Stage,
    /// This machine's reply, with the invite it answers.
    pub reply: Reply,
    /// The fleet's front door, once it is open.
    #[serde(default)]
    door: String,
    /// The host has the door to read.
    #[serde(default)]
    given: bool,
    /// The inviting machine answers this one, so it has been approved there.
    #[serde(skip)]
    pub reached: bool,
}

impl Join {
    /// The publication of the fleet's front door, or empty until it is open.
    pub fn door(&self) -> &str {
        &self.door
    }
}

/// What a person has in front of them, until they are done with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opened {
    /// An invite, with what this machine and its person could be called.
    Invite { invite: Invite, person: String, computer: String },
    /// A reply to an invite made here.
    Reply(Reply),
    /// A reply that was approved.
    Approved(Reply),
    /// A reply whose number a person said is another one.
    TurnedAway(Reply),
    /// An invite whose number a person said is another one.
    NotJoined(Invite),
}

/// Who a message says it is from, which its sender wrote.
pub trait Said {
    fn parts(&self) -> &Parts;
    fn machine(&self) -> &str;

    fn part(&self, name: &str) -> &str {
        self.parts().get(name).map_or("", String::as_str)
    }
    fn fleet(&self) -> &str {
        self.part(FLEET)
    }
    /// Whom an invite is for, and whose a reply is.
    fn person(&self) -> &str {
        self.part(PERSON)
    }
    fn invited_on(&self) -> &str {
        self.part(INVITED)
    }
}

impl Said for Invite {
    fn parts(&self) -> &Parts {
        &self.parts
    }
    fn machine(&self) -> &str {
        &self.name
    }
}

impl Said for Reply {
    fn parts(&self) -> &Parts {
        &self.parts
    }
    fn machine(&self) -> &str {
        &self.name
    }
}

/// The person who invites, or their machine where the invite names none.
pub fn inviter(invite: &Invite) -> &str {
    let person = invite.part(INVITER);
    if person.is_empty() {
        invite.machine()
    } else {
        person
    }
}

/// The person who joins, or their machine where the reply names none.
pub fn person(reply: &Reply) -> &str {
    let person = reply.person();
    if person.is_empty() {
        reply.machine()
    } else {
        person
    }
}

enum Call {
    Read(String),
    Open(OpenInvite),
    Confirm(Reply),
    Approve(Reply),
}

enum Answer {
    Invite { invite: Invite, computer: String },
    Reply(Reply),
    Opened(Reply),
    Confirmed(Reply),
    Approved(Reply),
}

struct Calls {
    ask: UnboundedSender<Call>,
    came: mpsc::Receiver<Result<Answer, String>>,
}

pub struct Joining {
    runtime: PathBuf,
    /// Where the joins are kept.
    file: PathBuf,
    wake: Arc<dyn Fn() + Send + Sync>,
    calls: Option<Calls>,
    busy: bool,
    trouble: String,
    opened: Option<Opened>,
    joins: Vec<Join>,
    /// Tender's feed, while a join waits.
    feed: Option<Watcher>,
    current: bool,
    /// The front doors open to this machine, and how each is reached.
    doors: BTreeMap<PublicationId, Route>,
}

impl Joining {
    /// Through the Tender whose runtime directory is `runtime`, with the joins
    /// kept in `file`. `wake` is called from another thread whenever
    /// something comes.
    pub fn new(runtime: PathBuf, file: PathBuf, wake: Wake) -> Joining {
        let (joins, trouble) = match load(&file) {
            Ok(joins) => (joins, String::new()),
            Err(error) => (Vec::new(), format!("What was being joined can't be read: {}: {error}", file.display())),
        };
        let mut joining = Joining {
            runtime,
            file,
            wake: wake.into(),
            calls: None,
            busy: false,
            trouble,
            opened: None,
            joins,
            feed: None,
            current: false,
            doors: BTreeMap::new(),
        };
        joining.follow();
        joining
    }

    pub fn opened(&self) -> Option<&Opened> {
        self.opened.as_ref()
    }

    pub fn joins(&self) -> &[Join] {
        &self.joins
    }

    /// Tender is being asked something, and nothing else is until it answers.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Why the last thing asked for didn't happen.
    pub fn trouble(&self) -> &str {
        &self.trouble
    }

    /// Reads an invite, or a reply to one made here, as pasted. Changes nothing.
    pub fn open(&mut self, message: &str) {
        self.call(Call::Read(message.trim().to_owned()));
    }

    /// Makes the reply to the invite that is open. It trusts nobody.
    pub fn join(&mut self, person: &str, computer: &str) {
        let Some(Opened::Invite { invite, .. }) = &self.opened else { return };
        let (person, computer) = (person.trim(), computer.trim());
        if !is_short_name(person) {
            self.trouble = "Your name in the fleet is 1 to 32 of a-z, 0-9 and -, starting with a letter.".into();
            return;
        }
        if computer.is_empty() {
            self.trouble = "Give this computer a name.".into();
            return;
        }
        let parts = Parts::from([(PERSON.to_owned(), person.to_owned())]);
        self.call(Call::Open(OpenInvite { invite: invite.link.clone(), name: computer.to_owned(), parts }));
    }

    /// Whether the number shown for `reply`, this machine's own, is the one its
    /// person was read out. If it isn't, nothing has been trusted or is.
    pub fn compared(&mut self, reply: &str, matches: bool) {
        let comparing = |join: &Join| join.stage == Stage::Compare && join.reply.link == reply;
        let Some(at) = self.joins.iter().position(comparing) else { return };
        if matches {
            self.call(Call::Confirm(self.joins[at].reply.clone()));
        } else if !self.busy {
            let join = self.joins.remove(at);
            self.opened = Some(Opened::NotJoined(join.reply.invite));
            self.save();
        }
    }

    /// Whether the number shown for the reply that is open is the one its
    /// sender read out: they are let in, or nothing changes.
    pub fn answer(&mut self, matches: bool) {
        let Some(Opened::Reply(reply)) = &self.opened else { return };
        if matches {
            self.call(Call::Approve(reply.clone()));
        } else if !self.busy {
            self.opened = Some(Opened::TurnedAway(reply.clone()));
        }
    }

    /// Puts away what is open.
    pub fn close(&mut self) {
        if !self.busy {
            self.opened = None;
            self.trouble.clear();
        }
    }

    /// Forgets the join that `reply` is of: its person has given up on it.
    pub fn forget(&mut self, reply: &str) {
        let Some(at) = self.joins.iter().position(|join| join.reply.link == reply).filter(|_| !self.busy) else { return };
        let join = self.joins.remove(at);
        self.trouble.clear();
        if join.stage == Stage::Waiting {
            // Not undone here: it may be how another fleet is reached.
            let invite = &join.reply.invite;
            self.trouble = format!(
                "No longer waiting. Tender here still trusts “{}”: `tender trust remove {}` in a terminal undoes that.",
                invite.name, invite.fingerprint.0
            );
        }
        self.save();
        self.follow();
    }

    /// Forgets how the fleet of the front door `door` was joined, as it is no
    /// longer read. One that is kept says who this person is in it.
    pub fn leave(&mut self, door: &str) {
        let before = self.joins.len();
        self.joins.retain(|join| join.stage != Stage::In || join.door != door);
        if self.joins.len() != before {
            self.save();
        }
    }

    /// A front door to read from now on, given once.
    pub fn take_door(&mut self) -> Option<String> {
        let join = self.joins.iter_mut().find(|join| !join.given && !join.door.is_empty())?;
        join.given = true;
        let door = join.door.clone();
        self.save();
        Some(door)
    }

    /// Takes what came since the last look, and says whether anything did.
    pub fn poll(&mut self) -> bool {
        let answer = self.calls.as_ref().and_then(|calls| calls.came.try_recv().ok());
        let came = answer.is_some();
        if let Some(answer) = answer {
            self.busy = false;
            match answer {
                Ok(answer) => self.answered(answer),
                Err(why) => self.trouble = why,
            }
        }
        let lines = self.feed.as_ref().map(Watcher::take).unwrap_or_default();
        if lines.is_empty() {
            return came;
        }
        for (_, came) in lines {
            match came {
                Came::Line(line) => {
                    // An event of a newer Tender's changes nothing here.
                    if let Ok(event) = serde_json::from_slice(&line) {
                        self.heard(event);
                    }
                }
                Came::Lost(_) => {
                    self.current = false;
                    self.doors.clear();
                    self.joins.iter_mut().for_each(|join| join.reached = false);
                }
                _ => {}
            }
        }
        self.arrive();
        true
    }

    fn answered(&mut self, answer: Answer) {
        match answer {
            Answer::Invite { invite, computer } => {
                let asked = invite.person();
                let person = if is_short_name(asked) { asked.to_owned() } else { account_name() };
                self.opened = Some(Opened::Invite { invite, person, computer });
            }
            Answer::Reply(reply) => self.opened = Some(Opened::Reply(reply)),
            Answer::Approved(reply) => self.opened = Some(Opened::Approved(reply)),
            Answer::Opened(reply) => {
                self.opened = None;
                // A new reply to the same invite takes the place of one that
                // nobody has compared yet.
                self.joins.retain(|join| join.stage != Stage::Compare || join.reply.invite.link != reply.invite.link);
                self.joins.push(Join { stage: Stage::Compare, reply, door: String::new(), given: false, reached: false });
                self.save();
            }
            Answer::Confirmed(reply) => {
                self.joins.iter_mut().filter(|join| join.reply.link == reply.link).for_each(|join| join.stage = Stage::Waiting);
                self.save();
                self.follow();
            }
        }
    }

    fn heard(&mut self, event: Event) {
        match event {
            Event::Epoch { .. } => {
                self.current = false;
                self.doors.clear();
            }
            Event::Current => self.current = true,
            Event::Binding { binding } if front_door(&binding.publication.name).is_some() => {
                match binding.state {
                    BindingState::Available { route } => self.doors.insert(binding.publication, route),
                    _ => self.doors.remove(&binding.publication),
                };
            }
            Event::BindingRemoved { publication } => {
                self.doors.remove(&publication);
            }
            Event::Peer { peer } => {
                let theirs = self.joins.iter_mut().filter(|join| join.reply.invite.fingerprint == peer.fingerprint);
                theirs.for_each(|join| join.reached = matches!(peer.state, PeerState::Following { .. }));
            }
            _ => {}
        }
    }

    /// Finds the doors of the fleets that let this machine in meanwhile.
    fn arrive(&mut self) {
        // Until then, one that is a better choice may still be on its way.
        if !self.current {
            return;
        }
        let mut arrived = Vec::new();
        for join in self.joins.iter_mut().filter(|join| join.stage == Stage::Waiting) {
            if let Some(door) = door(&self.doors, &join.reply.invite) {
                join.door = door.to_string();
                join.stage = Stage::In;
                arrived.push(join.reply.link.clone());
            }
        }
        if !arrived.is_empty() {
            // Joined again, it is as it was joined last.
            let again = |join: &Join| arrived.contains(&join.reply.link);
            let doors: Vec<_> = self.joins.iter().filter(|join| again(join)).map(|join| join.door.clone()).collect();
            self.joins.retain(|join| again(join) || !doors.contains(&join.door));
            self.save();
            self.follow();
        }
    }

    /// Reads Tender's feed for as long as a join waits.
    fn follow(&mut self) {
        let waits = self.joins.iter().any(|join| join.stage == Stage::Waiting);
        if waits == self.feed.is_some() {
            return;
        }
        self.feed = None;
        self.current = false;
        self.doors.clear();
        if waits {
            let (control, wake) = (control(&self.runtime), self.wake.clone());
            match Watcher::start(Options::new(control.clone()), Some(control), Box::new(move || wake())) {
                Ok(feed) => {
                    feed.ask(FEED, Ask::Follow(EVENTS.to_owned()));
                    self.feed = Some(feed);
                }
                Err(error) => self.trouble = format!("Tender can't be followed: {error}"),
            }
        }
    }

    fn save(&mut self) {
        if let Err(error) = save(&self.file, &self.joins) {
            self.trouble = format!("What is being joined can't be kept, and is forgotten when Wheelhouse closes: {error}");
        }
    }

    fn call(&mut self, call: Call) {
        if self.busy {
            return;
        }
        self.trouble.clear();
        if self.calls.is_none() {
            match Calls::start(self.runtime.clone(), self.wake.clone()) {
                Ok(calls) => self.calls = Some(calls),
                Err(error) => {
                    self.trouble = format!("Tender can't be asked: {error}");
                    return;
                }
            }
        }
        self.busy = self.calls.as_ref().is_some_and(|calls| calls.ask.send(call).is_ok());
    }
}

/// The front door that shows `invite`'s fleet has let this machine in: one of
/// the fleet's name, on the inviting machine or reached through it. Another
/// fleet of that name elsewhere is not it.
fn door<'a>(doors: &'a BTreeMap<PublicationId, Route>, invite: &Invite) -> Option<&'a PublicationId> {
    let own = |id: &PublicationId| id.scope.owner().as_ref() == Some(&invite.fingerprint);
    let of_fleet = |id: &PublicationId| front_door(&id.name).is_some_and(|(fleet, _)| fleet == invite.fleet());
    let through = |route: &Route| route.via.as_ref() == Some(&invite.fingerprint);
    let mut found = doors.iter().filter(|(id, route)| of_fleet(id) && (own(id) || through(route))).map(|(id, _)| id);
    let first = found.next()?;
    if own(first) {
        Some(first)
    } else {
        found.find(|id| own(id)).or(Some(first))
    }
}

impl Calls {
    /// The thread isn't joined: a Tender that doesn't answer must not hold up quitting.
    fn start(runtime: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Calls> {
        let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (ask, mut asked) = unbounded_channel();
        let (answer, came) = mpsc::channel();
        thread::Builder::new().name("wheelhouse-joining".into()).spawn(move || {
            tokio.block_on(async move {
                while let Some(call) = asked.recv().await {
                    let answered = carry_out(&runtime, call).await;
                    if answer.send(answered).is_err() {
                        return;
                    }
                    wake();
                }
            });
        })?;
        Ok(Calls { ask, came })
    }
}

async fn carry_out(runtime: &Path, call: Call) -> Result<Answer, String> {
    let tender = TenderControl::open(runtime)?;
    match call {
        Call::Read(message) if message.starts_with("tender://reply/") => {
            let reply = tender.read_reply(&message).await.map_err(why)?;
            readable(&reply)?;
            for_wheelhouse(&reply.invite, "tender approve")?;
            Ok(Answer::Reply(reply))
        }
        Call::Read(message) if message.starts_with("tender://invite/") => {
            let invite = tender.read_invite(&message).await.map_err(why)?;
            for_wheelhouse(&invite, "tender join")?;
            Ok(Answer::Invite { invite, computer: computer_name() })
        }
        Call::Read(_) => {
            Err("That isn't an invite or a reply. They start with tender://invite/ and tender://reply/: copy the whole of it.".into())
        }
        Call::Open(request) => tender.open_invite(&request).await.map(Answer::Opened).map_err(why),
        Call::Confirm(reply) => tender.confirm_invite(&reply.check).await.map(|_| Answer::Confirmed(reply)).map_err(why),
        Call::Approve(reply) => tender.approve_reply(&reply.link, &reply.check).await.map(|_| Answer::Approved(reply)).map_err(why),
    }
}

/// An invite that `tender` made for something else says nothing of a fleet.
fn for_wheelhouse(invite: &Invite, command: &str) -> Result<(), String> {
    if invite.fleet().is_empty() {
        return Err(format!("This is to connect two computers, and names no fleet. `{command}` in a terminal opens it."));
    }
    readable(invite)
}

/// What a sender wrote is shown on the page that shows the check number, so
/// it has to be too short of digits to pass for one. Tender sees to the
/// machine's name, and that all of it prints.
fn readable(message: &impl Said) -> Result<(), String> {
    let name = |text: &str| text.chars().filter(|c| c.is_numeric()).count() <= 12;
    if [FLEET, INVITER, PERSON, INVITED].iter().all(|part| name(message.part(part))) {
        Ok(())
    } else {
        Err("A name in this message has too many digits to be one. Ask for a new one.".into())
    }
}

/// A person's name as Muster takes one (rigging/crates/muster, `ShortName`).
fn is_short_name(name: &str) -> bool {
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    (1..=32).contains(&name.len()) && name.as_bytes()[0].is_ascii_lowercase() && name.bytes().all(plain)
}

fn why(error: ControlError) -> String {
    match error {
        ControlError::NotRunning(_) => "No Tender runs on this computer, which carries the connection to a fleet. Wheelhouse.app sets one up when it \
                                        opens; elsewhere, `tender service install` does."
            .into(),
        ControlError::Unreachable(why) => format!("Tender on this computer didn't answer: {why}"),
        ControlError::Refused { code, .. } if code == "unknown_invite" => {
            "This reply is to no invite made on this computer. Open it on the one the invite was made on. If this is that one, the invite was changed on \
             its way: send a new one."
                .into()
        }
        ControlError::Refused { status, .. } if status.as_u16() == 404 => {
            "Tender on this computer is too old to join by an invite: update it.".into()
        }
        ControlError::Refused { message, .. } => format!("Tender refused: {message}"),
    }
}

/// This account's name, as near as it comes to a name a fleet takes.
fn account_name() -> String {
    let account = ["USER", "LOGNAME", "USERNAME"].iter().find_map(|name| env::var(name).ok()).unwrap_or_default();
    let name: String =
        account.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-').take(32).collect();
    name.trim_start_matches(|c: char| !c.is_ascii_lowercase()).to_owned()
}

/// What its owner calls this computer.
fn computer_name() -> String {
    if cfg!(windows) {
        return env::var("COMPUTERNAME").unwrap_or_default();
    }
    let said = |program: &str, args: &[&str]| {
        let output = Command::new(program).args(args).stdin(Stdio::null()).output().ok().filter(|output| output.status.success())?;
        let name = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        (!name.is_empty()).then_some(name)
    };
    let given = if cfg!(target_os = "macos") { said("/usr/sbin/scutil", &["--get", "ComputerName"]) } else { None };
    given.or_else(|| said("uname", &["-n"]).map(|name| name.split('.').next().unwrap_or_default().to_owned())).unwrap_or_default()
}

fn load(file: &Path) -> io::Result<Vec<Join>> {
    match fs::read(file) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn save(file: &Path, joins: &[Join]) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    write_atomic(file, &serde_json::to_vec_pretty(joins)?, Some(0o600), Durability::FileAndDirectory)
}
