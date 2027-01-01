//! What a crew's agent is doing, as a reader at this home sees it (#3108): the AgentSession its
//! home records, and whether this home has heard from that home recently enough to trust it.
//!
//! An AgentSession changes only when its activity does, so the age of a reading says nothing
//! about whether it is current. Freshness is per home instead: a reading from this home is
//! always current, and one replicated from another home is current while that home's change
//! stream has been heard from within [`HOME_HEARD_WITHIN`]. Whether the session itself is still
//! observed is its writer's to say: it ends the session Lost when the process goes.

use chrono::{DateTime, Utc};
use flotilla_protocol::{agent_choice::kept, AgentActivity, AgentSessionReading, CrewAttention};

/// The cause an activity read from the agent's screen records. A hook records its native event
/// name instead.
pub const SCREEN_CAUSE: &str = "screen";

/// The cause of the input an agent needs while a permission prompt is open at its terminal: the
/// hook that opened it, whichever hooks follow (#6005).
pub const PERMISSION_REQUEST: &str = "PermissionRequest";

/// The cause an activity read from the agent's transcript records, for a turn no hook tells of.
pub const TRANSCRIPT_CAUSE: &str = "transcript";

/// How long a screen read of an idle agent stands before it counts as quiet: a redraw can show
/// idle for a moment mid-turn.
pub const SCREEN_DEBOUNCE: chrono::Duration = chrono::Duration::seconds(5);

/// How long after this home last heard from another home its readings stay current. Peer
/// change streams send a keepalive at their idle cadence; this leaves room for a delayed
/// round or two before readings from a silent home show as unobservable.
pub const HOME_HEARD_WITHIN: chrono::Duration = chrono::Duration::seconds(120);

/// Whether readings from a home this home last heard from at `heard` are current at `now`.
/// Never heard from is not current.
pub fn home_current(heard: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    heard.is_some_and(|heard| now.signed_duration_since(heard) < HOME_HEARD_WITHIN)
}

/// When readings from a home last heard from at `heard` stop being current.
pub fn home_stale_at(heard: DateTime<Utc>) -> DateTime<Utc> {
    heard + HOME_HEARD_WITHIN
}

/// A turn submitted to an agent, by what will show that the agent took it up.
#[derive(Debug, Clone)]
pub struct Submission {
    pub at: DateTime<Utc>,
    /// Which of its launch's prompts it is, by this daemon's count. A harness submits a prompt as
    /// the agent takes it up, one at a time in the order given: the launch's brief, then each turn.
    pub prompt: u64,
    pub behind: Behind,
    /// What the harness's prompts say of it, once they carry their text: then nothing else does.
    pub typed: std::sync::Arc<TypedText>,
}

/// The text of a turn typed to an agent, and whether a prompt submitted to it since held that. A
/// harness may drop, reorder or join what was typed, so its place among the prompts does not tell.
#[derive(Debug)]
pub struct TypedText {
    /// Its lines, in each framing it may have been typed in.
    spellings: Vec<Vec<String>>,
    seen: std::sync::Mutex<Seen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// No prompt has come with its text.
    Untold,
    Awaited,
    TakenUp,
}

impl TypedText {
    /// Whether a prompt came with its text.
    pub fn taken_up(&self) -> bool {
        self.seen() == Seen::TakenUp
    }

    fn seen(&self) -> Seen {
        *self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn see(&self, seen: Seen) {
        *self.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = seen;
    }
}

/// `text`'s lines, but for what a composer rewrites: what [`kept`] leaves out, and the 8-bit
/// control sequences and link marks Codex takes out of a paste, with all that follows one with no end.
/// Those spelled with an escape stay: cleat types that as a space.
pub fn lines(text: &str) -> Vec<String> {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(['\u{9b}', '\u{9d}']) {
        plain.push_str(before);
        let link = rest[before.len()..].starts_with('\u{9d}');
        rest = match after.strip_prefix("8;") {
            Some(mark) if link => mark.split_once(['\u{7}', '\u{9c}']).map_or("", |(_, rest)| rest),
            _ if link => after,
            _ => after.split_once(|c| ('@'..='~').contains(&c)).map_or("", |(_, rest)| rest),
        };
    }
    plain.push_str(rest);
    plain.split(['\n', '\r']).map(kept).filter(|line| !line.is_empty()).collect()
}

/// Which of `turns`, each its [`lines`] in each framing it may have been typed in, the prompt `text`
/// holds, by their indexes: whole lines of it, the longest turn that fits, and of equal ones the first.
/// Codex may have joined them in any order, and with a person's.
pub fn held_in(text: &str, turns: &[&[Vec<String>]]) -> Vec<usize> {
    let prompt = lines(text);
    let mut rest = prompt.as_slice();
    let mut held = Vec::new();
    while !rest.is_empty() {
        let fits = |turn: usize| turns[turn].iter().filter(|lines| !lines.is_empty() && rest.starts_with(lines)).map(Vec::len).max();
        let untaken = (0..turns.len()).rev().filter(|turn| !held.contains(turn));
        let longest = untaken.filter_map(|turn| Some((turn, fits(turn)?))).max_by_key(|(_, lines)| *lines);
        let read = longest.map_or(1, |(turn, lines)| {
            held.push(turn);
            lines
        });
        rest = &rest[read..];
    }
    held
}

/// Notes which of the turns `typed`, in the order they were typed, the prompt `text` holds.
fn see_prompt(typed: &[std::sync::Arc<TypedText>], text: &str) {
    let awaited: Vec<_> = typed.iter().filter(|turn| turn.seen() != Seen::TakenUp).collect();
    awaited.iter().for_each(|turn| turn.see(Seen::Awaited));
    let spellings: Vec<_> = awaited.iter().map(|turn| turn.spellings.as_slice()).collect();
    held_in(text, &spellings).into_iter().for_each(|turn| awaited[turn].see(Seen::TakenUp));
}

/// What an agent had yet to finish as a turn was submitted to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behind {
    Nothing,
    /// A turn under way, or one still waiting.
    Turn,
    /// Its launch's brief, which nothing had shown it begin.
    Brief,
}

