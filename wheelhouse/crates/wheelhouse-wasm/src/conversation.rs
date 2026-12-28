//! The crew's conversation a page shows: whose it is, how its stream stands
//! and when to try it again, and the box that replies to them. The page
//! carries the stream itself, by whatever way it has.
use std::time::Duration;

use binnacle_described::{jitter, Backoff};
use serde::Serialize;
use serde_json::Value;
use tsify::Tsify;
use wasm_bindgen::prelude::*;
use wheelhouse_tables::{Crew, Member, Reply, Sending};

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
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// There is no conversation yet.
    NothingYet,
    /// Its session has ended, and nothing was kept of it.
    NotSaved,
    /// The server doesn't know who asks.
    SignedOut,
    Other,
}

pub struct Conversation {
    /// The convoy or session the user opened.
    address: String,
    /// The seat shown of a convoy: a relaunch in it takes over.
    seat: Option<String>,
    crew: Option<Crew>,
    /// The crew's convoy, though it is no longer listed.
    title: String,
    /// Every table that would list it has come.
    known: bool,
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
            seat: None,
            crew: None,
            title: String::new(),
            known: false,
            stream: None,
            number: streams,
            backoff: Backoff::default(),
            random: seed,
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// Where messages to the one shown go.
    pub fn inbox(&self) -> Option<&str> {
        self.stream.as_ref()?.session.inbox.as_deref()
    }

