use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::StatusCode;
use conversation_events::{Hello, Snapshot, CONTRACT, STATUS, STATUS_IDLE};
use serde_json::{from_value, json, Map, Value};
use tokio::sync::{mpsc, watch};

use crate::feeders::Feeder;
use crate::history::{prompt_id, History, Page};

/// How many events a watcher may fall behind by before its stream is cut;
/// it resumes from what the history still keeps, or a snapshot.
const WATCH_QUEUE: usize = 4096;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub buffer: usize,
    /// A snapshot holds at least this many bytes of whole turns.
    pub page_bytes: usize,
}

impl Default for Options {
    fn default() -> Options {
        Options { buffer: 100_000, page_bytes: 256 * 1024 }
    }
}

pub struct Server {
    pub options: Options,
    /// Each thread's `seq` starts here: past any an earlier server gave out,
    /// as long as it numbered fewer than 1024 events a millisecond.
    base: u64,
    next_feeder: AtomicU64,
    /// True once it has been told to stop.
    closed: watch::Sender<bool>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    threads: HashMap<String, Thread>,
    order: Vec<String>,
    feeders: Vec<Arc<Feeder>>,
}

struct Thread {
    id: String,
    /// The feeder that last wrote to it, which its controls go to.
    feeder: Arc<Feeder>,
    /// The thread's own `Hello` from its feeder, if it sent one.
    declared: Map<String, Value>,
    parent: Option<Value>,
    history: History,
    watchers: Vec<mpsc::Sender<Arc<Value>>>,
    run_open: bool,
    /// The last run finished on interrupts: a run that starts now continues
    /// its turn.
    waiting: bool,
    interrupts: HashMap<String, Answer>,
    status: Option<String>,
    /// The prompts its feeder was given that it doesn't show yet. The history
    /// knows every other, so one leaves here as it shows.
    given: Vec<Given>,
}

struct Given {
    /// The run's user message, whose `id` names it.
    message: Value,
    feeder: u64,
    /// None until the feeder answers.
    answer: watch::Receiver<Option<Taken>>,
}

/// How a feeder answered a run: why not, if it didn't take it.
pub type Taken = Result<(), Unanswered>;

/// Why a control has no result.
#[derive(Clone, Debug)]
pub struct Unanswered(pub StatusCode, pub String);

/// What a run comes to once it is checked.
pub enum Run {
    /// Its prompt is in the thread already.
    Shown,
    /// Its prompt was given before, and this is or will be the feeder's answer.
    Again(watch::Receiver<Option<Taken>>),
    /// The feeder is to be asked, and its answer sent here.
    New(Arc<Feeder>, watch::Sender<Option<Taken>>),
}

/// Where one of a thread's interrupts stands. The first answer wins: one
/// being passed to the feeder already counts.
#[derive(Clone)]
enum Answer {
    Open,
    Passing(Value),
    Given(Value),
}

pub enum Refused {
    NoThread,
    /// The feeder takes no controls, or the thread no messages.
    NoInput,
    NoWithdraw,
    FeederExited(String),
    NoInterrupt(String),
    Answered(Value),
}

pub struct Watch {
    pub hello: Hello,
    pub events: Vec<Arc<Value>>,
    pub live: mpsc::Receiver<Arc<Value>>,
}

impl Server {
    pub fn new(options: Options) -> Server {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        Server { options, base: now * 1024, next_feeder: AtomicU64::new(1), closed: watch::channel(false).0, state: Mutex::default() }
    }

    pub fn next_feeder_id(&self) -> u64 {
        self.next_feeder.fetch_add(1, Ordering::Relaxed)
    }

    pub fn add_feeder(&self, feeder: Arc<Feeder>) {
        self.state.lock().unwrap().feeders.push(feeder);
    }

    pub fn feeders(&self) -> Vec<Arc<Feeder>> {
        self.state.lock().unwrap().feeders.clone()
    }