/// An AgentSession as this home reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentActivityView {
    pub reading: AgentSessionReading,
    /// Whether its home has been heard from recently enough to trust the reading; always true
    /// for this home's own sessions.
    pub current: bool,
    /// When a current reading from another home stops being current unless that home is heard
    /// from again; `None` for this home's own sessions and for a reading that is not current.
    pub stale_at: Option<DateTime<Utc>>,
    /// What this home's daemon has seen of the session beside its activity; `None` for another
    /// home's session, whose progress only its own daemon sees.
    pub progress: Option<CrewProgress>,
}

/// When a crew's agent was last seen making progress that its AgentSession does not record
/// (#3108): the harness's latest tool call, the terminal's latest new output and the latest
/// prompt submitted to it, and when its hooks last reported at all. Only this home's daemon acts on them, in its stall check and its
/// delivery confirmation, so they are held in memory beside the adapter that saw them and traced
/// on each change, never stored or replicated: a restart starts each one afresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrewProgress {
    /// When this daemon began watching: nothing before it was seen, so no quiet is counted from
    /// earlier than it.
    pub watched_from: DateTime<Utc>,
    pub tool_at: Option<DateTime<Utc>>,
    pub output_at: Option<DateTime<Utc>>,
    pub prompt_submit_at: Option<DateTime<Utc>>,
    /// How many prompts were submitted to it: tells one submitted after a turn was typed from one
    /// before it where both carry one instant.
    pub prompts: u64,
    /// How many of `prompts` were of turns since read to end, where the order of both is read, as on a
    /// feeder's thread: a turn read whole at once changes no recorded activity.
    pub prompts_done: u64,
    /// The latest hook of any kind: evidence the hooks are wired, not progress.
    pub hook_at: Option<DateTime<Utc>>,
}

impl CrewProgress {
    /// The latest progress seen, or when watching began if none has been. A hook alone is not
    /// progress.
    pub fn latest(&self) -> DateTime<Utc> {
        [self.tool_at, self.output_at, self.prompt_submit_at].into_iter().flatten().fold(self.watched_from, std::cmp::max)
    }

    /// Whether no hook of `agent`'s has shown it at work.
    fn unheard(&self, agent: Option<&AgentActivityView>) -> bool {
        self.prompts == 0 && self.tool_at.is_none() && !agent.is_some_and(AgentActivityView::reported)
    }

    /// A turn being submitted at `at` to `agent`, which has made this progress. `briefed` is when its
    /// launch was requested, where that was given a brief, and `waiting` the last prompt of the turns
    /// submitted before it that are still to be taken up. `typed` is its text, as
    /// [`ProgressFacts::typed`] follows it.
    pub fn submission(
        &self,
        agent: Option<&AgentActivityView>,
        at: DateTime<Utc>,
        briefed: Option<DateTime<Utc>>,
        waiting: Option<u64>,
        typed: std::sync::Arc<TypedText>,
    ) -> Submission {
        // Those of a launch from before this daemon were not heard here. A launch's request is recorded
        // to the microsecond, so one made just as this daemon began is not from before it.
        let watched = self.watched_from.timestamp_micros();
        let brief_unheard = self.unheard(agent) && briefed.is_some_and(|requested| requested.timestamp_micros() >= watched);
        let ahead = self.prompts.max(u64::from(brief_unheard)).max(waiting.unwrap_or(0));
        // A prompt is heard before the activity it begins is recorded.
        let recorded = agent.and_then(|agent| agent.reading.activity_since).map(|since| since.timestamp_micros());
        let beginning = self.prompt_submit_at.is_some_and(|prompted| recorded.is_none_or(|since| since <= prompted.timestamp_micros()));
        let behind = match agent.and_then(AgentActivityView::live_activity) {
            // Its screen may show its composer before it begins, or it may have no hooks.
            Some(AgentActivity::Idle | AgentActivity::Interrupted) if brief_unheard => Behind::Turn,
            _ if brief_unheard => Behind::Brief,
            Some(AgentActivity::Working | AgentActivity::NeedsInput) => Behind::Turn,
            _ if beginning || ahead > self.prompts => Behind::Turn,
            _ => Behind::Nothing,
        };
        Submission { at, prompt: ahead + 1, behind, typed }
    }
}

