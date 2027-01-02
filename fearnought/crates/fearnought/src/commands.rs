use std::cell::RefCell;
use std::io::{self, stdin, stdout, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread::scope;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand, ValueEnum};
use conversation_events::{
    write as write_events, Event, Hello, Interrupt, Outcome, Page, ResumeEntry, ResumeStatus, RunFinished, Snapshot, CONTRACT,
};
use fearnought_client::{Endpoint, Moment, Route, Standing, Step, Subject, Tail, Thread};
use fearnought_tui::{run as run_screen, Choice, Opened, Source};
use serde_json::{from_slice, json, to_value, Value};
use uuid::Uuid;

mod crew;
mod questions;
mod transcript;

use crew::{ended, running, Crew};
use transcript::{clean, cut_to, Transcript};

const NEEDS_INPUT: u8 = 3;
const FAILED: u8 = 4;
const TIMED_OUT: u8 = 5;

pub const EXITS: &str = "Exit codes of `wait`, `follow --until` and `send --wait`:
  0  it is idle
  3  it needs input: an approval or an answer
  4  it failed
  5  the --timeout passed
In any command, 1 is a failure to do as asked and 2 a mistake in the command line.";

#[derive(Subcommand)]
pub enum Command {
    /// List conversations: status, title and what each waits on
    List(List),
    /// Show a conversation's newest items, long ones cut
    Read(ReadArgs),
    /// Read and drive a conversation on a full screen
    ///
    /// Enter sends, Tab goes to an open question and to the conversation, Ctrl+F finds, Ctrl+T shows
    /// the checklist, tasks and subagents, Esc stops the turn, and Ctrl+C leaves, which never stops
    /// the agent.
    Open(Open),
    /// Show a conversation as it goes on
    Follow(Follow),
    /// Wait until a conversation is idle, needs input or has failed; the exit code says which
    ///
    /// It answers for where the conversation stands now. Just after a separate `send`, that can
    /// still be the turn before: a harness may take a message before it starts on it. To wait for
    /// what comes of a message, use `send --wait`.
    Wait(Wait),
    /// Send a message to a conversation
    Send(Send),
    /// Stop a conversation's turn
    Stop(Stop),
    /// Answer the approval or question a conversation waits on
    Answer(Answer),
}

#[derive(Args)]
struct Target {
    /// A crew's address, or the path of a server's socket (with a / or . in front)
    ///
    /// An address as `flotilla message contacts` shows it, or a part that names one crew:
    /// [PROJECT/]CONVOY[/VESSEL][/ROLE], CONVOY@PROJECT or project:P/convoy:C/role:R. A convoy
    /// goes by the name it was started with, as `flotilla convoy` takes it, or its record's. Where
    /// none it names runs, the last conversation of one that has finished is read.
    target: String,
    /// The conversation, where the server has several
    #[arg(long)]
    thread: Option<String>,
    /// Print JSON Lines: the conversation contract's own events, where the answer is some
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub struct Open {
    /// A crew's address or the path of a server's socket, as for `read`; without one, pick from what `list` shows
    target: Option<String>,
    /// The conversation, where the server has several
    #[arg(long, requires = "target")]
    thread: Option<String>,
}

#[derive(Args)]
pub struct List {
    /// A crew, convoy or project, or the path of a server's socket; all the fleet's crews if left out
    target: Option<String>,
    /// List subagents' conversations too
    #[arg(long)]
    all: bool,
    /// Print a JSON object for each conversation
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct Shown {
    /// How many items to show: messages and tool calls
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=500))]
    items: u32,
    /// Show messages and tool output whole
    #[arg(long)]
    full: bool,
}

#[derive(Args)]
pub struct ReadArgs {
    #[command(flatten)]
    target: Target,
    #[command(flatten)]
    shown: Shown,
    /// Show the items before this event, which a page's last line names
    #[arg(long, value_name = "SEQ")]
    before: Option<u64>,
}

#[derive(Args)]
pub struct Follow {
    #[command(flatten)]
    target: Target,
    #[command(flatten)]
    shown: Shown,
    /// Stop at any of these, comma-separated, with its exit code
    #[arg(long, value_enum, value_delimiter = ',', value_name = "MOMENT")]
    until: Vec<Until>,
    #[command(flatten)]
    timeout: Timeout,
}