    /// One event from `feeder`, a JSON object naming its thread.
    pub fn feed(&self, feeder: &Arc<Feeder>, event: Map<String, Value>) -> Result<(), String> {
        let id = match event.get("threadId").and_then(Value::as_str) {
            Some(id) if !id.is_empty() => id.to_owned(),
            _ => return Err("an event names no thread".into()),
        };
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        let thread = state.threads.entry(id.clone()).or_insert_with(|| {
            state.order.push(id.clone());
            Thread {
                id,
                feeder: feeder.clone(),
                declared: Map::new(),
                parent: None,
                history: History::new(self.base, self.options.buffer),
                watchers: vec![],
                run_open: false,
                waiting: false,
                interrupts: HashMap::new(),
                status: None,
                given: vec![],
            }
        });
        thread.feeder = feeder.clone();
        if event.get("type").and_then(Value::as_str) == Some("Hello") {
            if let Some(parent) = event.get("parent") {
                thread.parent = Some(parent.clone());
            }
            feeder.declare(&thread.id, event.get("parent"));
            thread.declared = event;
            return Ok(());
        }
        let turn = thread.track(&event);
        thread.publish(Value::Object(event), turn);
        Ok(())
    }

    /// `feeder` has exited: a thread it was running ends with an error, and
    /// one it left waiting on an interrupt ends too, so none stops silently.
    pub fn feeder_exited(&self, feeder: &Arc<Feeder>, why: &str) {
        let mut state = self.state.lock().unwrap();
        for thread in state.threads.values_mut() {
            thread.given.retain(|given| given.feeder != feeder.id);
        }
        for thread in state.threads.values_mut().filter(|t| Arc::ptr_eq(&t.feeder, feeder)) {
            if thread.run_open || thread.waiting {
                thread.write(
                    "RunError",
                    [("message", Value::from(format!("the feeder exited: {why}"))), ("code", Value::from("feeder_exited"))],
                );
            }
            for answer in thread.interrupts.values_mut() {
                if matches!(answer, Answer::Open | Answer::Passing(_)) {
                    *answer = Answer::Given(json!({"status": "cancelled"}));
                }
            }
            if thread.status.as_deref().is_some_and(|status| status != STATUS_IDLE) {
                let fields =
                    [("key", Value::from(STATUS)), ("mediaType", Value::from("application/json")), ("snapshot", Value::from(STATUS_IDLE))];
                thread.write("StateSnapshot", fields);
            }
        }
    }

    /// Ends every watch stream and every wait for a feeder's exit, which never
    /// end by themselves, so that a graceful shutdown can finish.
    pub fn close(&self) {
        self.closed.send_replace(true);
        for thread in self.state.lock().unwrap().threads.values_mut() {
            thread.watchers.clear();
        }
    }

    /// Returns once it has been told to stop.
    pub async fn until_closed(&self) {
        let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
    }

    pub fn threads(&self) -> Vec<Value> {
        let state = self.state.lock().unwrap();
        let listed = state.order.iter().filter_map(|id| state.threads.get(id).map(|thread| (id, thread)));
        let listed = listed.map(|(id, thread)| {
            let mut entry = json!({"threadId": id});
            for key in ["title", "cwd"] {
                if let Some(value) = thread.declared.get(key) {
                    entry[key] = value.clone();
                }
            }
            if let Some(parent) = &thread.parent {
                entry["parent"] = parent.clone();
            }
            entry
        });
        listed.collect()
    }

    pub fn watch(&self, id: &str, after: Option<u64>) -> Option<Watch> {
        let mut state = self.state.lock().unwrap();
        let thread = state.threads.get_mut(id)?;
        let start = thread.history.start(after, self.options.page_bytes);
        let (sender, live) = mpsc::channel(WATCH_QUEUE);
        thread.watchers.push(sender);
        Some(Watch { hello: thread.hello(start.snapshot), events: start.events, live })
    }

    pub fn page(&self, id: &str, before: Option<u64>, limit: u32) -> Option<Page> {
        Some(self.state.lock().unwrap().threads.get(id)?.history.page(before, limit))
    }

    /// The feeder that takes `id`'s controls.
    pub fn controller(&self, id: &str) -> Result<Arc<Feeder>, Refused> {
        let state = self.state.lock().unwrap();
        let thread = state.threads.get(id).ok_or(Refused::NoThread)?;
        thread.controller()
    }

    /// The feeder that takes `id`'s controls, if the thread declares `withdraw`.
    pub fn withdrawer(&self, id: &str) -> Result<Arc<Feeder>, Refused> {
        let state = self.state.lock().unwrap();
        let thread = state.threads.get(id).ok_or(Refused::NoThread)?;
        let feeder = thread.controller()?;
        match thread.declared_capabilities().get("withdraw").and_then(Value::as_bool) {
            Some(true) => Ok(feeder),
            _ => Err(Refused::NoWithdraw),
        }
    }