/// This home's crews' [`CrewProgress`], by the AgentSession of the launch that made it: what one
/// launch of a session did is never read as another's (#5189). Each time only moves forward; each
/// move is traced.
pub struct ProgressFacts {
    watched_from: DateTime<Utc>,
    sessions: std::sync::Mutex<std::collections::HashMap<String, Held>>,
    listeners: std::sync::Mutex<Vec<std::sync::Weak<ProgressListener>>>,
    /// Which sessions' hooks are being taken in ([`Self::hook_turn`]).
    taking: std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
}

/// Called with an AgentSession's name when a tool call or a prompt submit is first seen for it: what
/// can confirm a turn held for that session.
pub type ProgressListener = dyn Fn(&str) + Send + Sync;

impl std::fmt::Debug for ProgressFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgressFacts").field("watched_from", &self.watched_from).finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Held {
    progress: CrewProgress,
    /// The output last seen, so the same output again is not new.
    output_digest: Option<String>,
    /// Whether its harness's screen has shown it working.
    worked: bool,
    /// The turns typed to it that delivery still holds, in order.
    typed: Vec<std::sync::Weak<TypedText>>,
    /// Whether its prompts come with their text.
    prompts_tell: bool,
    /// The last prompt of the turn that ended last, by its harness's id.
    ended: Option<String>,
}

impl ProgressFacts {
    /// Starts watching at `now`, having seen nothing.
    pub fn new(now: DateTime<Utc>) -> Self {
        Self { watched_from: now, sessions: Default::default(), listeners: Default::default(), taking: Default::default() }
    }

    /// Holds `session`'s hooks to one at a time: agents that run side by side report side by side, and
    /// what each hook leaves the session doing follows from those taken in before it.
    pub async fn hook_turn(&self, session: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let turn = {
            let mut taking = self.taking.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            taking.retain(|_, turn| turn.strong_count() > 0);
            let held = taking.get(session).and_then(std::sync::Weak::upgrade);
            held.unwrap_or_else(|| {
                let turn = std::sync::Arc::default();
                taking.insert(session.to_owned(), std::sync::Arc::downgrade(&turn));
                turn
            })
        };
        turn.lock_owned().await
    }

    /// Calls `listener` at each tool call, prompt submit or hook seen from here on, while it lives.
    pub fn on_turn_evidence(&self, listener: std::sync::Weak<ProgressListener>) {
        let mut listeners = self.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        listeners.retain(|listener| listener.strong_count() > 0);
        listeners.push(listener);
    }

    fn turn_evidence(&self, session: &str) {
        let listeners: Vec<_> =
            self.listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().filter_map(std::sync::Weak::upgrade).collect();
        for listener in listeners {
            listener(session);
        }
    }

    /// The harness reported a tool call at `at`.
    pub fn tool(&self, session: &str, at: DateTime<Utc>) {
        if self.record(session, "tool", at, |progress| &mut progress.tool_at) {
            self.turn_evidence(session);
        }
    }