    /// Takes in who is in the crew now.
    pub fn staffed(&mut self, crew: Option<Crew>, known: bool, now: Duration) {
        self.known |= known;
        // Until every table has come the newest may be yet to.
        let shown = match &crew {
            Some(Crew { session: Some(session), .. }) => Some(session),
            Some(crew) if self.known || self.seat.is_some() => {
                let kept = crew.sessions.iter().find(|member| Some(member.seat()) == self.seat.as_deref());
                kept.or(crew.newest.as_ref())
            }
            _ => None,
        };
        // A finished convoy leaves the tables with its sessions, but what was
        // saved of them is still served.
        let unlisted = (known && crew.is_none()).then(|| match &self.stream {
            Some(stream) => Some(Member { running: false, ..stream.session.clone() }),
            None => Member::unlisted(&self.address),
        });
        let unlisted = unlisted.flatten();
        if let Some(shown) = shown.or(unlisted.as_ref()) {
            if self.seat.as_deref() != Some(shown.seat()) {
                self.seat = Some(shown.seat().to_owned());
            }
            match &mut self.stream {
                Some(stream) if stream.session.address == shown.address => {
                    if shown.running && !stream.session.running && matches!(stream.phase, Phase::Refused | Phase::Done | Phase::CutShort) {
                        stream.phase = Phase::Waiting(now);
                    }
                    stream.session = shown.clone();
                }
                _ => self.stream = Some(Stream { session: shown.clone(), phase: Phase::Waiting(now), failures: 0, lost: None }),
            }
        }
        if let Some(crew) = &crew {
            self.title.clone_from(&crew.title);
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
            500 if code(body).as_deref() == Some("not_saved") => Kind::NotSaved,
            _ => Kind::Other,
        };
        let again = match status {
            404 => stream.session.running,
            408 | 429 => true,
            // flotillad gives 503 where trying again may help, and 500 where
            // it won't; the rest are of what stands before it.
            _ => status > 501,
        };
        stream.lost = Some(Lost { kind, why: reason(status, body) });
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
        if why.is_none() && not_closed(last) {
            stream.phase = Phase::CutShort;
            return;
        }
        if why.is_none() && !stream.session.running {
            stream.phase = Phase::Done;
            return;
        }
        stream.lost = Some(Lost { kind: Kind::Other, why: why.unwrap_or("it was closed").to_owned() });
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
        let sessions = self.crew.iter().flat_map(|crew| &crew.sessions);
        ConversationView {
            title: self.title.clone(),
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

    fn standing(&self) -> (Follows, String) {
        let Some(stream) = &self.stream else {
            return match (self.known, &self.crew) {
                (false, _) => (Follows::Connecting, "Connecting…".to_owned()),
                (true, Some(_)) => (Follows::Nobody, "Nobody has worked on this yet.".to_owned()),
                (true, None) => (Follows::Nobody, format!("Nothing lists {}.", self.address)),
            };
        };
        match (&stream.phase, &stream.lost) {
            (Phase::Refused, Some(Lost { why, kind: Kind::NothingYet })) => {
                (Follows::Refused, format!("There is no conversation to read: {why}"))
            }
            (Phase::Refused, Some(Lost { kind: Kind::SignedOut, .. })) => {
                (Follows::Refused, "Sign in again to follow this conversation.".to_owned())
            }
            (Phase::Refused, Some(Lost { why, kind: Kind::NotSaved })) => {
                (Follows::Refused, format!("This conversation wasn't saved: {why}"))
            }
            (Phase::Refused, lost) => {
                let why = lost.as_ref().map_or("", |lost| &lost.why);
                (Follows::Refused, format!("This conversation can't be read: {why}"))
            }
            (Phase::CutShort, _) => {
                (Follows::Finished, "This session has finished. The end of its conversation may be missing.".to_owned())
            }
            (Phase::Done, _) | (Phase::Open(_), _) if !stream.session.running => {
                (Follows::Finished, "This session has finished.".to_owned())
            }
            (Phase::Done, _) | (Phase::Open(_), _) => (Follows::Live, String::new()),
            (_, None) => (Follows::Connecting, "Connecting…".to_owned()),
            (_, Some(Lost { why, kind: Kind::NothingYet })) => (Follows::NothingYet, format!("No conversation yet: {why}")),
            (_, Some(Lost { why, .. })) => (Follows::Lost, format!("Reconnecting: {why}")),
        }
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
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    let said = [&json["error"]["message"], &json["message"], &json["error"]].into_iter().find_map(Value::as_str);
    said.filter(|said| !said.is_empty()).map_or_else(|| format!("HTTP {status}"), str::to_owned)
}

/// Whether an event says that the saved conversation it ends was not closed.
fn not_closed(event: &str) -> bool {
    let json: Value = serde_json::from_str(event).unwrap_or_default();
    json["type"] == "RunError" && json["code"] == "log_not_closed"
}

/// The code flotillad gives with a refusal.
fn code(body: &str) -> Option<String> {
    let json: Value = serde_json::from_str(body).ok()?;
    json["code"].as_str().or_else(|| json["error"]["code"].as_str()).map(str::to_owned)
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
        assert_eq!((view.follows, view.says.as_str()), (Follows::NothingYet, "No conversation yet: its agent has not started"));

        // One that may pass says so throughout, though it is asked again.
        for _ in 0..2 {
            let now = open.due().expect("it tries again");
            let (stream, _) = followed(&mut open, now);
            open.refused(stream, 503, r#"{"error":"its log is on a machine that is away"}"#, now);
            assert_eq!(open.view(None).says, "Reconnecting: its log is on a machine that is away");
        }
        let now = open.due().unwrap();
        let (stream, _) = followed(&mut open, now);
        assert_eq!(open.view(None).says, "Reconnecting: its log is on a machine that is away");
        open.refused(stream, 500, r#"{"error":"its log is damaged"}"#, now);
        let view = open.view(None);
        assert_eq!((view.follows, view.says.as_str()), (Follows::Refused, "This conversation can't be read: its log is damaged"));
        assert_eq!(open.due(), None);
    }

    #[test]
    fn a_saved_conversation_without_its_end_says_so_and_is_not_asked_for_again() {
        let not_closed = r#"{"type":"RunError","threadId":"t","seq":9,"message":"It stops here.","code":"log_not_closed"}"#;
        let (mut open, _, stream) = opened();
        open.opened(stream, AT);
        open.ended(stream, None, not_closed, AT);
        let view = open.view(None);
        assert_eq!(view.follows, Follows::Finished, "though it is listed as running");
        assert_eq!(view.says, "This session has finished. The end of its conversation may be missing.");
        open.retry(AT);
        assert_eq!(open.due(), None);

        // Any other failed run is the agent's, and its next is awaited.
        let (mut open, _, stream) = opened();
        open.opened(stream, AT);
        open.ended(stream, None, r#"{"type":"RunError","message":"It broke.","code":"overloaded"}"#, AT);
        assert_eq!(open.view(None).follows, Follows::Lost);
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
        assert_eq!(open.view(None).says, "This conversation wasn't saved: its transcript was not shipped");
        open.retry(now);
        let (stream, _) = followed(&mut open, now);
        open.refused(stream, 500, r#"{"code":"unreadable","message":"its records are of another version"}"#, now);
        assert_eq!(open.view(None).says, "This conversation can't be read: its records are of another version");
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
}