    /// Checks a run's `message` and `resume` answers against the thread, and
    /// holds both as given until [`Server::settle`] says how the feeder took
    /// them. A message the thread was given before is not given again: its run
    /// comes to what the first one does.
    pub fn begin_run(&self, id: &str, message: Option<&Value>, resume: &[Value]) -> Result<Run, Refused> {
        let mut state = self.state.lock().unwrap();
        let thread = state.threads.get_mut(id).ok_or(Refused::NoThread)?;
        if let Some(name) = message.and_then(message_id) {
            if let Some(given) = thread.given.iter().find(|given| message_id(&given.message) == Some(name)) {
                return Ok(Run::Again(given.answer.clone()));
            }
            if thread.history.shows_prompt(name) {
                return Ok(Run::Shown);
            }
        }
        let feeder = thread.controller()?;
        // One its feeder has yet to declare may have this message in the history still being told.
        if message.is_some() && !(feeder.has_declared(id) && thread.capability("input").as_bool().unwrap_or(false)) {
            return Err(Refused::NoInput);
        }
        for entry in resume {
            let interrupt = interrupt_id(entry);
            match thread.interrupts.get(interrupt) {
                None => return Err(Refused::NoInterrupt(interrupt.to_owned())),
                Some(Answer::Passing(by) | Answer::Given(by)) => return Err(Refused::Answered(by.clone())),
                Some(Answer::Open) => {}
            }
        }
        for entry in resume {
            thread.interrupts.insert(interrupt_id(entry).to_owned(), Answer::Passing(entry.clone()));
        }
        let (answered, answer) = watch::channel(None);
        if let Some(message) = message.filter(|message| message_id(message).is_some()) {
            thread.given.push(Given { message: message.clone(), feeder: feeder.id, answer });
        }
        Ok(Run::New(feeder, answered))
    }

    /// The feeder answered the run of `message` and `resume`, or can't any more.
    pub fn settle(&self, id: &str, message: Option<&Value>, resume: &[Value], taken: bool) {
        let mut state = self.state.lock().unwrap();
        let Some(thread) = state.threads.get_mut(id) else { return };
        for entry in resume {
            if let Some(answer @ Answer::Passing(_)) = thread.interrupts.get_mut(interrupt_id(entry)) {
                *answer = if taken { Answer::Given(entry.clone()) } else { Answer::Open };
            }
        }
        if let Some(message) = message.and_then(message_id).filter(|_| !taken) {
            thread.forget_given(message);
        }
    }

    /// The prompt `message` was taken back from its feeder's queue.
    pub fn withdrawn(&self, id: &str, message: &str) {
        if let Some(thread) = self.state.lock().unwrap().threads.get_mut(id) {
            thread.forget_given(message);
        }
    }

    /// The prompts `id`'s feeder was given that the thread doesn't show yet.
    pub fn given(&self, id: &str) -> Option<Vec<Value>> {
        let state = self.state.lock().unwrap();
        let given = state.threads.get(id)?.given.iter();
        Some(given.map(|given| json!({"id": given.message["id"], "content": given.message["content"]})).collect())
    }
}

impl Thread {
    /// An event of the server's own on the thread.
    fn write<const N: usize>(&mut self, kind: &str, fields: [(&str, Value); N]) {
        let mut event = Map::from_iter([("type".to_owned(), Value::from(kind)), ("threadId".to_owned(), Value::from(self.id.as_str()))]);
        event.extend(fields.map(|(key, value)| (key.to_owned(), value)));
        self.track(&event);
        self.publish(Value::Object(event), false);
    }

    fn forget_given(&mut self, message: &str) {
        self.given.retain(|given| message_id(&given.message) != Some(message));
    }