    /// The terminal showed output fingerprinted `digest` at `at`: progress when it differs from
    /// the output last seen. Returns whether it did.
    pub fn output(&self, session: &str, digest: &str, at: DateTime<Utc>) -> bool {
        let new = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let held = sessions.entry(session.to_owned()).or_insert_with(|| self.empty());
            let new = held.output_digest.as_deref() != Some(digest);
            held.output_digest = Some(digest.to_owned());
            new
        };
        if new {
            self.record(session, "output", at, |progress| &mut progress.output_at);
        }
        new
    }

    /// Follows `text`, about to be typed to the agent, through its prompts for as long as it is held.
    pub fn typed(&self, session: &str, spellings: &[&str]) -> std::sync::Arc<TypedText> {
        let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let held = sessions.entry(session.to_owned()).or_insert_with(|| self.empty());
        let seen = if held.prompts_tell { Seen::Awaited } else { Seen::Untold };
        let typed = std::sync::Arc::new(TypedText { spellings: spellings.iter().map(|text| lines(text)).collect(), seen: seen.into() });
        held.typed.retain(|typed| typed.strong_count() > 0);
        held.typed.push(std::sync::Arc::downgrade(&typed));
        typed
    }

    /// A prompt was submitted to the agent at `at`: `text`, where its harness says.
    pub fn prompt_submit(&self, session: &str, at: DateTime<Utc>, text: Option<&str>) {
        {
            let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let held = sessions.entry(session.to_owned()).or_insert_with(|| self.empty());
            held.progress.prompts += 1;
            if let Some(text) = text {
                held.prompts_tell = true;
                let typed: Vec<_> = held.typed.iter().filter_map(std::sync::Weak::upgrade).collect();
                see_prompt(&typed, text);
            }
        }
        self.record(session, "prompt-submit", at, |progress| &mut progress.prompt_submit_at);
        self.turn_evidence(session);
    }

    /// The turns of every prompt submitted so far were read to end.
    pub fn prompts_done(&self, session: &str) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let progress = &mut sessions.entry(session.to_owned()).or_insert_with(|| self.empty()).progress;
        progress.prompts_done = progress.prompts;
    }

    /// The turn whose last prompt is `prompt`, by its harness's id, ended.
    pub fn turn_ended(&self, session: &str, prompt: &str) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.entry(session.to_owned()).or_insert_with(|| self.empty()).ended = Some(prompt.to_owned());
    }

    /// The last prompt of the turn heard to end last, by its harness's id; none before one is heard.
    pub fn last_ended(&self, session: &str) -> Option<String> {
        self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(session)?.ended.clone()
    }

    /// The harness's hook reported at `at`.
    pub fn hook(&self, session: &str, at: DateTime<Utc>) {
        if self.record(session, "hook", at, |progress| &mut progress.hook_at) {
            self.turn_evidence(session);
        }
    }

    /// The harness's screen showed it working.
    pub fn working(&self, session: &str) {
        let first = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let held = sessions.entry(session.to_owned()).or_insert_with(|| self.empty());
            !std::mem::replace(&mut held.worked, true)
        };
        if first {
            self.turn_evidence(session);
        }
    }

    /// Whether nothing shows yet that `agent`, `session`'s, takes input: a harness may show an empty
    /// composer and drop what is typed there until it has begun its launch's brief (#5489).
    pub fn starting(&self, session: &str, agent: Option<&AgentActivityView>) -> bool {
        let worked = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(session).is_some_and(|held| held.worked);
        !worked && self.get(session).unheard(agent)
    }

    /// The session's progress so far; empty when none has been seen since this daemon started.
    pub fn get(&self, session: &str) -> CrewProgress {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session)
            .map_or_else(|| self.empty().progress, |held| held.progress)
    }

    fn empty(&self) -> Held {
        Held {
            progress: CrewProgress {
                watched_from: self.watched_from,
                tool_at: None,
                output_at: None,
                prompt_submit_at: None,
                prompts: 0,
                prompts_done: 0,
                hook_at: None,
            },
            worked: false,
            output_digest: None,
            typed: Vec::new(),
            prompts_tell: false,
            ended: None,
        }
    }

    /// Forgets an ended session's progress.
    pub fn forget(&self, session: &str) {
        self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
    }

    /// Whether `at` moved the time forward.
    fn record(
        &self,
        session: &str,
        cause: &'static str,
        at: DateTime<Utc>,
        field: fn(&mut CrewProgress) -> &mut Option<DateTime<Utc>>,
    ) -> bool {
        let mut sessions = self.sessions.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let empty = self.empty();
        let held = field(&mut sessions.entry(session.to_owned()).or_insert(empty).progress);
        let moved = held.is_none_or(|held| at > held);
        if moved {
            *held = Some(at);
            tracing::info!(session, cause, %at, "crew progress");
        }
        moved
    }
}

impl AgentActivityView {
    /// The activity a view can act on: none once the session has ended or its home has gone
    /// quiet.
    pub fn live_activity(&self) -> Option<AgentActivity> {
        (self.current && self.reading.ended.is_none()).then_some(self.reading.activity).flatten()
    }

    /// Whether it waits at a permission prompt, as its session records it: a daemon that restarted
    /// since holds none of the hooks that told of the prompt (#6051).
    pub fn at_permission_prompt(&self) -> bool {
        self.live_activity() == Some(AgentActivity::NeedsInput) && self.reading.activity_cause.as_deref() == Some(PERMISSION_REQUEST)
    }