#[derive(Args)]
pub struct Wait {
    #[command(flatten)]
    target: Target,
    /// The moments to wait for, comma-separated; any of them if left out
    #[arg(long = "for", value_enum, value_delimiter = ',', value_name = "MOMENT")]
    until: Vec<Until>,
    #[command(flatten)]
    timeout: Timeout,
}

#[derive(Args)]
struct Timeout {
    /// Give up after this many seconds
    #[arg(long = "timeout", value_name = "SECONDS")]
    seconds: Option<u64>,
}

impl Timeout {
    fn deadline(&self) -> Option<Instant> {
        self.seconds.and_then(|seconds| Instant::now().checked_add(Duration::from_secs(seconds)))
    }
}

#[derive(Args)]
pub struct Send {
    #[command(flatten)]
    target: Target,
    /// The message, or - to read it from standard input
    message: String,
    /// Hold it until the running turn ends
    #[arg(long, conflicts_with = "steer")]
    queue: bool,
    /// Give it to the running turn
    #[arg(long)]
    steer: bool,
    /// Wait, as `wait` does, for what the conversation comes to after the message
    #[arg(long)]
    wait: bool,
    #[command(flatten)]
    timeout: Timeout,
}

#[derive(Args)]
pub struct Stop {
    #[command(flatten)]
    target: Target,
}

#[derive(Args)]
pub struct Answer {
    #[command(flatten)]
    target: Target,
    /// A choice, such as approve or deny, or text: one for each required thing asked, then any optional ones, in order
    #[arg(required_unless_present = "dismiss")]
    answers: Vec<String>,
    /// Decline to answer
    #[arg(long, conflicts_with = "answers")]
    dismiss: bool,
    /// Which approval or question: refused if it is no longer open
    ///
    /// Give it whenever what is asked was read earlier: without it, the answer goes to whatever is
    /// open now, which may be something newer.
    #[arg(long, value_name = "ID")]
    id: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Until {
    Idle,
    NeedsInput,
    Failed,
}

impl Until {
    fn of(moment: Moment) -> Option<Until> {
        match moment {
            Moment::Running => None,
            Moment::Idle => Some(Until::Idle),
            Moment::NeedsInput => Some(Until::NeedsInput),
            Moment::Failed => Some(Until::Failed),
        }
    }