    /// Follows the thread's runs, prompts and interrupts; whether `event` starts a turn.
    fn track(&mut self, event: &Map<String, Value>) -> bool {
        if let Some(prompt) = prompt_id(event) {
            self.forget_given(prompt);
        }
        match event.get("type").and_then(Value::as_str).unwrap_or_default() {
            "RunStarted" => {
                let resume = event.get("input").and_then(|input| input.get("resume")).and_then(Value::as_array);
                for entry in resume.into_iter().flatten() {
                    self.interrupts.insert(interrupt_id(entry).to_owned(), Answer::Given(entry.clone()));
                }
                let turn = !self.waiting && resume.is_none_or(Vec::is_empty);
                if self.parent.is_none() {
                    self.parent = event.get("parent").cloned();
                }
                self.run_open = true;
                self.waiting = false;
                turn
            }
            "RunFinished" => {
                let outcome = event.get("outcome");
                self.waiting = outcome.and_then(|o| o.get("type")).and_then(Value::as_str) == Some("interrupt");
                let interrupts = outcome.and_then(|o| o.get("interrupts")).and_then(Value::as_array);
                for interrupt in interrupts.into_iter().flatten() {
                    if let Some(id) = interrupt.get("id").and_then(Value::as_str) {
                        self.interrupts.entry(id.to_owned()).or_insert(Answer::Open);
                    }
                }
                self.run_open = false;
                false
            }
            "RunError" => {
                self.run_open = false;
                self.waiting = false;
                false
            }
            "StateSnapshot" => {
                if event.get("key").and_then(Value::as_str) == Some(STATUS) {
                    self.status = event.get("snapshot").and_then(Value::as_str).map(str::to_owned);
                    // An idle feeder holds nothing: a prompt it took and never showed was
                    // dropped, as by a stop. One it has yet to answer may still come.
                    if self.status.as_deref() == Some(STATUS_IDLE) {
                        self.given.retain(|given| given.answer.borrow().is_none());
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// Keeps `event` and sends it to every watcher; one too far behind loses
    /// its stream.
    fn publish(&mut self, event: Value, turn: bool) {
        let event = self.history.push(event, turn);
        self.watchers.retain(|watcher| watcher.try_send(event.clone()).is_ok());
    }

    fn controller(&self) -> Result<Arc<Feeder>, Refused> {
        match self.feeder.capabilities() {
            Err(why) => Err(Refused::FeederExited(why)),
            Ok(capabilities) if capabilities.get("input").and_then(Value::as_bool) == Some(true) => Ok(self.feeder.clone()),
            Ok(_) => Err(Refused::NoInput),
        }
    }

    /// The thread's own declaration of `key`, else its feeder's.
    fn capability(&self, key: &str) -> Value {
        let own = self.declared.get("capabilities").and_then(|c| c.get(key));
        let feeder = || self.feeder.capabilities().ok().and_then(|c| c.get(key).cloned());
        own.cloned().or_else(feeder).unwrap_or(Value::Null)
    }

    /// The thread's own declaration replaces its feeder's whole, as a
    /// watcher's `Hello` shows it.
    fn declared_capabilities(&self) -> Value {
        match self.declared.get("capabilities") {
            Some(own) => own.clone(),
            None => self.feeder.capabilities().unwrap_or_else(|_| json!({})),
        }
    }

    /// What a watcher may do now: nothing that needs the feeder once it has
    /// exited, or if it takes no controls. A root that searches is searched
    /// through this server.
    fn hello(&self, snapshot: Option<Snapshot>) -> Hello {
        let id = self.id.as_str();
        let exited = self.feeder.capabilities().is_err();
        let controlled = self.controller().is_ok();
        let mut capabilities = self.declared_capabilities();
        if exited {
            capabilities["input"] = Value::Bool(false);
            capabilities["modes"] = json!([]);
            capabilities["withdraw"] = Value::Bool(false);
        }
        if let Some(roots) = capabilities.get_mut("roots").and_then(Value::as_array_mut) {
            for root in roots.iter_mut().filter_map(Value::as_object_mut) {
                match root.remove("search") {
                    Some(Value::Bool(true)) if controlled => {
                        root.insert("search".into(), Value::from(format!("/threads/{}/files", encode_segment(id))));
                    }
                    _ => {}
                }
            }
        }
        Hello { contract: CONTRACT, thread_id: id.to_owned(), capabilities: from_value(capabilities).ok(), snapshot }
    }
}

fn message_id(message: &Value) -> Option<&str> {
    message.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn interrupt_id(entry: &Value) -> &str {
    entry.get("interruptId").and_then(Value::as_str).unwrap_or_default()
}

/// As JavaScript's `encodeURIComponent`, which the prototype feeders wrote
/// their routes with.
pub fn encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}