    /// Whether a turn is under way, as its home last said: it is working or asks for input, or a
    /// prompt was submitted to it since it was recorded between turns, whose turn was not read to end.
    /// An ended session has none.
    pub fn in_turn(&self) -> bool {
        if self.reading.ended.is_some() {
            return false;
        }
        if matches!(self.reading.activity, Some(AgentActivity::Working | AgentActivity::NeedsInput)) {
            return true;
        }
        let prompted =
            self.progress.filter(|progress| progress.prompts > progress.prompts_done).and_then(|progress| progress.prompt_submit_at);
        prompted.is_some_and(|at| self.reading.activity_since.is_none_or(|since| at > since))
    }

    /// When the turn under way began: Working's since, while the agent is working.
    pub fn working_since(&self) -> Option<DateTime<Utc>> {
        (self.live_activity() == Some(AgentActivity::Working)).then_some(self.reading.activity_since).flatten()
    }

    /// Since when the agent has been quiet: Idle's since, a screen read's taken [`SCREEN_DEBOUNCE`]
    /// later, while the agent is idle.
    pub fn quiet_since(&self) -> Option<DateTime<Utc>> {
        if !matches!(self.live_activity(), Some(AgentActivity::Idle | AgentActivity::Interrupted)) {
            return None;
        }
        let since = self.reading.activity_since?;
        Some(if self.from_screen() { since + SCREEN_DEBOUNCE } else { since })
    }

    /// Whether the agent's own hooks have been heard since `started`: an activity a hook
    /// reported since then, or, as this daemon saw, any hook or tool call since then.
    pub fn hook_seen_since(&self, started: DateTime<Utc>) -> bool {
        (self.reported() && self.reading.activity_since.is_some_and(|since| since >= started))
            || self.progress.is_some_and(|progress| {
                [progress.hook_at, progress.tool_at, progress.prompt_submit_at].into_iter().flatten().any(|at| at >= started)
            })
    }

    /// `submission`, typed before now. Where an earlier daemon typed it, what that heard of the launch's
    /// prompts is lost: what its agent has done since tells instead, unless it is still on the turn it
    /// was on then.
    pub fn submitted_before(&self, submission: Submission) -> Submission {
        if self.progress.is_some_and(|progress| progress.watched_from <= submission.at) {
            return submission;
        }
        if submission.typed.seen() == Seen::Awaited {
            submission.typed.see(Seen::Untold);
        }
        let behind = if self.working_since().is_some_and(|since| since <= submission.at) { Behind::Turn } else { Behind::Nothing };
        Submission { behind, ..submission }
    }

    /// Whether `submission` waits on a prompt: its own, or as far as that can be told, another ahead of
    /// it. An agent with no hooks heard since its brief does not say.
    pub fn was_behind(&self, submission: &Submission) -> bool {
        if submission.typed.seen() == Seen::Awaited {
            return true;
        }
        match submission.behind {
            Behind::Nothing => false,
            Behind::Turn => self.hooks_heard(),
            Behind::Brief => true,
        }
    }

    /// Whether a prompt this daemon heard is `submission`'s own, told by its text, or by its place where
    /// the harness's prompts come without. Nothing else the agent did tells of one an earlier daemon typed:
    /// it may be of another turn, and a harness may have dropped this one since.
    pub fn prompted(&self, submission: &Submission) -> bool {
        match submission.typed.seen() {
            Seen::TakenUp => true,
            Seen::Awaited => false,
            Seen::Untold => self.progress.is_some_and(|progress| progress.prompts >= submission.prompt),
        }
    }

    /// Whether the agent took up `submission`: its prompt was submitted, told by its text, or by its
    /// place where the harness's prompts come without. By its place, for one behind no other, so
    /// does anything the agent began or its hooks recorded since, as a tool called or a turn already
    /// finished: what follows one that was behind may be of the turn before it. An agent with no hooks
    /// heard is told by its screen: it is idle once it has taken up all it was given, but the Idle of
    /// one that was idle already may be a redraw. An ended session takes no receipt, so its end
    /// confirms nothing.
    pub fn took_up(&self, submission: &Submission) -> bool {
        match submission.typed.seen() {
            Seen::TakenUp => return true,
            Seen::Awaited => return false,
            Seen::Untold => {}
        }
        if self.progress.is_some_and(|progress| progress.prompts >= submission.prompt) {
            return true;
        }
        let since = |at: Option<DateTime<Utc>>| at.is_some_and(|at| at > submission.at);
        if self.was_behind(submission) {
            return !self.hooks_heard() && self.live_activity() == Some(AgentActivity::Idle) && since(self.reading.activity_since);
        }
        since(self.working_since())
            || (self.reading.ended.is_none() && self.reported() && since(self.reading.activity_since))
            || self.progress.is_some_and(|progress| since(progress.prompt_submit_at) || since(progress.tool_at))
    }

    /// Whether this daemon has heard the agent's hooks, or its record holds what they reported.
    fn hooks_heard(&self) -> bool {
        self.hook_seen_since(DateTime::<Utc>::MIN_UTC)
    }