    fn exit(self) -> ExitCode {
        match self {
            Until::Idle => ExitCode::SUCCESS,
            Until::NeedsInput => ExitCode::from(NEEDS_INPUT),
            Until::Failed => ExitCode::from(FAILED),
        }
    }
}

enum Failure {
    Said(String),
    /// Whoever read the output has gone, as `head` does.
    Unread,
}

impl From<String> for Failure {
    fn from(why: String) -> Failure {
        Failure::Said(why)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Failure {
        match error.kind() {
            ErrorKind::BrokenPipe => Failure::Unread,
            _ => Failure::Said(error.to_string()),
        }
    }
}

type Done = Result<ExitCode, Failure>;

pub fn run(command: Command) -> ExitCode {
    let done = match command {
        Command::List(args) => list(&args),
        Command::Read(args) => read(&args),
        Command::Open(args) => open_screen(args),
        Command::Follow(args) => follow(&args),
        Command::Wait(args) => wait(&args),
        Command::Send(args) => send(&args),
        Command::Stop(args) => stop(&args),
        Command::Answer(args) => answer(&args),
    };
    match done {
        Ok(code) => code,
        Err(Failure::Unread) => ExitCode::SUCCESS,
        Err(Failure::Said(why)) => {
            eprintln!("fearnought: {}", clean(&why));
            ExitCode::FAILURE
        }
    }
}

fn say(text: &str) -> io::Result<()> {
    let mut out = stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn say_events<'a>(events: impl IntoIterator<Item = &'a Event>) -> io::Result<()> {
    let mut out = stdout().lock();
    write_events(&mut out, events)?;
    out.flush()
}

/// The server's error body says why as JSON.
fn refusal(why: String) -> String {
    let body = from_slice::<Value>(why.as_bytes()).unwrap_or_default();
    match (body["error"].as_str(), body.get("by")) {
        (Some("answered"), Some(by)) => format!("it was already answered: {by}"),
        (Some(error), _) => error.to_owned(),
        _ => format!("its server gave nothing: {why}"),
    }
}

/// A target that reads as a path is a socket's: no address starts with these.
fn socket(target: &str) -> Option<PathBuf> {
    let path = PathBuf::from(target);
    (path.is_absolute() || target.starts_with(['.', '/', '\\'])).then_some(path)
}

fn open(route: Route) -> Result<Endpoint, String> {
    Endpoint::open(&route).map_err(|error| error.to_string())
}

/// The running crews `target` names.
fn crews(target: &str) -> Result<Vec<Crew>, String> {
    let mut crews = running()?;
    crews.retain(|crew| crew.is_named(target));
    crews.sort_by_key(Crew::address);
    Ok(crews)
}

fn none(target: &str) -> String {
    format!(
        "no conversation is of {target}. `fearnought list` names those running; a running crew in a terminal has none, and `flotilla attach` opens it"
    )
}

/// A conversation and where it is served.
struct Conversation {
    endpoint: Endpoint,
    thread: String,
    crew: Option<Crew>,
}

impl Conversation {
    fn subject(&self) -> Subject {
        let ended = self.crew.as_ref().is_some_and(|crew| crew.ended.is_some());
        if ended {
            Subject::Session(self.thread.clone())
        } else {
            Subject::Thread(self.thread.clone())
        }
    }
}

impl Target {
    /// Its conversation, to drive it: one that has ended only reads.
    fn running(&self) -> Result<Conversation, String> {
        let conversation = self.conversation()?;
        match conversation.crew.as_ref().filter(|crew| crew.ended.is_some()) {
            Some(crew) => Err(format!("{} has finished, and takes nothing more; `{}` shows it", crew.address(), self.command("open"))),
            None => Ok(conversation),
        }
    }

    fn conversation(&self) -> Result<Conversation, String> {
        if let Some(socket) = socket(&self.target) {
            let endpoint = open(Route::Local(socket))?;
            let thread = match &self.thread {
                Some(thread) => thread.clone(),
                None => sole(endpoint.threads().map_err(refusal)?)?,
            };
            return Ok(Conversation { endpoint, thread, crew: None });
        }
        let mut crews = crews(&self.target)?;
        // Ended ones only where none runs, so that a name goes on finding the one that does.
        if crews.is_empty() {
            crews = ended(&self.target)?;
            crews.sort_by_key(Crew::address);
        }
        if crews.is_empty() {
            return Err(none(&self.target));
        }
        let [crew] = &crews[..] else {
            let addresses: Vec<String> = crews.iter().map(|crew| format!("\n  {}", crew.address())).collect();
            return Err(format!("{} names several conversations; name one:{}", self.target, addresses.concat()));
        };
        if let Some(session) = &crew.ended {
            if self.thread.is_some() {
                return Err(format!("{} has finished: only its main conversation was kept, so leave out --thread", crew.address()));
            }
            return Ok(Conversation { endpoint: open(crew.route()?)?, thread: session.clone(), crew: Some(crew.clone()) });
        }
        let thread = self.thread.clone().or_else(|| crew.thread.clone());
        let thread = thread.ok_or_else(|| format!("{}'s conversation is still starting", crew.address()))?;
        Ok(Conversation { endpoint: open(crew.route()?)?, thread, crew: Some(crew.clone()) })
    }

    fn tail(&self, items: u32) -> Result<(Conversation, Tail), String> {
        let conversation = self.conversation()?;
        let tail = Tail::open(&conversation.endpoint, conversation.subject(), items).map_err(refusal)?;
        Ok((conversation, tail))
    }

