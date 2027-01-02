//! The crew's conversation a page shows: whose it is, how its stream stands
//! and when to try it again, and the box that replies to them. The page
//! carries the stream itself, by whatever way it has.
use std::time::Duration;

use binnacle_described::{address_kind, decoded, jitter, Backoff};
use serde::Serialize;
use serde_json::Value;
use tsify::Tsify;
use wasm_bindgen::prelude::*;
use wheelhouse_core::lifecycle::Outcome;
use wheelhouse_tables::{Convoy, Crew, CrewRead, Member, Reply, Sending, StateRead, Ticket};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Follows {
    Connecting,
    Live,
    /// The connection was lost, and is tried again.
    Lost,
    /// There is nothing to read yet, and it is asked for again.
    NothingYet,
    /// It can't be read; only the user asks again.
    Refused,
    /// Its session has ended, and all of it is here.
    Finished,
    /// The convoy has no session, or nothing lists what was opened.
    Nobody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
pub struct CrewMember {
    pub address: String,
    pub label: String,
    pub running: bool,
    pub shown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Sent {
    Idle,
    Pending,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
pub struct ReplyBox {
    /// Whom it goes to, which what is typed is kept by.
    pub inbox: String,
    pub prompt: String,
    pub button: String,
    /// They take messages now.
    pub offered: bool,
    pub sent: Sent,
    /// Why the last one failed.
    pub failed: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
pub struct ConversationView {
    pub title: String,
    /// The session whose conversation it is, once known.
    pub session: Option<String>,
    pub role: String,
    /// The crew's current sessions, one for each role.
    pub crew: Vec<CrewMember>,
    pub follows: Follows,
    pub says: String,
    pub reply: Option<ReplyBox>,
}

/// The page is to follow `session`'s conversation, from where it has it to.
/// Any stream before is given up, and nothing more of it counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
pub struct Follow {
    pub stream: u64,
    pub session: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Waiting(Duration),
    Asked,
    Open(Duration),
    Refused,
    /// It ended, and so has its session.
    Done,
    /// So it has, but what was saved of it may stop before its end.
    CutShort,
}

struct Stream {
    session: Member,
    phase: Phase,
    failures: u32,
    /// What stood in the way last, until it opens.
    lost: Option<Lost>,
}

struct Lost {
    kind: Kind,
    why: String,
    /// flotillad gave the reason, which it writes for the person reading.
    said: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// There is no conversation yet.
    NothingYet,
    /// The server doesn't know who asks.
    SignedOut,
    Other,
}

/// What is still to be read of a crew that nothing lists.
#[derive(Clone, Debug, PartialEq)]
pub enum Unread {
    /// How the convoy at this address ended.
    Outcome(String),
    /// Who worked in this one.
    Crew(Convoy),
}

/// How far a crew that nothing lists has been read.
enum Reading {
    Next(Unread),
    Asked(Ticket),
    Read,
}

const UNSAID: &str = "Flotilla didn't say how.";
const UNHEARD: &str = "It isn't known yet how.";

/// What such a crew left.
#[derive(Default)]
struct Left {
    convoy: Option<Convoy>,
    /// The state it is kept in, if it is kept.
    state: Option<String>,
    /// What flotilla says of that state, such as why it failed.
    why: Option<String>,
    /// It was asked after and no state came: whether that was the answer, or
    /// flotilla couldn't be asked.
    unsaid: Option<&'static str>,
    crew: Option<Crew>,
}

pub struct Conversation {
    /// The convoy or session the user opened.
    address: String,
    /// The one in the convoy it is to be, as `role:<name>`; whoever is newest
    /// without.
    role: Option<String>,
    /// The seat shown of a convoy: a relaunch in it takes over.
    seat: Option<String>,
    crew: Option<Crew>,
    /// The crew's convoy, though it is no longer listed.
    title: String,
    /// Every table that would list it has come.
    known: bool,
    /// They have, and none does.
    unlisted: bool,
    reading: Reading,
    left: Left,
    stream: Option<Stream>,
    /// The stream last asked for.
    number: u64,
    backoff: Backoff,
    random: u64,
}

impl Conversation {
    /// `seed` spreads its waits. `streams` were asked for before it.
    pub fn open(address: &str, streams: u64, seed: u64) -> Conversation {
        Conversation {
            address: address.to_owned(),
            role: None,
            seat: None,
            crew: None,
            title: String::new(),
            known: false,
            unlisted: false,
            reading: first_read(address),
            left: Left { convoy: Convoy::of_session(address), ..Left::default() },
            stream: None,
            number: streams,
            backoff: Backoff::default(),
            random: seed,
        }
    }

    /// This one, with `role` of its crew and no other.
    pub fn of(mut self, role: Option<String>) -> Conversation {
        self.role = role;
        self
    }

    /// The one of `crew` to show first.
    fn first(&self, crew: &Crew) -> Option<Member> {
        let Some(role) = &self.role else { return crew.newest.clone() };
        crew.sessions.iter().find(|member| member.seat().rsplit('/').next() == Some(role)).cloned()
    }

    /// This one, opened from `last`: what that had read of the same crew
    /// still holds.
    pub fn after(mut self, last: Option<Conversation>) -> Conversation {
        if let Some(last) = last.filter(|last| last.left.convoy.is_some() && last.left.convoy == self.left.convoy) {
            (self.title, self.left) = (last.title, last.left);
        }
        self
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// What to read next, under `ticket`, of a crew that nothing lists.
    pub fn unread(&mut self, ticket: Ticket) -> Option<Unread> {
        if !self.unlisted {
            return None;
        }
        let Reading::Next(unread) = &self.reading else { return None };
        let unread = unread.clone();
        self.reading = Reading::Asked(ticket);
        Some(unread)
    }

    /// Takes in how the convoy ended.
    pub fn outcome(&mut self, read: StateRead) {
        if !matches!(self.reading, Reading::Asked(ticket) if ticket == read.ticket) {
            return;
        }
        if let Some(title) = read.title {
            self.title = title;
        }
        let unsaid = if read.answered { UNSAID } else { UNHEARD };
        self.left.unsaid = read.state.is_none().then_some(unsaid);
        (self.left.state, self.left.why, self.left.convoy) = (read.state, read.message, read.convoy);
        let convoy = self.left.convoy.clone().filter(|_| self.came_to().is_some());
        self.reading = convoy.map_or(Reading::Read, |convoy| Reading::Next(Unread::Crew(convoy)));
    }

    /// Takes in who worked in it.
    pub fn worked(&mut self, read: CrewRead, now: Duration) {
        if matches!(self.reading, Reading::Asked(ticket) if ticket == read.ticket) {
            self.reading = Reading::Read;
            self.left.crew = Some(read.crew);
            self.staffed(None, true, now);
        }
    }

    /// How the crew ended, once that is read.
    fn came_to(&self) -> Option<Outcome> {
        Outcome::of(self.left.state.as_deref()?)
    }

    /// Where messages to the one shown go.
    pub fn inbox(&self) -> Option<&str> {
        self.stream.as_ref()?.session.inbox.as_deref()
    }

    /// Takes in who is in the crew now.
    pub fn staffed(&mut self, crew: Option<Crew>, known: bool, now: Duration) {
        self.known |= known;
        self.unlisted = known && crew.is_none();
        // Until every table has come the newest may be yet to.
        let shown = match &crew {
            Some(Crew { session: Some(session), .. }) => Some(session.clone()),
            Some(crew) if self.known || self.seat.is_some() => {
                let kept = crew.sessions.iter().find(|member| Some(member.seat()) == self.seat.as_deref());
                kept.cloned().or_else(|| self.first(crew))
            }
            _ => None,
        };
        // A finished convoy leaves the tables with its sessions, but what was
        // saved of them is still served.
        let unlisted = self.unlisted.then(|| match &self.stream {
            Some(stream) => Some(Member { running: false, ..stream.session.clone() }),
            None => Member::unlisted(&self.address).or_else(|| self.first(self.left.crew.as_ref()?)),
        });
        let unlisted = unlisted.flatten();
        if let Some(shown) = shown.or(unlisted) {
            if self.seat.as_deref() != Some(shown.seat()) {
                self.seat = Some(shown.seat().to_owned());
            }
            match &mut self.stream {
                Some(stream) if stream.session.address == shown.address => {
                    if shown.running && !stream.session.running && matches!(stream.phase, Phase::Refused | Phase::Done | Phase::CutShort) {
                        stream.phase = Phase::Waiting(now);
                    }
                    stream.session = shown;
                }
                _ => self.stream = Some(Stream { session: shown, phase: Phase::Waiting(now), failures: 0, lost: None }),
            }
        }
        if let Some(crew) = &crew {
            self.title.clone_from(&crew.title);
            // Once it leaves the tables it is read as it then is.
            self.reading = first_read(&self.address);
            (self.left.state, self.left.crew) = (None, None);
        }
        self.crew = crew;
    }

    /// The stream to ask for, once it is time to.
    pub fn poll(&mut self, now: Duration) -> Option<Follow> {
        let stream = self.stream.as_mut().filter(|stream| matches!(stream.phase, Phase::Waiting(at) if at <= now))?;
        stream.phase = Phase::Asked;
        self.number += 1;
        Some(Follow { stream: self.number, session: stream.session.address.clone() })
    }

    pub fn due(&self) -> Option<Duration> {
        match self.stream.as_ref()?.phase {
            Phase::Waiting(at) => Some(at),
            _ => None,
        }
    }

    /// Stream `number` is served from here on.
    pub fn opened(&mut self, number: u64, now: Duration) {
        if let Some(stream) = self.asked(number) {
            stream.phase = Phase::Open(now);
            stream.lost = None;
        }
    }

    /// The server refused stream `number` with `status` and `body`.
    pub fn refused(&mut self, number: u64, status: u16, body: &str, now: Duration) {
        let Some(stream) = self.asked(number) else { return };
        let kind = match status {
            404 => Kind::NothingYet,
            401 | 403 => Kind::SignedOut,
            _ => Kind::Other,
        };
        let again = match status {
            404 => stream.session.running,
            _ => refusal_may_pass(status),
        };
        stream.lost = Some(Lost { kind, why: reason(status, body), said: message(body).is_some() });
        match again {
            true => self.again(now),
            false => stream.phase = Phase::Refused,
        }
    }

    /// Stream `number` ended after the line `last`, or was lost for the
    /// reason `why`.
    pub fn ended(&mut self, number: u64, why: Option<&str>, last: &str, now: Duration) {
        let settle = self.backoff.settle;
        let Some(stream) = self.asked(number) else { return };
        if matches!(stream.phase, Phase::Open(since) if since + settle <= now) {
            stream.failures = 0;
        }
        // The tables may not have it as ended yet.
        if not_closed(last) {
            stream.phase = Phase::CutShort;
            return;
        }
        if why.is_none() && !stream.session.running {
            stream.phase = Phase::Done;
            return;
        }
        stream.lost = Some(Lost { kind: Kind::Other, why: why.unwrap_or("it was closed").to_owned(), said: false });
        self.again(now);
    }

    /// Tries now what waits, or was refused: the user asks, or the server is
    /// back.
    pub fn retry(&mut self, now: Duration) {
        if let Some(stream) = &mut self.stream {
            if matches!(stream.phase, Phase::Waiting(_) | Phase::Refused) {
                stream.phase = Phase::Waiting(now);
            }
        }
    }

    /// The page shows it afresh and has nothing of it any more: it is asked
    /// for now, though it ended.
    pub fn reopen(&mut self, now: Duration) {
        if let Some(stream) = &mut self.stream {
            stream.phase = Phase::Waiting(now);
            stream.lost = None;
        }
    }

    fn asked(&mut self, number: u64) -> Option<&mut Stream> {
        let last = self.number == number;
        self.stream.as_mut().filter(|stream| last && matches!(stream.phase, Phase::Asked | Phase::Open(_)))
    }

    fn again(&mut self, now: Duration) {
        let Some(stream) = &mut self.stream else { return };
        let delay = self.backoff.initial.saturating_mul(1 << stream.failures.min(16));
        stream.failures += 1;
        stream.phase = Phase::Waiting(now + jitter(&mut self.random, delay.min(self.backoff.max)));
    }

    pub fn view(&self, reply: Option<Reply>) -> ConversationView {
        let (follows, says) = self.standing();
        let session = self.stream.as_ref().map(|stream| &stream.session);
        let crew = self.crew.as_ref().or(self.left.crew.as_ref());
        let sessions = crew.iter().flat_map(|crew| &crew.sessions);
        ConversationView {
            title: self.title(),
            session: session.map(|session| session.address.clone()),
            role: session.map(|session| session.label.clone()).unwrap_or_default(),
            crew: sessions
                .map(|member| CrewMember {
                    address: member.address.clone(),
                    label: member.label.clone(),
                    running: member.running,
                    shown: Some(&member.address) == session.map(|session| &session.address),
                })
                .collect(),
            follows,
            says,
            reply: reply.zip(self.inbox()).and_then(|(reply, inbox)| reply_box(reply, inbox)),
        }
    }

    /// The convoy's title, or its name where nothing gives one.
    fn title(&self) -> String {
        if !self.title.is_empty() || !self.known || self.crew.is_some() {
            return self.title.clone();
        }
        let name = self.address.split('/').find_map(|segment| segment.strip_prefix("convoy:")).and_then(decoded);
        name.unwrap_or_default()
    }

    /// Says that what is shown is over, and how where flotilla says.
    fn finished(&self, what: &str) -> String {
        match self.came_to() {
            Some(Outcome::Landed) => format!("{what} has finished. The crew's work landed."),
            Some(Outcome::Abandoned) => format!("{what} has finished. The crew's work was abandoned."),
            Some(Outcome::Failed) => match &self.left.why {
                Some(why) => format!("{what} has ended. The crew failed: {}.", why.trim_end_matches('.')),
                None => format!("{what} has ended. The crew failed."),
            },
            Some(Outcome::Unsaid) => format!("{what} has ended. {UNSAID}"),
            Some(Outcome::Finished) => format!("{what} has finished."),
            None => self.left.unsaid.map_or_else(|| format!("{what} has finished."), |unsaid| format!("{what} has ended. {unsaid}")),
        }
    }

    fn standing(&self) -> (Follows, String) {
        let Some(stream) = &self.stream else {
            let says = |follows, says: &str| (follows, says.to_owned());
            return match (&self.crew, &self.reading) {
                _ if !self.known => says(Follows::Connecting, "Connecting…"),
                (Some(_), _) if self.role.is_some() => says(Follows::Nobody, "Who sent this has no conversation here."),
                (Some(_), _) => says(Follows::Nobody, "Nobody has worked on this yet."),
                (None, Reading::Next(_) | Reading::Asked(_)) => says(Follows::Connecting, "Looking for this crew…"),
                (None, Reading::Read) if self.came_to().is_some() => {
                    (Follows::Finished, format!("{} Its conversation can't be found from here.", self.finished("This crew")))
                }
                (None, Reading::Read) if self.left.state.is_some() => {
                    says(Follows::Nobody, "This crew hasn't finished, but it isn't listed here, so its conversation can't be shown.")
                }
                (None, Reading::Read) => {
                    says(Follows::Nobody, "This crew isn't listed any more. It may have finished some time ago, or the link may be wrong.")
                }
            };
        };
        match (&stream.phase, &stream.lost) {
            (Phase::Refused, Some(Lost { kind: Kind::SignedOut, .. })) => {
                (Follows::Refused, "Sign in again to follow this conversation.".to_owned())
            }
            (Phase::Refused, lost) => (Follows::Refused, says(lost.as_ref(), "This conversation can't be read")),
            // Its last event says that its end may be missing.
            (Phase::CutShort, _) => (Follows::Finished, self.finished("This session")),
            (Phase::Done, _) | (Phase::Open(_), _) if !stream.session.running => (Follows::Finished, self.finished("This session")),
            (Phase::Done, _) | (Phase::Open(_), _) => (Follows::Live, String::new()),
            (_, None) => (Follows::Connecting, "Connecting…".to_owned()),
            (_, lost @ Some(Lost { kind: Kind::NothingYet, .. })) => (Follows::NothingYet, says(lost.as_ref(), "No conversation yet")),
            (_, lost) => (Follows::Lost, says(lost.as_ref(), "Reconnecting")),
        }
    }
}

/// A session's address says which convoy it is of, but not where that one's
/// row is.
fn first_read(address: &str) -> Reading {
    match Convoy::of_session(address) {
        Some(convoy) => Reading::Next(Unread::Crew(convoy)),
        None if address_kind(address) == Some("convoy") => Reading::Next(Unread::Outcome(address.to_owned())),
        None => Reading::Read,
    }
}

/// What stood in the way, as flotillad says it, or else after what it means.
fn says(lost: Option<&Lost>, means: &str) -> String {
    match lost {
        Some(Lost { why, said: true, .. }) => why.clone(),
        Some(Lost { why, .. }) => format!("{means}: {why}"),
        None => format!("{means}."),
    }
}

/// Nothing for one who takes no messages and was sent none.
fn reply_box(reply: Reply, inbox: &str) -> Option<ReplyBox> {
    if reply.offers.is_none() && reply.sending == Sending::Idle {
        return None;
    }
    let offered = reply.offers.is_some();
    let (prompt, button) = reply.offers.unwrap_or_else(|| ("They take no messages now".to_owned(), "Send".to_owned()));
    let (sent, failed) = match reply.sending {
        Sending::Idle => (Sent::Idle, String::new()),
        Sending::Pending => (Sent::Pending, String::new()),
        Sending::Failed(why) => (Sent::Failed, why),
    };
    Some(ReplyBox { inbox: inbox.to_owned(), prompt, button, offered, sent, failed })
}

/// The reason a refusal's `body` gives, as flotillad and Fearnought write
/// theirs, or its status.
#[wasm_bindgen(js_name = refusalReason)]
pub fn reason(status: u16, body: &str) -> String {
    message(body).unwrap_or_else(|| format!("HTTP {status}"))
}

/// Whether asking again may get what was refused with `status`: flotillad
/// gives 503 where it may and 500 where it won't, and the rest are of what
/// stands before it.
#[wasm_bindgen(js_name = refusalMayPass)]
pub fn refusal_may_pass(status: u16) -> bool {
    matches!(status, 408 | 429) || status > 501
}

fn message(body: &str) -> Option<String> {
    let json: Value = serde_json::from_str(body).ok()?;
    let said = [&json["error"]["message"], &json["message"], &json["error"]].into_iter().find_map(Value::as_str);
    said.filter(|said| !said.is_empty()).map(str::to_owned)
}

/// Whether an event says that the saved conversation it ends was not closed.
fn not_closed(event: &str) -> bool {
    let json: Value = serde_json::from_str(event).unwrap_or_default();
    json["type"] == "RunError" && json["code"] == "log_not_closed"
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Duration = Duration::from_secs(100);

    fn member(role: &str, n: u32, running: bool) -> Member {
        let address = format!("host:h/convoy:c/role:{role}/session:{role}%23{n}");
        Member { address, label: role.into(), running, inbox: Some(format!("project:p/convoy:c/role:{role}")) }
    }

    fn crew(newest: &Member, sessions: &[&Member]) -> Option<Crew> {
        let sessions = sessions.iter().map(|&member| member.clone()).collect();
        Some(Crew { title: "Berths".into(), session: None, newest: Some(newest.clone()), sessions })
    }

    /// The stream asked for next, and the session it is of.
    fn followed(open: &mut Conversation, now: Duration) -> (u64, String) {
        let Follow { stream, session } = open.poll(now).expect("a stream is asked for");
        (stream, session)
    }

    fn opened() -> (Conversation, Member, u64) {
        let coder = member("coder", 1, true);
        let mut open = Conversation::open("project:p/convoy:c", 0, 1);
        open.staffed(crew(&coder, &[&coder]), true, AT);
        let (stream, session) = followed(&mut open, AT);
        assert_eq!(session, coder.address);
        (open, coder, stream)
    }

    #[test]
    fn a_convoy_shows_its_newest_and_stays_with_that_role() {
        let (coder, reviewer) = (member("coder", 1, true), member("reviewer", 4, true));
        let mut open = Conversation::open("project:p/convoy:c", 0, 1);
        open.staffed(crew(&coder, &[&coder]), false, AT);
        assert_eq!((open.poll(AT), open.view(None).follows), (None, Follows::Connecting), "a newer one may be on its way");
        open.staffed(crew(&reviewer, &[&coder, &reviewer]), true, AT);
        let (stream, session) = followed(&mut open, AT);
        assert_eq!(session, reviewer.address);
        open.opened(stream, AT);

        // Another role's newer launch leaves it; its own takes over.
        let coder = member("coder", 5, true);
        open.staffed(crew(&coder, &[&coder, &reviewer]), true, AT);
        assert_eq!(open.poll(AT), None);
        let relaunched = member("reviewer", 6, true);
        open.staffed(crew(&relaunched, &[&coder, &relaunched]), true, AT);
        assert_eq!(open.poll(AT), Some(Follow { stream: stream + 1, session: relaunched.address }));
        open.ended(stream, None, "", AT);
        assert_eq!(open.due(), None, "the stream left counts for nothing");
    }

    #[test]
    fn a_lost_stream_is_tried_again_later_each_time_and_an_old_one_counts_for_nothing() {
        let (mut open, _, mut stream) = opened();
        let (mut now, mut last) = (AT, Duration::ZERO);
        for _ in 0..3 {
            open.opened(stream, now);
            open.ended(stream, Some("network error"), "", now);
            assert_eq!(open.view(None).follows, Follows::Lost);
            let wait = open.due().expect("it tries again") - now;
            assert!(wait > last, "{wait:?} after {last:?}");
            (now, last) = (now + wait, wait);
            let before = stream;
            stream = followed(&mut open, now).0;
            open.opened(before, now);
            open.ended(before, None, "", now);
            assert!(open.due().is_none(), "the new one is still asked for");
        }
        open.opened(stream, now);
        assert_eq!(open.view(None).follows, Follows::Live);
        now += Duration::from_secs(60);
        open.ended(stream, None, "", now);
        assert!(open.due().unwrap() - now < last, "one that lasted starts the waits over");
    }

    #[test]
    fn a_refusal_says_why_and_waits_for_the_user_or_the_server() {
        let (mut open, _, stream) = opened();
        open.refused(stream, 501, r#"{"error":"Codex conversations aren't served yet"}"#, AT);
        let view = open.view(None);
        assert_eq!(view.follows, Follows::Refused);
        assert!(view.says.ends_with("Codex conversations aren't served yet"), "{}", view.says);
        assert_eq!(open.due(), None);
        open.retry(AT);
        let (stream, _) = followed(&mut open, AT);
        open.refused(stream, 404, r#"{"code":"none","message":"its agent has not started"}"#, AT);
        let view = open.view(None);
        assert_eq!((view.follows, view.says.as_str()), (Follows::NothingYet, "its agent has not started"));

        // One that may pass says so throughout, though it is asked again.
        for _ in 0..2 {
            let now = open.due().expect("it tries again");
            let (stream, _) = followed(&mut open, now);
            open.refused(stream, 503, r#"{"error":"its log is on a machine that is away"}"#, now);
            assert_eq!(open.view(None).says, "its log is on a machine that is away");
        }
        let now = open.due().unwrap();
        let (stream, _) = followed(&mut open, now);
        assert_eq!(open.view(None).says, "its log is on a machine that is away");
        open.refused(stream, 500, r#"{"error":"its log is damaged"}"#, now);
        let view = open.view(None);
        assert_eq!((view.follows, view.says.as_str()), (Follows::Refused, "its log is damaged"));
        assert_eq!(open.due(), None);

        // Only what gives no reason of its own is explained.
        open.retry(now);
        let (stream, _) = followed(&mut open, now);
        open.refused(stream, 500, "<html>", now);
        assert_eq!(open.view(None).says, "This conversation can't be read: HTTP 500");
    }

    #[test]
    fn a_saved_conversation_without_its_end_says_so_and_is_not_asked_for_again() {
        let not_closed = r#"{"type":"RunError","threadId":"t","seq":9,"message":"It stops here.","code":"log_not_closed"}"#;
        let (mut open, _, stream) = opened();
        open.opened(stream, AT);
        open.ended(stream, None, not_closed, AT);
        let view = open.view(None);
        assert_eq!(view.follows, Follows::Finished, "though it is listed as running");
        assert_eq!(view.says, "This session has finished.");
        open.retry(AT);
        assert_eq!(open.due(), None);

        // Any other failed run is the agent's, and its next is awaited.
        let (mut open, _, stream) = opened();
        open.opened(stream, AT);
        open.ended(stream, None, r#"{"type":"RunError","message":"It broke.","code":"overloaded"}"#, AT);
        assert_eq!(open.view(None).follows, Follows::Lost);
    }

    #[test]
    fn one_opened_again_is_asked_for_though_it_ended_and_its_old_stream_counts_for_nothing() {
        let not_closed = r#"{"type":"RunError","code":"log_not_closed"}"#;
        for last in [Some(""), Some(not_closed), None] {
            let (mut open, mut coder, old) = opened();
            open.opened(old, AT);
            coder.running = false;
            open.staffed(crew(&coder, &[&coder]), true, AT);
            if let Some(last) = last {
                open.ended(old, None, last, AT);
                open.retry(AT);
                assert_eq!(open.due(), None, "only opening it again reads an ended one");
            }
            open.reopen(AT);
            open.ended(old, None, "", AT);
            let (stream, session) = followed(&mut open, AT);
            assert_eq!(session, coder.address);
            open.refused(old, 500, "", AT);
            open.opened(stream, AT);
            open.ended(stream, None, "", AT);
            assert_eq!((open.view(None).follows, open.due()), (Follows::Finished, None));
        }
    }

    #[test]
    fn signed_out_it_asks_to_sign_in_and_follows_again_after() {
        let (mut open, coder, stream) = opened();
        open.refused(stream, 401, "", AT);
        let view = open.view(None);
        assert_eq!((view.follows, view.says.as_str()), (Follows::Refused, "Sign in again to follow this conversation."));
        assert_eq!(open.due(), None);
        open.retry(AT);
        assert_eq!(followed(&mut open, AT).1, coder.address);
    }

    #[test]
    fn a_crew_no_longer_listed_has_finished_and_what_was_saved_is_still_asked_for() {
        let (mut open, coder, stream) = opened();
        open.opened(stream, AT);
        open.staffed(None, false, AT);
        assert_eq!(open.view(None).follows, Follows::Live, "it may yet be listed");
        open.staffed(None, true, AT);
        let view = open.view(None);
        assert_eq!((view.follows, view.title.as_str(), view.role.as_str()), (Follows::Finished, "Berths", "coder"));
        open.ended(stream, Some("its vessel is gone"), "", AT);
        let now = open.due().expect("it asks what was saved");
        let (stream, _) = followed(&mut open, now);
        open.refused(stream, 500, r#"{"code":"not_saved","message":"its transcript was not shipped"}"#, now);
        assert_eq!(open.view(None).says, "its transcript was not shipped");
        open.retry(now);
        let (stream, _) = followed(&mut open, now);
        open.refused(stream, 500, r#"{"code":"unreadable","message":"its records are of another version"}"#, now);
        assert_eq!(open.view(None).says, "its records are of another version");
        assert_eq!(open.due(), None);

        // Opened by its address alone, and followed again once it is listed.
        let mut open = Conversation::open(&coder.address, 0, 1);
        open.staffed(None, true, AT);
        let (stream, session) = followed(&mut open, AT);
        assert_eq!((session, open.view(None).role.as_str()), (coder.address.clone(), "coder"));
        open.refused(stream, 404, r#"{"code":"unknown_session","message":"no session coder"}"#, AT);
        assert_eq!((open.view(None).follows, open.due()), (Follows::Refused, None));
        open.staffed(crew(&coder, &[&coder]), true, AT);
        assert_eq!(followed(&mut open, AT).1, coder.address);
    }

    #[test]
    fn a_finished_crews_stream_is_not_asked_for_again() {
        let (mut open, mut coder, stream) = opened();
        open.opened(stream, AT);
        coder.running = false;
        open.staffed(crew(&coder, &[&coder]), true, AT);
        assert_eq!(open.view(None).follows, Follows::Finished);
        open.ended(stream, None, "", AT);
        assert_eq!((open.view(None).follows, open.due()), (Follows::Finished, None));
    }

    /// What is asked for of a convoy nothing lists, answered with `state`.
    fn left(state: Option<&str>) -> Conversation {
        let mut open = Conversation::open("project:p/convoy:c", 0, 1);
        let ticket = Ticket { window: 0, request: 7 };
        open.staffed(None, false, AT);
        assert_eq!(open.unread(ticket), None, "its row may be on its way");
        open.staffed(None, true, AT);
        assert_eq!(open.unread(ticket), Some(Unread::Outcome("project:p/convoy:c".into())));
        assert_eq!((open.unread(ticket), open.view(None).follows), (None, Follows::Connecting));
        let convoy = state.map(|_| Convoy { home: "h".into(), name: "c".into() });
        let message = state.filter(|state| *state == "Failed").map(|_| "no machine took it".to_owned());
        let read =
            StateRead { ticket, answered: true, state: state.map(str::to_owned), message, title: state.map(|_| "Berths".into()), convoy };
        open.outcome(StateRead { ticket: Ticket { window: 0, request: 6 }, ..read.clone() });
        assert_eq!(open.view(None).follows, Follows::Connecting, "another crew's answer counts for nothing");
        open.outcome(read);
        open
    }

    #[test]
    fn a_crew_whose_conversation_is_not_found_says_what_is_known_of_it() {
        let crew = Crew { title: String::new(), session: None, newest: None, sessions: vec![] };
        let ticket = Ticket { window: 0, request: 8 };
        for (state, title, follows, says) in [
            (
                Some("Abandoned"),
                "Berths",
                Follows::Finished,
                "This crew has finished. The crew's work was abandoned. Its conversation can't be found from here.",
            ),
            (
                Some("Failed"),
                "Berths",
                Follows::Finished,
                "This crew has ended. The crew failed: no machine took it. Its conversation can't be found from here.",
            ),
            (
                Some("Active"),
                "Berths",
                Follows::Nobody,
                "This crew hasn't finished, but it isn't listed here, so its conversation can't be shown.",
            ),
            (None, "c", Follows::Nobody, "This crew isn't listed any more. It may have finished some time ago, or the link may be wrong."),
        ] {
            let mut open = left(state);
            let asked = open.unread(ticket);
            assert_eq!(asked.is_some(), follows == Follows::Finished);
            open.worked(CrewRead { ticket, crew: crew.clone() }, AT);
            let view = open.view(None);
            assert_eq!((view.title.as_str(), view.follows, view.says.as_str()), (title, follows, says));
        }
    }

    #[test]
    fn a_crew_listed_again_is_no_longer_what_it_left() {
        let mut open = left(Some("Landed"));
        let coder = member("coder", 1, true);
        open.staffed(crew(&coder, &[&coder]), true, AT);
        let (stream, _) = followed(&mut open, AT);
        open.opened(stream, AT);
        assert_eq!(open.view(None).follows, Follows::Live);
        open.staffed(None, true, AT);
        assert_eq!(open.view(None).says, "This session has finished.");
        assert!(open.unread(Ticket { window: 0, request: 9 }).is_some(), "it is asked for again");
    }

    #[test]
    fn a_crew_that_couldnt_be_asked_after_isnt_said_to_have_finished() {
        let ticket = Ticket { window: 0, request: 1 };
        for (answered, says) in [(true, UNSAID), (false, UNHEARD)] {
            let mut open = Conversation::open("project:p/convoy:c", 0, 1);
            open.reading = Reading::Asked(ticket);
            open.outcome(StateRead { ticket, answered, state: None, message: None, title: None, convoy: None });
            assert_eq!(open.finished("This crew"), format!("This crew has ended. {says}"));
        }
    }
}