    /// Whether the agent's hooks reported the recorded activity.
    fn reported(&self) -> bool {
        self.reading.activity.is_some() && !self.from_screen() && self.reading.activity_cause.as_deref() != Some(TRANSCRIPT_CAUSE)
    }

    /// Whether the recorded activity was read from the agent's screen rather than reported by it.
    pub fn from_screen(&self) -> bool {
        self.reading.activity_cause.as_deref() == Some(SCREEN_CAUSE)
    }

    /// The reading as a row shows it, marked stale when its home has gone quiet.
    pub fn row_reading(&self) -> AgentSessionReading {
        AgentSessionReading { stale: !self.current, ..self.reading.clone() }
    }
}

/// Keyed reads of the AgentSessions the decided store holds: this home's, and the replicas of
/// every home it follows.
pub trait AgentSessionReads: Send + Sync {
    /// The AgentSession named `name` (its crew's launch name) homed at `origin` (a
    /// replica's origin root; `None` for this home), or `None` when none is held.
    fn read(&self, name: &str, origin: Option<&str>) -> Result<Option<AgentActivityView>, String>;
    /// Each AgentSession written after this call, and each other home heard from, as the store
    /// commits them: a reader judging some sessions reads only those again.
    fn changes(&self) -> Result<futures::stream::BoxStream<'static, AgentSessionChange>, String>;
}

/// What a write of AgentSessions, or hearing from another home, tells their readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSessionChange {
    /// The AgentSession named `name` homed at `origin` (a replica's origin root; `None` for this
    /// home) was written.
    Changed { name: String, origin: Option<String> },
    /// Home `origin` was heard from: its readings may be current again.
    Heard { origin: String },
    /// A home's AgentSessions must be read again whole.
    Rescanned,
}