    /// The command line for `verb` on the same conversation, to suggest.
    fn command(&self, verb: &str) -> String {
        let thread = self.thread.as_ref().map(|thread| format!(" --thread {thread}")).unwrap_or_default();
        format!("fearnought {verb} {}{thread}", quoted(&self.target))
    }
}

/// How to answer each of `interrupts`, by its id: what is open by the time
/// someone has read this may be something else.
fn answers(target: &Target, interrupts: &[Interrupt]) -> String {
    let verb = target.command("answer");
    interrupts.iter().map(|interrupt| format!("answer: {verb} --id {} ANSWER\n", quoted(&interrupt.id))).collect()
}

fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-:@%#+=".contains(c);
    if word.chars().all(plain) && !word.starts_with('#') {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// The server's one conversation, subagents' aside.
fn sole(threads: Vec<Thread>) -> Result<String, String> {
    let mains: Vec<Thread> = threads.into_iter().filter(|thread| thread.parent.is_none()).collect();
    match &mains[..] {
        [one] => Ok(one.thread_id.clone()),
        [] => Err("the server has no conversation yet".into()),
        several => {
            let named = |thread: &Thread| format!("\n  {}  {}", thread.thread_id, thread.title.as_deref().unwrap_or_default());
            Err(format!("the server has several conversations; name one with --thread:{}", several.iter().map(named).collect::<String>()))
        }
    }
}

/// A conversation as `list` finds it.
struct Listed {
    crew: Option<Crew>,
    thread: Thread,
    /// Where it stands and what it waits on, or why that can't be read.
    stands: Result<(Standing, String), String>,
    subagents: usize,
}

impl Listed {
    fn read(endpoint: &Endpoint, crew: Option<Crew>, thread: Thread, subagents: usize) -> Listed {
        let stands = endpoint.page(thread.thread_id.as_str(), None, 1).map_err(refusal).map(|page| {
            let (mut standing, mut transcript) = (Standing::default(), Transcript::default());
            for event in &page.events {
                standing.push(event);
                transcript.push(event);
            }
            let waits = transcript.waiting(standing.interrupts());
            (standing, waits)
        });
        Listed { crew, thread, stands, subagents }
    }

    fn json(&self) -> Value {
        let mut entry = to_value(&self.thread).unwrap_or_default();
        if let Some(crew) = &self.crew {
            entry["crew"] = Value::from(crew.address());
            if let Some(name) = crew.convoy_name() {
                entry["convoy"] = Value::from(name);
            }
        }
        match &self.stands {
            Ok((standing, _)) => {
                entry["status"] = Value::from(word(standing.moment()));
                if !standing.interrupts().is_empty() {
                    entry["interrupts"] = json!(standing.interrupts());
                }
                if let Some(failure) = standing.failure() {
                    entry["error"] = Value::from(failure);
                }
            }
            Err(why) => {
                entry["status"] = Value::from("unreachable");
                entry["error"] = Value::from(why.as_str());
            }
        }
        entry
    }

    fn text(&self) -> String {
        let (status, detail) = match &self.stands {
            Ok((standing, waits)) => (word(standing.moment()), standing.failure().map(clean).unwrap_or_else(|| waits.clone())),
            Err(why) => ("unreachable", clean(why)),
        };
        let (thread, title) = (&self.thread.thread_id, self.thread.title.as_deref().map(clean).unwrap_or_default());
        let named = self.crew.as_ref().map_or_else(
            || thread.clone(),
            |crew| match crew.convoy_name() {
                // A standing convoy's address says its name already.
                Some(name) if crew.name != crew.convoy => format!("{} ({name})", crew.address()),
                _ => crew.address(),
            },
        );
        let mut lines = vec![format!("{status:<12} {named}")];
        lines.extend((!title.is_empty()).then_some(title));
        lines.extend(self.crew.as_ref().map(|_| format!("thread {thread}")));
        lines.extend(self.thread.parent.as_ref().map(|parent| format!("subagent of {}", parent.thread_id)));
        lines.extend((self.subagents > 0).then(|| format!("and {} subagents (--all)", self.subagents)));
        lines.extend(detail.lines().map(str::to_owned));
        lines.join("\n             ") + "\n"
    }
}

fn word(moment: Moment) -> &'static str {
    match moment {
        Moment::Running => "running",
        Moment::Idle => "idle",
        Moment::NeedsInput => "needs-input",
        Moment::Failed => "failed",
    }
}

/// `main` and, where `all`, the threads under it.
fn listed(endpoint: &Endpoint, crew: Option<Crew>, threads: &[Thread], main: Thread, all: bool) -> Vec<Listed> {
    let mut under = vec![main.thread_id.clone()];
    let mut subagents = vec![];
    for thread in threads {
        if thread.parent.as_ref().is_some_and(|parent| under.contains(&parent.thread_id)) {
            under.push(thread.thread_id.clone());
            subagents.push(thread.clone());
        }
    }
    let mut listed = vec![Listed::read(endpoint, crew, main, if all { 0 } else { subagents.len() })];
    if all {
        listed.extend(subagents.into_iter().map(|thread| Listed::read(endpoint, None, thread, 0)));
    }
    listed
}

fn list_crew(crew: &Crew, all: bool) -> Vec<Listed> {
    let mut main = Thread { thread_id: crew.thread.clone().unwrap_or_default(), ..Thread::default() };
    let read = crew.route().and_then(open).and_then(|endpoint| {
        crew.thread.as_ref().ok_or("its conversation is still starting")?;
        let threads = endpoint.threads().map_err(refusal)?;
        Ok((endpoint, threads))
    });
    match read {
        Ok((endpoint, threads)) => {
            main = threads.iter().find(|thread| thread.thread_id == main.thread_id).cloned().unwrap_or(main);
            listed(&endpoint, Some(crew.clone()), &threads, main, all)
        }
        Err(why) => vec![Listed { crew: Some(crew.clone()), thread: main, stands: Err(why), subagents: 0 }],
    }
}

/// The conversations `list` shows, subagents' only with `all`.
fn found(target: Option<&str>, all: bool) -> Result<Vec<Listed>, String> {
    match target.and_then(socket) {
        Some(socket) => {
            let endpoint = open(Route::Local(socket))?;
            let threads = endpoint.threads().map_err(refusal)?;
            let mains = threads.iter().filter(|thread| thread.parent.is_none()).cloned();
            Ok(mains.flat_map(|main| listed(&endpoint, None, &threads, main, all)).collect())
        }
        None => {
            let crews = match target {
                Some(target) => crews(target)?,
                None => {
                    let mut crews = running()?;
                    crews.sort_by_key(Crew::address);
                    crews
                }
            };
            if let Some(target) = target.filter(|_| crews.is_empty()) {
                return Err(none(target));
            }
            // At once, so one that doesn't answer holds up no other.
            Ok(scope(|scope| {
                let asked: Vec<_> = crews.iter().map(|crew| scope.spawn(move || list_crew(crew, all))).collect();
                asked.into_iter().flat_map(|crew| crew.join().expect("listing a crew doesn't panic")).collect()
            }))
        }
    }
}

fn open_screen(args: Open) -> Done {
    let titled = |crew: &Crew| {
        let convoy = if crew.name.is_empty() { &crew.convoy } else { &crew.name };
        [convoy, &crew.role].into_iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
    };
    let source = match args.target {
        Some(target) => {
            let conversation = Target { target, thread: args.thread, json: false }.conversation()?;
            let (subject, name) = (conversation.subject(), conversation.crew.as_ref().map(titled).unwrap_or_default());
            Source::Conversation(Opened { endpoint: conversation.endpoint, subject, name })
        }
        None => {
            let found = found(None, false)?;
            let choice = |listed: &Listed| {
                let text = listed.text();
                let (name, detail) = text.split_once('\n').unwrap_or((&text, ""));
                Choice { name: name.to_owned(), detail: detail.split_whitespace().collect::<Vec<_>>().join(" ") }
            };
            let choices = found.iter().map(choice).collect();
            let opening = move |at: usize| {
                let Listed { crew: Some(crew), thread, .. } = &found[at] else { return Err("it has no crew".to_owned()) };
                if thread.thread_id.is_empty() {
                    return Err(format!("{}'s conversation is still starting", crew.address()));
                }
                Ok(Opened { endpoint: open(crew.route()?)?, subject: Subject::Thread(thread.thread_id.clone()), name: titled(crew) })
            };
            Source::Pick(choices, Box::new(opening))
        }
    };
    run_screen(source)?;
    Ok(ExitCode::SUCCESS)
}

fn list(args: &List) -> Done {
    let found = found(args.target.as_deref(), args.all)?;
    if args.json {
        say(&found.iter().map(|listed| listed.json().to_string() + "\n").collect::<String>())?;
    } else if found.is_empty() {
        say("no conversations\n")?;
    } else {
        say(&found.iter().map(Listed::text).collect::<String>())?;
    }
    Ok(ExitCode::SUCCESS)
}

/// `page`'s newest `shown.items` as events, after a hello that says what is
/// older, as a watch's does.
fn say_page(page: &Page, thread: &str) -> io::Result<()> {
    let snapshot = Snapshot { earlier_items: page.earlier_items, oldest_seq: page.oldest_seq };
    let hello = Hello { contract: CONTRACT, thread_id: thread.to_owned(), capabilities: None, snapshot: Some(snapshot) };
    say_events([&Event::Hello(hello)])?;
    say_events(&page.events)
}

fn read(args: &ReadArgs) -> Done {
    let conversation = args.target.conversation()?;
    let mut page = conversation.endpoint.page(conversation.subject(), args.before, args.shown.items).map_err(refusal)?;
    let mut standing = Standing::default();
    page.events.iter().for_each(|event| standing.push(event));
    let cut = cut_to(&mut page, args.shown.items);
    if args.target.json {
        say_page(&page, &conversation.thread)?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut transcript = Transcript::new(args.shown.full);
    let mut text = page_text(&mut transcript, &cut, &page);
    text.push_str(&transcript.open());
    let ended = matches!(conversation.subject(), Subject::Session(_)) && standing.moment() != Moment::Failed;
    let status = args.before.is_none().then(|| if ended { FINISHED } else { word(standing.moment()) });
    let older = (page.earlier_items > 0)
        .then(|| format!("{} earlier: {} --before {}", page.earlier_items, args.target.command("read"), page.oldest_seq));
    let last = status.map(str::to_owned).into_iter().chain(older).collect::<Vec<_>>().join("; ");
    if last.is_empty() && text.is_empty() {
        text.push_str("== nothing earlier\n");
    } else if !last.is_empty() {
        text.push_str(&format!("== {last}\n"));
    }
    say(&text)?;
    Ok(ExitCode::SUCCESS)
}

/// What was cut off is taken in unshown, for the titles of its calls.
fn page_text(transcript: &mut Transcript, cut: &[Event], page: &Page) -> String {
    for event in cut {
        transcript.push(event);
    }
    page.events.iter().map(|event| transcript.push(event)).collect()
}

fn follow(args: &Follow) -> Done {
    let deadline = args.timeout.deadline();
    let (conversation, mut tail) = args.target.tail(args.shown.items)?;
    let mut page = tail.page().clone();
    let cut = cut_to(&mut page, args.shown.items);
    let mut transcript = Transcript::new(args.shown.full);
    let json = args.target.json;
    if json {
        say_page(&page, &conversation.thread)?;
    } else {
        let open = tail.standing().map(|standing| answers(&args.target, standing.interrupts())).unwrap_or_default();
        say(&(page_text(&mut transcript, &cut, &page) + &open))?;
    }
    let reached = |tail: &Tail| tail.standing().and_then(|standing| at(standing, &args.until)).filter(|_| !args.until.is_empty());
    let step = |event: &Event| {
        if json {
            say_events([event])
        } else {
            let asked = match event {
                Event::RunFinished(RunFinished { outcome: Some(Outcome::Interrupt { interrupts }), .. }) => {
                    answers(&args.target, interrupts)
                }
                _ => String::new(),
            };
            say(&(transcript.push(event) + &asked))
        }
    };
    match until(&mut tail, deadline, reached, step)? {
        Some(moment) => Ok(moment.exit()),
        None if tail.finished() => {
            if !args.until.is_empty() {
                return Err(UNREACHED.to_owned().into());
            }
            if !json {
                say(&format!("== {FINISHED}\n"))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        None => Ok(ExitCode::from(TIMED_OUT)),
    }
}

/// The moment `standing` is at, if it is one of `wanted`, or any if none is.
fn at(standing: &Standing, wanted: &[Until]) -> Option<Until> {
    Until::of(standing.moment()).filter(|moment| wanted.is_empty() || wanted.contains(moment))
}

/// What a conversation is whose session has ended.
const FINISHED: &str = "finished";
const UNREACHED: &str = "the conversation has finished, and didn't come to that";

/// Follows `tail`, each event to `step`, until `reached`; None once
/// `deadline` passes, or the session has ended.
fn until<T>(
    tail: &mut Tail,
    deadline: Option<Instant>,
    mut reached: impl FnMut(&Tail) -> Option<T>,
    mut step: impl FnMut(&Event) -> io::Result<()>,
) -> Result<Option<T>, Failure> {
    let mut lost = false;
    loop {
        if let Some(reached) = reached(tail) {
            return Ok(Some(reached));
        }
        match tail.next(deadline).map_err(refusal)? {
            Step::Event(event) => step(&event)?,
            Step::Opened => lost = false,
            // Said once, as nothing else says why a wait goes on.
            Step::Lost(why) if !lost => {
                lost = true;
                eprintln!("fearnought: lost its server, and trying again: {}", clean(&why));
            }
            Step::Lost(_) => {}
            Step::TimedOut | Step::Finished { .. } => return Ok(None),
        }
    }
}

fn wait(args: &Wait) -> Done {
    let deadline = args.timeout.deadline();
    let (_, mut tail) = args.target.tail(1)?;
    let mut transcript = Transcript::default();
    tail.page().events.iter().for_each(|event| drop(transcript.push(event)));
    let reached = until(
        &mut tail,
        deadline,
        |tail| at(tail.standing()?, &args.until),
        |event| {
            transcript.push(event);
            Ok(())
        },
    )?;
    arrived(&args.target, &tail, &transcript, reached)
}

/// Says the moment `tail` came to, and exits with its code.
fn arrived(target: &Target, tail: &Tail, transcript: &Transcript, reached: Option<Until>) -> Done {
    let (Some(moment), Some(standing)) = (reached, tail.standing()) else {
        if tail.finished() {
            return Err(UNREACHED.to_owned().into());
        }
        if !target.json {
            say("timed out\n")?;
        }
        return Ok(ExitCode::from(TIMED_OUT));
    };
    if target.json {
        say_events(standing.event())?;
        return Ok(moment.exit());
    }
    let mut text = word(standing.moment()).to_owned();
    match moment {
        Until::Idle => text.push('\n'),
        Until::Failed => text.push_str(&format!(": {}\n", clean(standing.failure().unwrap_or_default()))),
        Until::NeedsInput => {
            text.push('\n');
            text.push_str(&transcript.waiting(standing.interrupts()));
            text.push_str(&answers(target, standing.interrupts()));
        }
    }
    say(&text)?;
    Ok(moment.exit())
}

/// Whether the message sent has come up in the conversation, from its events.
#[derive(Default)]
struct Sent {
    id: String,
    taken: bool,
    stopped: bool,
}

impl Sent {
    fn push(&mut self, event: &Event) {
        match event {
            Event::TextMessageStart(message) if message.message_id == self.id => self.taken = true,
            // A feeder's own command, such as Codex's /compact, is shown as this instead.
            Event::Custom(custom) if custom.name == "command" => self.taken = true,
            // The feeder went, and what was queued with it.
            Event::RunError(_) => self.taken = true,
            Event::RunFinished(run) => self.stopped = run.outcome == Some(Outcome::Cancelled),
            _ => {}
        }
    }
}

fn send(args: &Send) -> Done {
    let mut message = args.message.clone();
    if message == "-" {
        message.clear();
        stdin().read_to_string(&mut message)?;
    }
    if message.trim().is_empty() {
        return Err(Failure::Said("the message is empty".into()));
    }
    let mode = if args.queue { Some("queue") } else { args.steer.then_some("steer") };
    let deadline = args.timeout.deadline();
    // Before the message goes, so nothing that follows it is missed.
    let (conversation, mut tail) = match args.wait || mode.is_some() {
        true => {
            let conversation = args.target.running()?;
            let tail = Tail::open(&conversation.endpoint, conversation.subject(), 1).map_err(refusal)?;
            (conversation, Some(tail))
        }
        false => (args.target.running()?, None),
    };
    let transcript = RefCell::new(Transcript::default());
    tail.iter().flat_map(|tail| &tail.page().events).for_each(|event| drop(transcript.borrow_mut().push(event)));
    if let (Some(mode), Some(tail)) = (mode, &mut tail) {
        // A feeder ignores a mode it doesn't know, and would do the other.
        let modes = until(
            tail,
            deadline,
            |tail| tail.capabilities().map(|takes| takes.modes.clone()),
            |event| {
                transcript.borrow_mut().push(event);
                Ok(())
            },
        )?;
        let Some(modes) = modes else {
            return Err(Failure::Said("timed out before its server said what it takes; nothing was sent".into()));
        };
        if !modes.iter().any(|offered| offered == mode) {
            return Err(Failure::Said(format!("this conversation doesn't take --{mode}")));
        }
    }
    let id = Uuid::new_v4().to_string();
    conversation.endpoint.prompt(&conversation.thread, &id, &message, mode).wait().map_err(refusal)?;
    say(&if args.target.json { format!("{}\n", json!({"messageId": id})) } else { format!("sent {id}\n") })?;
    let Some(mut tail) = tail.filter(|_| args.wait) else { return Ok(ExitCode::SUCCESS) };
    let sent = RefCell::new(Sent { id, ..Sent::default() });
    let reached = until(
        &mut tail,
        deadline,
        |tail| {
            let (standing, sent) = (tail.standing()?, sent.borrow());
            // A stop drops what was queued, which then never comes up.
            let dropped = sent.stopped && !sent.taken && standing.moment() == Moment::Idle;
            // Nor does it while an answer is owed first.
            let held = standing.moment() == Moment::NeedsInput;
            (sent.taken || dropped || held).then(|| at(standing, &[]))?
        },
        |event| {
            sent.borrow_mut().push(event);
            transcript.borrow_mut().push(event);
            Ok(())
        },
    )?;
    if reached.is_some_and(|moment| moment != Until::NeedsInput) && !sent.borrow().taken {
        return Err(Failure::Said("the conversation was stopped before it took the message".into()));
    }
    let transcript = transcript.borrow();
    arrived(&args.target, &tail, &transcript, reached)
}

fn stop(args: &Stop) -> Done {
    let conversation = args.target.running()?;
    let reply = conversation.endpoint.stop(&conversation.thread).wait().map_err(refusal)?;
    let reply: Value = from_slice(&reply).map_err(|error| format!("the server's answer: {error}"))?;
    say(&match (args.target.json, reply["stopped"].as_bool()) {
        (true, _) => format!("{reply}\n"),
        (false, Some(true)) => "stopped\n".to_owned(),
        (false, _) => "nothing was running\n".to_owned(),
    })?;
    Ok(ExitCode::SUCCESS)
}

fn answer(args: &Answer) -> Done {
    let conversation = args.target.running()?;
    let page = conversation.endpoint.page(conversation.subject(), None, 1).map_err(refusal)?;
    let mut standing = Standing::default();
    page.events.iter().for_each(|event| standing.push(event));
    let interrupt = asked(standing.interrupts(), args.id.as_deref())?;
    let entry = if args.dismiss {
        ResumeEntry { interrupt_id: interrupt.id.clone(), status: ResumeStatus::Cancelled, payload: None }
    } else {
        questions::answer(interrupt, &args.answers)?
    };
    conversation.endpoint.answer(&conversation.thread, &entry).wait().map_err(refusal)?;
    say(&if args.target.json { format!("{}\n", json!(entry)) } else { "answered\n".to_owned() })?;
    Ok(ExitCode::SUCCESS)
}

fn asked<'a>(interrupts: &'a [Interrupt], id: Option<&str>) -> Result<&'a Interrupt, String> {
    let found: Vec<&Interrupt> = interrupts.iter().filter(|interrupt| id.is_none_or(|id| interrupt.id == id)).collect();
    match (&found[..], id) {
        ([one], _) => Ok(one),
        ([], None) => Err("it waits on nothing".into()),
        ([], Some(id)) => Err(format!("it doesn't wait on {id}")),
        (several, _) => {
            let named = |interrupt: &&Interrupt| format!("\n{}: {}", interrupt.id, questions::describe(interrupt, None).join("\n  "));
            Err(format!("it waits on several things; name one with --id:{}", several.iter().map(named).collect::<String>()))
        }
    }
}