/// What a running agent's AgentSession says it is doing, as a person is shown it.
pub(crate) fn agent_attention(agent: &AgentActivityView) -> Option<CrewAttention> {
    if agent.reading.ended.is_some() {
        return None;
    }
    if !agent.current {
        return Some(CrewAttention::Unobservable);
    }
    Some(match agent.reading.activity? {
        AgentActivity::Working => CrewAttention::Working,
        AgentActivity::NeedsInput => CrewAttention::NeedsInput,
        AgentActivity::Idle | AgentActivity::Interrupted => CrewAttention::Idle,
    })
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{AgentActivity, AgentSessionEnd, AgentSessionReading, CrewAttention, LifecycleReading};

    use std::collections::VecDeque;

    use hegel::generators as gs;

    use super::{home_current, AgentActivityView, Behind, ProgressFacts, Submission, HOME_HEARD_WITHIN};
    use crate::{
        crew_sessions::{sample, CrewSession},
        ScreenObstruction, TerminalAttention, TerminalAttentionSource, TerminalAttentionState,
    };

    fn agent(activity: AgentActivity, current: bool) -> AgentActivityView {
        AgentActivityView {
            reading: AgentSessionReading {
                ended: None,
                activity: Some(activity),
                activity_since: Some(crate::clock::fixed()),
                activity_cause: Some("Stop".into()),
                stop_notice: None,
                stop_resets_at: None,
                stale: false,
            },
            current,
            stale_at: None,
            progress: None,
        }
    }

    fn running() -> CrewSession {
        sample(LifecycleReading::Ready { identity: "pool-1".into() })
    }

    // The age of a reading is not its freshness: an hour-old Working is current while its home
    // is heard from, and any reading from a home gone quiet is unobservable.
    #[test]
    fn freshness_is_the_homes_not_the_readings() {
        let now = crate::clock::fixed();
        let mut old = agent(AgentActivity::Working, true);
        old.reading.activity_since = Some(now - chrono::Duration::hours(1));
        assert_eq!(running().attention(Some(&old)), Some(CrewAttention::Working));
        assert_eq!(running().attention(Some(&agent(AgentActivity::Working, false))), Some(CrewAttention::Unobservable));
        assert!(home_current(Some(now - HOME_HEARD_WITHIN + chrono::Duration::seconds(1)), now));
        assert!(!home_current(Some(now - HOME_HEARD_WITHIN), now));
        assert!(!home_current(None, now));
    }

    /// An agent whose hooks are all heard, and what this home's daemon holds of it.
    struct Modelled {
        now: chrono::DateTime<chrono::Utc>,
        facts: ProgressFacts,
        view: AgentActivityView,
        /// Whether its harness says what each prompt was.
        tells: bool,
        /// Hooks heard whose activity is not recorded yet.
        unrecorded: VecDeque<(AgentActivity, &'static str)>,
        /// The prompts still to be submitted to it, each what it holds: its brief, nothing; then the
        /// turns typed, by their index, and a person's words, `None`.
        given: VecDeque<Vec<Option<usize>>>,
        in_turn: bool,
        /// Each turn submitted, and whether it was taken up.
        turns: Vec<(Submission, bool)>,
    }

    impl Modelled {
        fn view(&self) -> AgentActivityView {
            AgentActivityView { progress: Some(self.facts.get("launch")), ..self.view.clone() }
        }

        /// Turn `index`'s text: each is the start of the next, but for an unfinished sequence.
        fn text(index: usize) -> String {
            let red = "\u{9b}31mr\u{9d}ed \x1b[0m\u{9d}8;;https://example.com\u{7}link";
            format!("[from the rules]\r\n\r\ngo {red}{}\n\u{9b}31", "\r\non".repeat(index))
        }

        /// [`Self::text`] as cleat types it and Codex submits it.
        fn submitted(index: usize) -> String {
            format!("[from the rules]\n\ngo red  [0mlink{}", "\non".repeat(index))
        }

        fn step(&mut self, step: Step, which: usize) {
            let briefed = self.facts.get("launch").prompts > 0;
            // Of what was typed: its brief is a launch's own.
            let typed = usize::from(!briefed)..self.given.len();
            match step {
                Step::Time => self.now += chrono::Duration::milliseconds(1),
                Step::Type => {
                    let view = self.view();
                    let waiting = self.turns.iter().map(|(turn, _)| turn).filter(|turn| !view.took_up(turn)).map(|turn| turn.prompt).max();
                    let text = self.facts.typed("launch", &[&Self::text(self.turns.len())]);
                    let turn = self.facts.get("launch").submission(Some(&view), self.now, Some(self.now), waiting, text);
                    self.given.push_back(vec![Some(self.turns.len())]);
                    self.turns.push((turn, false));
                }
                Step::TakeUp => {
                    let Some(given) = self.given.pop_front() else { return };
                    self.in_turn = true;
                    self.facts.hook("launch", self.now);
                    let text = given.iter().map(|given| given.map_or("go\non".into(), Self::submitted)).collect::<Vec<_>>().join("\n");
                    let text = match (briefed, which % 2) {
                        (false, _) => "brief".into(),
                        (true, 0) => text,
                        // With what `/ide` puts before it.
                        (true, _) => format!("# Context from my IDE setup:\n\n## My request for Codex:\n{text}"),
                    };
                    self.facts.prompt_submit("launch", self.now, self.tells.then_some(text.as_str()));
                    self.unrecorded.push_back((AgentActivity::Working, "UserPromptSubmit"));
                    given.into_iter().flatten().for_each(|turn| self.turns[turn].1 = true);
                }
                Step::Tool if self.in_turn => {
                    self.facts.hook("launch", self.now);
                    self.facts.tool("launch", self.now);
                    self.unrecorded.push_back((AgentActivity::Working, "PreToolUse"));
                }
                Step::Stop if self.in_turn => {
                    self.in_turn = false;
                    self.facts.hook("launch", self.now);
                    self.unrecorded.push_back((AgentActivity::Idle, "Stop"));
                }
                Step::Record => {
                    let Some((activity, cause)) = self.unrecorded.pop_front() else { return };
                    if self.view.reading.activity != Some(activity) {
                        self.view.reading.activity = Some(activity);
                        self.view.reading.activity_since = Some(self.now);
                        self.view.reading.activity_cause = Some(cause.into());
                    }
                }
                Step::Vanish if self.tells && !typed.is_empty() => drop(self.given.remove(typed.start + which % typed.len())),
                Step::Merge if self.tells && typed.len() > 1 => {
                    let first = typed.start + which % (typed.len() - 1);
                    let next = self.given.remove(first + 1).expect("the next one typed");
                    self.given[first].extend(next);
                }
                Step::Person if self.tells => self.given.push_back(vec![None]),
                _ => {}
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Step {
        /// Some time passes; without it, steps share an instant.
        Time,
        /// A turn is typed, at any point from before the brief is heard.
        Type,
        /// The next prompt given is submitted, on its own or steered into the turn under way.
        TakeUp,
        Tool,
        Stop,
        /// A hook's activity is recorded, which lags the hook.
        Record,
        /// A turn typed is dropped, or taken back by a person.
        Vanish,
        /// Something typed becomes one prompt with the next.
        Merge,
        /// A person types too.
        Person,
    }

    // Behaviour (#5481, #5356): a turn is taken up once a prompt that holds it is submitted, and not by
    // the launch's brief, another turn, or their tools and stops. Where the harness says what each
    // prompt was, that holds too when a typed turn vanishes, or becomes one prompt with the next or
    // with what a person typed.
    #[hegel::test(test_cases = 1000)]
    fn a_turn_is_taken_up_by_its_own_prompt_alone(tc: hegel::TestCase) {
        use Step::*;
        let start = crate::clock::fixed();
        let mut view = agent(AgentActivity::Idle, true);
        (view.reading.activity, view.reading.activity_since, view.reading.activity_cause) = (None, None, None);
        let mut agent = Modelled {
            now: start,
            facts: ProgressFacts::new(start),
            view,
            tells: tc.draw(gs::booleans()),
            unrecorded: VecDeque::new(),
            given: VecDeque::from([Vec::new()]),
            in_turn: false,
            turns: Vec::new(),
        };
        for drawn in tc.draw(gs::vecs(gs::integers::<u8>().max_value(35)).max_size(40)) {
            let step = [Time, Type, TakeUp, Tool, Stop, Record, Vanish, Merge, Person][usize::from(drawn % 9)];
            agent.step(step, usize::from(drawn / 9));
            let view = agent.view();
            for (turn, taken) in &agent.turns {
                assert_eq!(view.took_up(turn), *taken, "after {step:?}: {turn:?}");
            }
        }
    }

    // Behaviour (#5551): the brief of a launch requested as this daemon began is ahead of a turn typed to
    // it, whatever its record of that instant leaves out, and one requested before is not: it went unheard.
    #[test]
    fn a_launch_requested_as_the_daemon_began_has_its_brief_ahead_of_a_turn() {
        let recorded = crate::clock::fixed();
        let behind = |began: chrono::DateTime<chrono::Utc>| {
            let facts = ProgressFacts::new(began);
            facts.get("launch").submission(None, began, Some(recorded), None, facts.typed("launch", &["wake"])).behind
        };
        assert_eq!(behind(recorded), Behind::Brief);
        assert_eq!(behind(recorded + chrono::Duration::nanoseconds(999)), Behind::Brief);
        assert_eq!(behind(recorded + chrono::Duration::microseconds(1)), Behind::Nothing);
    }

    // Behaviour (#5489): a briefed launch takes input once a prompt, a tool, an activity its hooks
    // reported or a screen at work shows it at its brief; another hook does not.
    #[test]
    fn a_briefed_launch_takes_input_once_it_shows_work() {
        let start = crate::clock::fixed();
        let mut silent = agent(AgentActivity::Idle, true);
        (silent.reading.activity, silent.reading.activity_since, silent.reading.activity_cause) = (None, None, None);
        let starting = |show: &dyn Fn(&ProgressFacts)| {
            let facts = ProgressFacts::new(start);
            show(&facts);
            facts.starting("launch", Some(&silent))
        };
        assert!(starting(&|_| {}));
        assert!(starting(&|facts| facts.hook("launch", start)));
        assert!(!starting(&|facts| facts.prompt_submit("launch", start, None)));
        assert!(!starting(&|facts| facts.tool("launch", start)));
        assert!(!starting(&|facts| facts.working("launch")));
        assert!(!ProgressFacts::new(start).starting("launch", Some(&agent(AgentActivity::Working, true))));
    }

    #[test]
    fn activity_maps_to_crew_attention() {
        for (activity, attention) in [
            (AgentActivity::Working, CrewAttention::Working),
            (AgentActivity::NeedsInput, CrewAttention::NeedsInput),
            (AgentActivity::Idle, CrewAttention::Idle),
            (AgentActivity::Interrupted, CrewAttention::Idle),
        ] {
            assert_eq!(running().attention(Some(&agent(activity, true))), Some(attention), "{activity:?}");
        }
    }

    // Delivery holds and an obstructed screen outrank what the agent reports; a session that is
    // not running, has ended, or has no AgentSession yet shows none.
    #[test]
    fn holds_and_obstructions_come_first_and_absence_is_none() {
        let working = agent(AgentActivity::Working, true);
        let mut session = running();
        session.delivery.unconfirmed_since = Some(crate::clock::fixed());
        assert_eq!(session.attention(Some(&working)), Some(CrewAttention::DeliveryUnconfirmed));

        let mut session = running();
        session.observation.attention = Some(TerminalAttention {
            state: TerminalAttentionState::Unobservable,
            as_of: crate::clock::fixed(),
            source: TerminalAttentionSource::Screen,
        });
        session.observation.screen_obstruction = Some(ScreenObstruction::ComposerText { reply: None, chars: 3 });
        assert_eq!(session.attention(Some(&working)), Some(CrewAttention::IdleComposerText));

        assert_eq!(running().attention(None), None);
        let mut ended = working.clone();
        ended.reading.ended = Some(AgentSessionEnd::Lost);
        assert_eq!(running().attention(Some(&ended)), None);
        let stopped = sample(LifecycleReading::Released);
        assert_eq!(stopped.attention(Some(&working)), None);
    }
}
