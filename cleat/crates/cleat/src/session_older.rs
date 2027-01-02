//! The older processes of this daemon, seen from the newest one (#439).
//!
//! An update starts a new process, which publishes itself at the daemon's one
//! address and then takes over from the processes before it. Until a session
//! has moved, or if it never does, the newest process answers for it:
//!
//! - a request for a session on the move waits for the move to end;
//! - a request for a session that stayed is relayed to the process that has it.
//!
//! Each older process is followed over a packet connection, so what it hosts
//! and when it exits arrive as events. Everything that can block runs on a
//! thread; the servicing loop only drains the event channel.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use cleat_client::{
    handshake::{self, Connected, HandshakeError},
    speech::Speaker,
    wire::{Received, Wire},
};
use cleat_protocol::{
    codec,
    compact::Stamped,
    limit::Rights,
    message::{ClientMessage, DaemonMessage},
    packet::{
        ActivityEvent, ActivitySnapshot, ChannelExit, CloseChannel, ControlError, DirectoryDelta, DirectoryEntry, ObservationEvent,
        OpenAttachment, PacketFrame, PacketSubscribeRequest, SizeVote, CHANNEL_CONTROL, MSG_CONTROL_ACTIVITY_EVENT,
        MSG_CONTROL_ACTIVITY_SNAPSHOT, MSG_CONTROL_DIRECTORY_DELTA, MSG_CONTROL_DIRECTORY_SNAPSHOT, MSG_CONTROL_ERROR, MSG_CONTROL_EXIT,
        MSG_CONTROL_HELLO, MSG_CONTROL_OBSERVATION, MSG_CONTROL_REDIRECT,
    },
    protocol::{InspectResult, TransferResult},
};
use http::{Method, StatusCode};

use super::{session_line::Incoming, PacketClient, PendingHttpRequest, WaitingOpen};
use crate::{
    http_uds::{self, StayedSession, UpdateReport, TRIES},
    numbered_layout::{self, NumberedProcess},
    platform::ipc::{set_stream_write_timeout, shutdown_stream, try_connect_session_stream, PeerProcess, SessionStream},
    runtime::RuntimeLayout,
};

/// Sessions on the move at once.
const CONCURRENT_MOVES: usize = 16;
const MOVE_TIMEOUT_MS: u64 = 10_000;

/// How long an update command waits for the moves. It is then told which
/// sessions have not moved, and they go on moving. Longer than all tries of a
/// session take, so that a stall in one round of moves ends within it.
pub(crate) const UPDATE_LIMIT: Duration = Duration::from_secs(60);
/// A process of the previous release tells its viewers and callers where a
/// session went. It gets this long to do so after its last session left.
const NUMBERED_PROCESS_LINGER: Duration = Duration::from_secs(10);

/// Where a session this process does not host is.
pub(super) enum Place {
    /// On its way here, or an older process has not said yet what it hosts.
    Moving,
    /// It stayed with this older process.
    Older(u64),
    Nowhere,
}

struct Process {
    id: u64,
    socket: PathBuf,
    numbered: Option<NumberedProcess>,
    /// As the system reports it for the connection, never as read from a file.
    pid: Option<i32>,
    /// What it hosts; `None` until it has said so.
    entries: Option<HashMap<String, DirectoryEntry>>,
    /// Why it cannot be followed. It is then left alone.
    unfollowed: Option<String>,
    retire_at: Option<Instant>,
    retired: bool,
}

impl Process {
    fn follow(id: u64, socket: PathBuf, numbered: Option<NumberedProcess>, tx: &Sender<Event>) -> Self {
        follow(id, socket.clone(), numbered.is_some(), tx.clone());
        Self { id, socket, pid: None, numbered, entries: None, unfollowed: None, retire_at: None, retired: false }
    }
}

pub(super) enum Event {
    Listed {
        process: u64,
        pid: Option<i32>,
        sessions: Vec<DirectoryEntry>,
    },
    Changed {
        process: u64,
        delta: DirectoryDelta,
    },
    Unfollowed {
        process: u64,
        /// `None` when it would not say.
        sessions: Option<Vec<DirectoryEntry>>,
        reason: String,
    },
    /// Sessions an older process had lent to other programs. A byte written to
    /// `accepted` makes them this process's.
    #[cfg(unix)]
    Held {
        records: Vec<super::transfer_host::HeldSession>,
        accepted: SessionStream,
    },
    Exited {
        process: u64,
    },
    Moved {
        id: String,
        result: Result<TransferResult, NotMoved>,
    },
    /// The older process no longer has the session: look again.
    Again(PendingHttpRequest),
}

/// Why a process did not hand over a session.
pub(super) enum NotMoved {
    /// It is still handing it to a process that has died since. Its directory
    /// says when that has ended, and how.
    Busy,
    /// It no longer has it: the session ended, or went to such a process.
    Left(Option<String>),
    /// The connection was cut, or the time ran out, so it kept the session. That
    /// says nothing against the session, which is asked for again.
    Failed(String),
    Refused(String),
}

#[derive(Default)]
struct Pass {
    queue: VecDeque<(u64, String)>,
    enqueued: bool,
    drop_incompatible: bool,
    report: UpdateReport,
}

pub(super) struct OlderProcesses {
    processes: Vec<Process>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    pass: Option<Pass>,
    moving: HashMap<String, u64>,
    /// Of those, the ones to ask for again when their process reports a change,
    /// and the ones it reported a change of since it was last asked.
    busy: HashSet<String>,
    changed: HashSet<String>,
    /// And those whose move has failed, how often and how the last time.
    failed: HashMap<String, (u32, String)>,
    /// The outcome of the last pass, until an update command has read it.
    unread: Option<UpdateReport>,
    /// Update commands, each with when it is to be answered at the latest.
    waiting: Vec<(SessionStream, Instant)>,
    parked: Vec<PendingHttpRequest>,
    warnings: Vec<String>,
    next_process: u64,
}

/// What the servicing loop has to do after [`OlderProcesses::service`].
#[derive(Default)]
pub(super) struct Changes {
    pub did_work: bool,
    pub upserted: Vec<DirectoryEntry>,
    pub removed: Vec<String>,
    pub requests: Vec<PendingHttpRequest>,
    #[cfg(unix)]
    pub held: Vec<(Vec<super::transfer_host::HeldSession>, SessionStream)>,
}

impl OlderProcesses {
    /// Take over from every process that serves this daemon beside `own`.
    pub(super) fn take_over(layout: &RuntimeLayout, own: u32, warnings: Vec<String>) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut processes = Vec::new();
        for pid in layout.process_ids().into_iter().filter(|pid| *pid != own) {
            let socket = layout.process_socket_path(pid);
            if try_connect_session_stream(&socket).is_ok() {
                processes.push((socket, None));
            } else {
                let _ = std::fs::remove_file(socket);
            }
        }
        processes.extend(numbered_layout::live(layout).into_iter().map(|process| (process.socket(), Some(process))));
        let processes: Vec<_> =
            processes.into_iter().zip(1..).map(|((socket, numbered), id)| Process::follow(id, socket, numbered, &tx)).collect();
        let pass = (!processes.is_empty()).then(Pass::default);
        let next_process = processes.len() as u64 + 1;
        let (moving, waiting, parked) = (HashMap::new(), Vec::new(), Vec::new());
        let (busy, changed, failed) = (HashSet::new(), HashSet::new(), HashMap::new());
        Self { processes, tx, rx, pass, moving, busy, changed, failed, unread: None, waiting, parked, warnings, next_process }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.processes.is_empty() && self.moving.is_empty() && self.waiting.is_empty()
    }

    /// A newer process has taken over from this one, and from those before it.
    pub(super) fn stand_down(&mut self) {
        self.processes.clear();
        if let Some(pass) = self.pass.take() {
            self.unread = Some(pass.report);
        }
        self.answer_updates();
    }

    /// Whether some older process has yet to say what it hosts.
    pub(super) fn unlisted(&self) -> bool {
        self.processes.iter().any(|process| process.entries.is_none())
    }

    pub(super) fn place(&self, id: &str) -> Place {
        if self.unlisted() || self.is_moving(id) {
            return Place::Moving;
        }
        self.processes
            .iter()
            .find(|process| process.entries.as_ref().is_some_and(|entries| entries.contains_key(id)))
            .map_or(Place::Nowhere, |process| Place::Older(process.id))
    }

    fn is_moving(&self, id: &str) -> bool {
        self.moving.contains_key(id) || self.pass.as_ref().is_some_and(|pass| pass.queue.iter().any(|(_, queued)| queued == id))
    }

    /// Ids whose directory is in place because the session is on its way.
    #[cfg(unix)]
    pub(super) fn expected(&self) -> HashSet<String> {
        self.moving.keys().cloned().collect()
    }

    /// Ids a process of the previous release has lent to another program.
    #[cfg(unix)]
    pub(super) fn lent(&self) -> HashSet<String> {
        self.processes
            .iter()
            .filter(|process| process.numbered.is_some())
            .flat_map(|process| process.entries.iter().flatten())
            .filter(|(_, entry)| entry.state == "hosted-elsewhere")
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = &DirectoryEntry> {
        self.processes.iter().flat_map(|process| process.entries.iter().flat_map(HashMap::values))
    }

    /// The tags of a session that an older process has.
    pub(super) fn tags(&self, id: &str) -> Option<&[String]> {
        self.entries().find(|entry| entry.session_id == id).map(|entry| &*entry.tags)
    }

    /// Hold a request back until something here changes.
    pub(super) fn park(&mut self, request: PendingHttpRequest) {
        self.parked.push(request);
    }

    /// Answer `stream` with the outcome of moving what is still elsewhere.
    pub(super) fn update(&mut self, layout: &RuntimeLayout, stream: SessionStream, drop_incompatible: bool) {
        self.waiting.push((stream, Instant::now() + UPDATE_LIMIT));
        // A host that went back to the previous release has started numbered
        // processes beside this one. They join when it comes forward again.
        let started = numbered_layout::live(layout);
        let started = started.into_iter().filter(|found| !self.processes.iter().any(|known| known.socket == found.socket()));
        for (numbered, id) in started.collect::<Vec<_>>().into_iter().zip(self.next_process..) {
            self.next_process = id + 1;
            self.processes.push(Process::follow(id, numbered.socket(), Some(numbered), &self.tx));
            // What the last pass found is no longer all there is to move.
            if self.pass.is_none() {
                self.pass = Some(Pass { drop_incompatible, report: self.unread.take().unwrap_or_default(), ..Default::default() });
            } else if let Some(pass) = &mut self.pass {
                pass.enqueued = false;
            }
        }
        if self.pass.is_some() {
            return;
        }
        let retry = drop_incompatible && self.unread.as_ref().is_some_and(|report| !report.stayed.is_empty());
        if self.unread.is_none() || retry {
            let report = self.unread.take().map(|report| UpdateReport { stayed: Vec::new(), ..report }).unwrap_or_default();
            self.pass = Some(Pass { drop_incompatible, report, ..Default::default() });
        }
        self.answer_updates();
    }

    fn answer_updates(&mut self) {
        if self.pass.is_some() || self.waiting.is_empty() {
            return;
        }
        let report = self.unread.take().unwrap_or_default();
        for (mut stream, _) in self.waiting.drain(..) {
            let _ = http_uds::write_json(&mut stream, StatusCode::OK, &report);
        }
    }

    /// Tell the update commands that have waited long enough what has not moved.
    /// The moves go on, and the next command reports how they ended.
    fn answer_late_updates(&mut self, layout: &RuntimeLayout, now: Instant) {
        let Some(pass) = self.pass.as_mut().filter(|_| self.waiting.iter().any(|(_, at)| now >= *at)) else { return };
        let limit = UPDATE_LIMIT.as_secs();
        let late = self.waiting.extract_if(.., |(_, at)| now >= *at).map(|(stream, _)| stream);
        if let Some(process) = self.processes.iter().find(|process| process.entries.is_none()) {
            let message = format!(
                "the older process at {} has not said within {limit} seconds which sessions it has; they stay with it, and move when it answers",
                process.socket.display()
            );
            for mut stream in late {
                let _ = http_uds::write_error(&mut stream, StatusCode::GATEWAY_TIMEOUT, &message);
            }
            return;
        }
        let mut report = UpdateReport { moved: std::mem::take(&mut pass.report.moved), ..Default::default() };
        name_moved(&mut report.moved, layout);
        let mut ids: Vec<_> = self.moving.keys().chain(pass.queue.iter().map(|(_, id)| id)).collect();
        ids.sort();
        report.stayed.extend_from_slice(&pass.report.stayed);
        report.stayed.extend(ids.into_iter().map(|id| {
            let last = self.failed.get(id).map(|(tries, reason)| format!("; try {tries} failed: {reason}")).unwrap_or_default();
            StayedSession {
                session_id: id.clone(),
                reason: format!("has not moved within {limit} seconds, and is still being moved{last}"),
            }
        }));
        for mut stream in late {
            let _ = http_uds::write_json(&mut stream, StatusCode::OK, &report);
        }
    }

    pub(super) fn service(&mut self, layout: &RuntimeLayout, is_local: impl Fn(&str) -> bool) -> Changes {
        let mut changes = Changes::default();
        while let Ok(event) = self.rx.try_recv() {
            changes.did_work = true;
            self.apply(layout, &is_local, event, &mut changes);
        }
        self.advance(layout, &mut changes);
        self.answer_late_updates(layout, Instant::now());
        self.retire();
        // Without processes there is nothing left to wait for.
        if changes.did_work || self.is_empty() {
            changes.requests.append(&mut self.parked);
        }
        changes
    }

    fn apply(&mut self, layout: &RuntimeLayout, is_local: &impl Fn(&str) -> bool, event: Event, changes: &mut Changes) {
        match event {
            Event::Listed { process, pid, sessions } => {
                let Some(process) = self.processes.iter_mut().find(|known| known.id == process) else { return };
                process.pid = pid;
                let mut entries = HashMap::new();
                for entry in sessions {
                    if let Some(numbered) = &process.numbered {
                        if let Err(err) = numbered_layout::link_session(layout, numbered, &entry.session_id) {
                            eprintln!("cleat: {err}");
                        }
                    }
                    if !is_local(&entry.session_id) {
                        changes.upserted.push(entry.clone());
                    }
                    entries.insert(entry.session_id.clone(), entry);
                }
                if let Some(numbered) = &process.numbered {
                    numbered_layout::link_recordings(layout, numbered, |id| entries.contains_key(id) || self.moving.contains_key(id));
                }
                let gone = process.entries.take().into_iter().flatten().map(|(id, _)| id).filter(|id| !entries.contains_key(id));
                changes.removed.extend(gone.filter(|id| !is_local(id)));
                process.entries = Some(entries);
            }
            Event::Changed { process, delta } => {
                for id in delta.upserted.iter().map(|entry| &entry.session_id).chain(&delta.removed_session_ids) {
                    if self.moving.contains_key(id) && !self.busy.remove(id) {
                        self.changed.insert(id.clone());
                    } else if self.moving.contains_key(id) {
                        self.request_move(layout, id.clone());
                    }
                }
                let Some(process) = self.processes.iter_mut().find(|known| known.id == process) else { return };
                let Some(entries) = process.entries.as_mut() else { return };
                for entry in delta.upserted {
                    // Its own record of a session that is already here.
                    if is_local(&entry.session_id) {
                        continue;
                    }
                    changes.upserted.push(entry.clone());
                    entries.insert(entry.session_id.clone(), entry);
                }
                for id in delta.removed_session_ids {
                    // A session on the move leaves its process before it
                    // arrives here. The move's own outcome removes the entry.
                    if self.moving.contains_key(&id) || entries.remove(&id).is_none() {
                        continue;
                    }
                    if !is_local(&id) {
                        changes.removed.push(id.clone());
                        if !layout.session_dir(&id).is_dir() {
                            numbered_layout::unlink_session(layout, &id);
                        }
                    }
                }
            }
            Event::Unfollowed { process, sessions, reason } => {
                self.ask_again_of(layout, process);
                if let Some(process) = self.processes.iter_mut().find(|known| known.id == process) {
                    eprintln!("cleat: cannot follow an older process at {}: {reason}", process.socket.display());
                    process.unfollowed = Some(reason);
                    match sessions {
                        Some(sessions) => {
                            changes.upserted.extend(sessions.iter().filter(|entry| !is_local(&entry.session_id)).cloned());
                            process.entries = Some(sessions.into_iter().map(|entry| (entry.session_id.clone(), entry)).collect());
                        }
                        None => drop(process.entries.get_or_insert_default()),
                    }
                }
            }
            #[cfg(unix)]
            Event::Held { records, accepted } => changes.held.push((records, accepted)),
            Event::Exited { process } => {
                let Some(index) = self.processes.iter().position(|known| known.id == process) else { return };
                let process = self.processes.remove(index);
                self.ask_again_of(layout, process.id);
                let ids = process.entries.into_iter().flatten().map(|(id, _)| id);
                changes.removed.extend(ids.filter(|id| !is_local(id)));
                let _ = std::fs::remove_file(&process.socket);
                if process.numbered.is_some() {
                    self.warnings = numbered_layout::absorb_dead(layout);
                }
            }
            Event::Moved { id, result: Err(NotMoved::Busy) } => {
                let followed = |process: &&Process| process.unfollowed.is_none() && Some(&process.id) == self.moving.get(&id);
                if self.changed.remove(&id) {
                    self.request_move(layout, id);
                } else if self.processes.iter().any(|process| followed(&process)) {
                    self.busy.insert(id);
                } else {
                    let reason = "its process is handing it over already, and cannot be followed";
                    let _ = self.tx.send(Event::Moved { id, result: Err(NotMoved::Refused(reason.into())) });
                }
            }
            Event::Moved { id, result: Err(NotMoved::Failed(reason)) } => {
                let tries = self.failed.get(&id).map_or(0, |(tries, _)| *tries) + 1;
                self.failed.insert(id.clone(), (tries, reason.clone()));
                if tries < TRIES {
                    eprintln!("cleat: the move of session {id} failed, and is tried again: {reason}");
                    self.request_move(layout, id);
                } else {
                    let reason = format!("{reason} (tried {tries} times)");
                    let _ = self.tx.send(Event::Moved { id, result: Err(NotMoved::Refused(reason)) });
                }
            }
            Event::Moved { id, result } => {
                self.changed.remove(&id);
                self.failed.remove(&id);
                let source = self.moving.remove(&id);
                let process = self.processes.iter_mut().find(|process| Some(process.id) == source);
                let pass = self.pass.as_mut();
                match result {
                    Ok(moved) => {
                        if let Some(entries) = process.and_then(|process| process.entries.as_mut()) {
                            entries.remove(&id);
                        }
                        if !is_local(&id) {
                            changes.removed.push(id);
                        }
                        if let Some(pass) = pass {
                            pass.report.moved.push(moved);
                        }
                    }
                    Err(NotMoved::Busy | NotMoved::Failed(_)) => unreachable!("handled above"),
                    Err(NotMoved::Left(whereto)) => {
                        if let Some(entries) = process.and_then(|process| process.entries.as_mut()) {
                            entries.remove(&id);
                        }
                        if let (Some(whereto), Some(pass)) = (whereto, pass) {
                            pass.report.warnings.push(format!("{whereto}, which is gone; its recording is kept"));
                        }
                        if !is_local(&id) {
                            changes.removed.push(id);
                        }
                    }
                    Err(NotMoved::Refused(reason)) => {
                        eprintln!("cleat: session {id} stays with its process: {reason}");
                        if let Some(process) = process {
                            if let Some(numbered) = &process.numbered {
                                if let Err(err) = numbered_layout::link_session(layout, numbered, &id) {
                                    eprintln!("cleat: {err}");
                                }
                            }
                        }
                        if let Some(pass) = pass {
                            pass.report.stayed.push(StayedSession { session_id: id, reason });
                        }
                    }
                }
            }
            Event::Again(request) => changes.requests.push(request),
        }
    }

    /// Start what the current pass can start, and end it when nothing is left.
    fn advance(&mut self, layout: &RuntimeLayout, changes: &mut Changes) {
        if self.unlisted() {
            return;
        }
        let Some(pass) = self.pass.as_mut() else { return };
        if !pass.enqueued {
            pass.enqueued = true;
            changes.did_work = true;
            for process in &self.processes {
                let mut ids: Vec<_> = process.entries.iter().flatten().filter(|(_, entry)| entry.state == "running").collect();
                ids.sort_by_key(|(id, _)| *id);
                pass.queue.extend(ids.into_iter().map(|(id, _)| (process.id, id.clone())));
            }
        }
        let mut starting = Vec::new();
        while self.moving.len() + starting.len() < CONCURRENT_MOVES {
            let Some((process, id)) = pass.queue.pop_front() else { break };
            changes.did_work = true;
            starting.push((id, process));
        }
        for (id, process) in starting.drain(..) {
            self.moving.insert(id.clone(), process);
            self.request_move(layout, id);
        }
        let Some(pass) = self.pass.as_ref() else { return };
        if pass.queue.is_empty() && self.moving.is_empty() {
            let Some(mut pass) = self.pass.take() else { return };
            changes.did_work = true;
            name_moved(&mut pass.report.moved, layout);
            for process in &self.processes {
                if let Some(reason) = &process.unfollowed {
                    pass.report.warnings.push(format!("an older process at {} was left alone: {reason}", process.socket.display()));
                }
            }
            pass.report.warnings.append(&mut self.warnings);
            self.unread = Some(pass.report);
            self.answer_updates();
        }
    }

    /// Ask the process that has `id`, which is in `moving`, to hand it over.
    fn request_move(&mut self, layout: &RuntimeLayout, id: String) {
        self.changed.remove(&id);
        let process = self.moving.get(&id).and_then(|source| self.processes.iter().find(|known| known.id == *source));
        let Some(process) = process else {
            let _ = self.tx.send(Event::Moved { id, result: Err(NotMoved::Left(None)) });
            return;
        };
        let daemon = match &process.numbered {
            None => Ok(layout.daemon_name().to_string()),
            Some(_) => {
                // Its process moves the directory to exactly this path.
                numbered_layout::unlink_session(layout, &id);
                numbered_layout::transfer_name(layout)
            }
        };
        let request = daemon.map(|daemon| http_uds::SessionTransferRequest {
            runtime_root: layout.root().to_string_lossy().into_owned(),
            daemon,
            drop_incompatible: self.pass.as_ref().is_some_and(|pass| pass.drop_incompatible),
            timeout_ms: MOVE_TIMEOUT_MS,
        });
        let (socket, tx, session) = (process.socket.clone(), self.tx.clone(), id.clone());
        let spawned = thread::Builder::new().name(format!("cleat-move:{id}")).spawn(move || {
            let result = request.map_err(NotMoved::Refused).and_then(|request| request_move(&socket, &session, &request));
            let _ = tx.send(Event::Moved { id: session, result });
        });
        if let Err(err) = spawned {
            let _ = self.tx.send(Event::Moved { id, result: Err(NotMoved::Refused(format!("start the move: {err}"))) });
        }
    }

    /// No more changes will be reported by `process`.
    fn ask_again_of(&mut self, layout: &RuntimeLayout, process: u64) {
        let ids: Vec<_> = self.busy.iter().filter(|id| self.moving.get(*id) == Some(&process)).cloned().collect();
        for id in ids {
            self.busy.remove(&id);
            self.request_move(layout, id);
        }
    }

    /// End a process of the previous release once nothing is left in it. It
    /// would stay for as long as any program it started runs, only to pass on
    /// an exit status that this process reads for itself.
    fn retire(&mut self) {
        if self.pass.is_some() {
            return;
        }
        for process in self.processes.iter_mut().filter(|process| process.numbered.is_some() && process.unfollowed.is_none()) {
            if process.entries.as_ref().is_none_or(|entries| !entries.is_empty()) {
                process.retire_at = None;
                continue;
            }
            let at = *process.retire_at.get_or_insert_with(|| Instant::now() + NUMBERED_PROCESS_LINGER);
            if Instant::now() >= at && !process.retired {
                process.retired = true;
                if let Some(pid) = process.pid.filter(|pid| *pid > 1) {
                    crate::platform::process::terminate_process(pid);
                }
            }
        }
    }

    fn socket(&self, process: u64) -> Option<PathBuf> {
        self.processes.iter().find(|known| known.id == process).map(|process| process.socket.clone())
    }

    /// Pass a request on to the process that has the session.
    pub(super) fn relay(&mut self, process: u64, request: PendingHttpRequest) {
        let Some(socket) = self.socket(process) else {
            self.parked.push(request);
            return;
        };
        let tx = self.tx.clone();
        let _ = thread::Builder::new().name("cleat-relay".into()).spawn(move || relay_request(process, &socket, request, &tx));
    }

    /// Ask every older process for its sessions, then handle `request` again.
    /// A list that lacks some would say that they are gone, so one process that
    /// runs and does not answer fails the request.
    pub(super) fn list(&mut self, mut request: PendingHttpRequest) {
        let processes: Vec<_> = self.processes.iter().map(|process| (process.id, process.socket.clone())).collect();
        let tx = self.tx.clone();
        let _ = thread::Builder::new().name("cleat-list".into()).spawn(move || {
            let mut sessions = Vec::new();
            for (process, socket) in processes {
                match list_sessions(&socket) {
                    Ok(listed) => sessions.extend(listed),
                    Err(_) if running(&socket).is_none() => {
                        let _ = tx.send(Event::Exited { process });
                    }
                    Err(err) => {
                        let _ = http_uds::write_error(&mut request.stream, StatusCode::BAD_GATEWAY, &err);
                        return;
                    }
                }
            }
            request.older_sessions = Some(sessions);
            let _ = tx.send(Event::Again(request));
        });
    }

    /// Whether a list that lacks these ids was taken while they were between
    /// two processes.
    pub(super) fn missed_in(&self, listed: &HashSet<&str>) -> bool {
        self.moving.keys().any(|id| !listed.contains(id.as_str()))
    }
}

/// As an update command reports them: in order, at the address they are reached.
fn name_moved(moved: &mut [TransferResult], layout: &RuntimeLayout) {
    moved.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    for moved in moved {
        moved.address = format!("daemon:{}", layout.daemon_name());
    }
}

/// Ask a process something that may be asked twice. One that was held up may
/// have cut the connection: it is asked again for as long as it runs.
fn persist<T>(socket: &Path, mut ask: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    for _ in 1..TRIES {
        match ask() {
            Err(_) if running(socket).is_some() => {}
            answer => return answer,
        }
    }
    ask()
}

/// One request to another process of this daemon.
fn exchange(socket: &Path, method: Method, path: &str, body: &[u8]) -> Result<http_uds::HttpResponse, String> {
    exchange_with(socket, |stream| http_uds::write_request(stream, method, path, body))
}

fn exchange_with(socket: &Path, write: impl FnOnce(&mut SessionStream) -> std::io::Result<()>) -> Result<http_uds::HttpResponse, String> {
    let failed = |err: std::io::Error| format!("ask the older process: {err}");
    let mut stream = try_connect_session_stream(socket).map_err(failed)?;
    write(&mut stream).map_err(failed)?;
    http_uds::read_response(&mut stream).map_err(failed)
}

fn request_move(socket: &Path, id: &str, request: &http_uds::SessionTransferRequest) -> Result<TransferResult, NotMoved> {
    let body = serde_json::to_vec(request).map_err(|err| NotMoved::Refused(err.to_string()))?;
    let path = format!("/sessions/{}/transfer", crate::session_name::path_segment(id));
    let response = exchange(socket, Method::POST, &path, &body).map_err(|err| match running(socket) {
        Some(_) => NotMoved::Failed(err),
        None => NotMoved::Left(None),
    })?;
    match response.status {
        StatusCode::OK => {
            serde_json::from_slice(&response.body).map_err(|err| NotMoved::Refused(format!("read the move's outcome: {err}")))
        }
        StatusCode::NOT_FOUND => Err(NotMoved::Left(None)),
        StatusCode::MISDIRECTED_REQUEST => Err(NotMoved::Left(Some(super::http_error_message(response)))),
        status if has_left(status, &response.body) => Err(NotMoved::Busy),
        // The exchange with this process failed; the session was left in place.
        StatusCode::BAD_GATEWAY | StatusCode::GATEWAY_TIMEOUT | StatusCode::INTERNAL_SERVER_ERROR => {
            Err(NotMoved::Failed(super::http_error_message(response)))
        }
        _ => Err(NotMoved::Refused(super::http_error_message(response))),
    }
}

fn list_sessions(socket: &Path) -> Result<Vec<InspectResult>, String> {
    // As the newer process: anyone else is sent to that one.
    let request = http::Request::get("/sessions").body(Vec::new()).map_err(|err| err.to_string())?;
    let response = exchange_with(socket, |stream| http_uds::write_relayed_request(stream, &request))?;
    serde_json::from_slice::<http_uds::SessionListResponse>(&response.body)
        .map(|listed| listed.sessions)
        .map_err(|err| format!("read the older process's sessions: {err}"))
}

/// Follow one process until it exits. Its connection ends then, but also when a
/// newer process takes over from both, and that one follows it from then on; so
/// a lost connection is not opened again.
fn follow(process: u64, socket: PathBuf, numbered: bool, tx: Sender<Event>) {
    let _ = thread::Builder::new().name("cleat-follow".into()).spawn(move || {
        // Both make the process refuse new sessions.
        let _ = persist(&socket, || exchange(&socket, Method::POST, if numbered { "/drain" } else { "/supersede" }, &[]));
        #[cfg(unix)]
        if !numbered {
            match persist(&socket, || super::transfer_host::take_held(&socket)) {
                Ok(Some((records, accepted))) => {
                    let _ = tx.send(Event::Held { records, accepted });
                }
                Ok(None) => {}
                Err(err) => eprintln!("cleat: take over lent sessions: {err}"),
            }
        }
        let ended = follow_directory(process, &socket, &tx);
        if let Some(peer) = running(&socket) {
            let reason = ended.err().unwrap_or_else(|| "it closed the connection".into());
            let sessions = persist(&socket, || list_sessions(&socket)).ok().map(|listed| listed.iter().map(entry_from_inspect).collect());
            let _ = tx.send(Event::Unfollowed { process, sessions, reason });
            if !peer.is_some_and(|peer| peer.exits_within(Duration::MAX)) {
                return;
            }
        }
        let _ = tx.send(Event::Exited { process });
    });
}

/// How long a process that has closed a connection gets to be gone.
const EXIT_GRACE: Duration = Duration::from_secs(1);

/// The process behind `socket`, or `None` when there is none any more. One that
/// is exiting closes its connections before its listener, so to connect is not
/// enough: this waits for the exit. The inner `None` is a process that runs but
/// cannot be watched.
fn running(socket: &Path) -> Option<Option<PeerProcess>> {
    let stream = try_connect_session_stream(socket).ok()?;
    match PeerProcess::of(&stream) {
        Ok(peer) => (!peer.exits_within(EXIT_GRACE)).then_some(Some(peer)),
        Err(_) => try_connect_session_stream(socket).is_ok().then_some(None),
    }
}

fn entry_from_inspect(inspect: &InspectResult) -> DirectoryEntry {
    DirectoryEntry {
        session_id: inspect.session.id.clone(),
        tags: inspect.session.tags.clone(),
        state: inspect.session.state.clone(),
        controller_count: 0,
        watcher_count: 0,
        controller: None,
        recreatable: false,
        cols: inspect.terminal.cols,
        rows: inspect.terminal.rows,
        epoch: None,
        protocol: cleat_protocol::packet::PROTOCOL_VERSION,
        at_prompt: false,
        running: None,
    }
}

fn follow_directory(process: u64, socket: &Path, tx: &Sender<Event>) -> Result<(), String> {
    // Its views are asked for so that it says what it speaks as a client hears it.
    let subscribe = PacketSubscribeRequest { views: true, ..Default::default() };
    let (mut hop, connected) = persist(socket, || Hop::connect(socket, subscribe.clone()))?;
    let pid = peer_pid(&hop.stream);
    let mut event = Event::Listed { process, pid, sessions: connected.directory.sessions };
    loop {
        if tx.send(event).is_err() {
            return Ok(());
        }
        event = loop {
            match hop.next()? {
                DaemonMessage::Directory(listed) => break Event::Listed { process, pid, sessions: listed.sessions },
                DaemonMessage::DirectoryChanged(delta) => break Event::Changed { process, delta },
                _ => {}
            }
        };
    }
}

/// A connection onward to an older process, in the newest format that it has.
struct Hop {
    stream: SessionStream,
    wire: Wire,
    received: VecDeque<DaemonMessage>,
}

impl Hop {
    fn connect(socket: &Path, subscribe: PacketSubscribeRequest) -> Result<(Self, Connected), String> {
        let subscribe = handshake::offer(subscribe);
        let (wire, _) = Wire::open(&subscribe, handshake::REMOTE_OUTPUT_CONTEXT);
        let mut hop = Self { stream: ask_for_packets(socket, &subscribe)?, wire, received: VecDeque::new() };
        loop {
            if let Some(connected) = hop.read()? {
                return Ok((hop, connected));
            }
        }
    }

    fn next(&mut self) -> Result<DaemonMessage, String> {
        loop {
            if let Some(message) = self.received.pop_front() {
                return Ok(message);
            }
            self.read()?;
        }
    }

    fn read(&mut self) -> Result<Option<Connected>, String> {
        let mut buffer = [0; 64 * 1024];
        let arrived = match self.stream.read(&mut buffer) {
            Ok(0) => return Err(self.wire.closed().into_reason()),
            Ok(read) => self.wire.receive(&buffer[..read]).map_err(HandshakeError::into_reason)?,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => return Ok(None),
            Err(err) => return Err(self.wire.broken(&err).into_reason()),
        };
        let mut connected = None;
        for received in arrived {
            match received {
                Received::Connected(opened) => connected = Some(opened),
                Received::Message(message) => self.received.push_back(message),
                Received::InvalidImage(invalid) => {
                    self.received.push_back(DaemonMessage::ChannelError(ControlError::new(invalid.channel, invalid.reason)));
                }
            }
        }
        Ok(connected)
    }
}

/// The process at the other end, where the system tells.
fn peer_pid(stream: &SessionStream) -> Option<i32> {
    #[cfg(target_os = "linux")]
    return nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials).ok().map(|peer| peer.pid());
    #[cfg(target_os = "macos")]
    return nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::LocalPeerPid).ok();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = stream;
        None
    }
}

/// Ask an older process to connect. Its answer is still to be read.
fn ask_for_packets(socket: &Path, subscribe: &PacketSubscribeRequest) -> Result<SessionStream, String> {
    let failed = |err: std::io::Error| format!("connect to the older process: {err}");
    let mut stream = try_connect_session_stream(socket).map_err(failed)?;
    let body = serde_json::to_vec(subscribe).map_err(|err| err.to_string())?;
    // The viewer was admitted here; this hop is not a second viewer.
    let context = handshake::REMOTE_OUTPUT_CONTEXT;
    let head = format!(
        "POST /connect HTTP/1.1\r\nHost: cleat\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: cleat-packet/1\r\n{}: {context}\r\n{}: 1\r\n\r\n",
        body.len(),
        crate::output_admission::HEADER,
        http_uds::RELAY_HEADER,
    );
    stream.write_all(&[head.as_bytes(), &body].concat()).map_err(failed)?;
    Ok(stream)
}

fn connect_packets(socket: &Path, subscribe: &PacketSubscribeRequest) -> Result<SessionStream, String> {
    let mut stream = ask_for_packets(socket, subscribe)?;
    let response = http_uds::read_response_head(&mut stream).map_err(|err| format!("connect to the older process: {err}"))?;
    if response.status != StatusCode::SWITCHING_PROTOCOLS {
        return Err(http_uds::upgrade_error(&mut stream, response.status));
    }
    Ok(stream)
}

/// Whether an older process answered that the session is leaving it.
fn has_left(status: StatusCode, body: &[u8]) -> bool {
    status == StatusCode::MISDIRECTED_REQUEST
        || status == StatusCode::CONFLICT && String::from_utf8_lossy(body).contains(super::TRANSFERRING_SUFFIX)
}

fn relay_request(process: u64, socket: &Path, mut request: PendingHttpRequest, tx: &Sender<Event>) {
    // Its answer so far, and the rest of it to come. `None` if it has let go
    // of the session.
    let answer = (|| -> std::io::Result<Option<(Vec<u8>, SessionStream)>> {
        let mut upstream = try_connect_session_stream(socket)?;
        http_uds::write_relayed_request(&mut upstream, &request.request)?;
        let mut head = http_uds::read_raw_head(&mut upstream)?;
        let status = http_uds::raw_status(&head)?;
        let mut body = Vec::new();
        if status == StatusCode::MISDIRECTED_REQUEST || status == StatusCode::CONFLICT {
            upstream.read_to_end(&mut body)?;
            if has_left(status, &body) {
                return Ok(None);
            }
        }
        head.append(&mut body);
        Ok(Some((head, upstream)))
    })();
    match answer {
        Ok(Some((start, upstream))) => {
            let _ = set_stream_write_timeout(&request.stream, None);
            if request.stream.write_all(&start).is_ok() {
                pump(request.stream, upstream);
            }
        }
        Ok(None) => {
            let _ = tx.send(Event::Again(request));
        }
        // Said here too, so that the request does not find it again.
        Err(_) if running(socket).is_none() => {
            let _ = tx.send(Event::Exited { process });
            let _ = tx.send(Event::Again(request));
        }
        Err(err) => {
            let message = format!("the process that has the session did not answer: {err}");
            let _ = http_uds::write_error(&mut request.stream, StatusCode::BAD_GATEWAY, &message);
        }
    }
}

/// Copy both ways until either end closes.
fn pump(near: SessionStream, far: SessionStream) {
    let (Ok(mut near_reader), Ok(mut far_writer)) = (near.try_clone(), far.try_clone()) else { return };
    let _ = thread::Builder::new().name("cleat-relay-in".into()).spawn(move || {
        let _ = std::io::copy(&mut near_reader, &mut far_writer);
        shutdown_stream(&far_writer);
    });
    let (mut near, mut far) = (near, far);
    let _ = std::io::copy(&mut far, &mut near);
    shutdown_stream(&near);
}

/// One client's connection onward to one older process, for the channels it
/// opened on sessions there. Channel numbers pass unchanged.
pub(super) struct Relay {
    process: u64,
    onward: Onward,
    channels: HashMap<u32, Relayed>,
    /// Channels whose program exited; the error that closes them follows.
    ended: HashSet<u32>,
}

struct Relayed {
    session_id: String,
    _lease: Option<crate::output_admission::OutputLease>,
}

enum Onward {
    /// For a client of packets: its frames, as they are.
    Frames { to: Sender<PacketFrame>, from: Receiver<PacketFrame> },
    /// For a client of the compact format, whatever the older process has.
    Messages { to: Sender<ClientMessage>, from: Receiver<DaemonMessage>, silent: Arc<AtomicBool> },
}

enum Arrived {
    Frame(PacketFrame),
    Message(Box<DaemonMessage>),
}

impl Onward {
    fn frames(socket: PathBuf, subscribe: PacketSubscribeRequest) -> Self {
        let (to, outbound) = mpsc::channel::<PacketFrame>();
        let (inbound, from) = mpsc::channel();
        let _ = thread::Builder::new().name("cleat-relay-packets".into()).spawn(move || {
            let mut stream = match connect_packets(&socket, &subscribe) {
                Ok(stream) => stream,
                Err(err) => return eprintln!("cleat: relay to an older process: {err}"),
            };
            let Ok(mut writer) = stream.try_clone() else { return };
            let _ = thread::Builder::new().name("cleat-relay-packets-out".into()).spawn(move || {
                while let Ok(frame) = outbound.recv() {
                    if frame.write(&mut writer).is_err() {
                        break;
                    }
                }
                shutdown_stream(&writer);
            });
            while let Ok(frame) = PacketFrame::read(&mut stream) {
                if inbound.send(frame).is_err() {
                    break;
                }
            }
            shutdown_stream(&stream);
        });
        Self::Frames { to, from }
    }

    fn messages(socket: PathBuf, subscribe: PacketSubscribeRequest) -> Self {
        let (to, outbound) = mpsc::channel();
        let (inbound, from) = mpsc::channel();
        let silent = Arc::<AtomicBool>::default();
        let client_silent = Arc::clone(&silent);
        let _ = thread::Builder::new().name("cleat-relay".into()).spawn(move || {
            let (mut hop, connected) = match Hop::connect(&socket, subscribe) {
                Ok(opened) => opened,
                Err(err) => return eprintln!("cleat: relay to an older process: {err}"),
            };
            let (Ok(writer), Some(speaker)) = (hop.stream.try_clone(), hop.wire.take_speaker()) else { return };
            let _ = thread::Builder::new()
                .name("cleat-relay-out".into())
                .spawn(move || speak(writer, speaker, &outbound, connected.alive_every, &client_silent));
            while let Ok(message) = hop.next() {
                if inbound.send(message).is_err() {
                    break;
                }
            }
            shutdown_stream(&hop.stream);
        });
        Self::Messages { to, from, silent }
    }

    fn arrived(&self) -> Result<Arrived, TryRecvError> {
        match self {
            Self::Frames { from, .. } => from.try_recv().map(Arrived::Frame),
            Self::Messages { from, .. } => from.try_recv().map(|message| Arrived::Message(Box::new(message))),
        }
    }

    fn say(&self, incoming: &Incoming) {
        match (self, incoming) {
            (Self::Frames { to, .. }, Incoming::Packet(frame)) => drop(to.send(frame.clone())),
            (Self::Messages { to, .. }, Incoming::Message(stamped)) => drop(to.send(stamped.message.clone())),
            _ => unreachable!("a relay has its client's format"),
        }
    }
}

/// Pass on what a client says, and that it is still there for as long as it is.
fn speak(
    mut writer: SessionStream,
    mut speaker: Speaker,
    outbound: &Receiver<ClientMessage>,
    alive_every: Option<Duration>,
    silent: &AtomicBool,
) {
    loop {
        let message = match alive_every {
            None => outbound.recv().map_err(RecvTimeoutError::from),
            Some(every) => outbound.recv_timeout(every),
        };
        let message = match message {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) if silent.load(Ordering::Relaxed) => continue,
            Err(RecvTimeoutError::Timeout) => ClientMessage::Alive,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let said = speaker.encode(&message).and_then(|bytes| writer.write_all(&bytes).map_err(|err| err.to_string()));
        if said.is_err() {
            break;
        }
    }
    shutdown_stream(&writer);
}

impl Relay {
    fn open(process: u64, socket: PathBuf, client: &PacketClient) -> Self {
        let subscribe = client.subscription();
        let onward = if client.speaks_compact() { Onward::messages(socket, subscribe) } else { Onward::frames(socket, subscribe) };
        Self { process, onward, channels: HashMap::new(), ended: HashSet::new() }
    }

    /// An older process that knows of silence hears of this client's.
    pub(super) fn set_silent(&self, is_silent: bool) {
        if let Onward::Messages { silent, .. } = &self.onward {
            silent.store(is_silent, Ordering::Relaxed);
        }
    }
}

/// Bring one client's relays up to date and pass on what arrived.
pub(super) fn service_relays(older: &OlderProcesses, client: &mut PacketClient, is_local: impl Fn(&str) -> bool) -> Result<bool, String> {
    let mut did_work = false;
    if client.screen_activity_stable_ms.is_some() || client.program_status || client.observations {
        let missing: Vec<_> = older
            .processes
            .iter()
            .filter(|process| !client.relays.iter().any(|relay| relay.process == process.id))
            .filter(|process| process.entries.iter().flat_map(HashMap::keys).any(|id| !older.is_moving(id) && !is_local(id)))
            .map(|process| (process.id, process.socket.clone()))
            .collect();
        if older.pass.is_none() && !older.unlisted() {
            for (process, socket) in missing {
                let relay = Relay::open(process, socket, client);
                client.relays.push(relay);
            }
        }
    }
    let mut relays = std::mem::take(&mut client.relays);
    let mut lost = false;
    relays.retain_mut(|relay| loop {
        match relay.onward.arrived() {
            Ok(arrived) => {
                did_work = true;
                let passed = match arrived {
                    Arrived::Frame(frame) => pass_on(relay, frame, client, &is_local, older),
                    Arrived::Message(message) => pass_on_message(relay, *message, client, &is_local, older),
                };
                match passed {
                    Ok(true) => {}
                    Ok(false) => {
                        lost = true;
                        return false;
                    }
                    Err(err) => {
                        eprintln!("cleat: relay from an older process: {err}");
                        lost = true;
                        return false;
                    }
                }
            }
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => {
                did_work = true;
                // A channel's session moved or ended with its process. The
                // client finds out which by connecting again.
                lost |= !relay.channels.is_empty();
                return false;
            }
        }
    });
    client.relays = relays;
    if lost {
        client.disconnect();
    }
    Ok(did_work)
}

/// `false` when a relayed session has moved, so the client has to reconnect.
fn pass_on(
    relay: &mut Relay,
    frame: PacketFrame,
    client: &mut PacketClient,
    is_local: &impl Fn(&str) -> bool,
    older: &OlderProcesses,
) -> Result<bool, String> {
    if frame.channel != CHANNEL_CONTROL {
        if relay.channels.contains_key(&frame.channel) {
            client.enqueue_frame(&frame)?;
        }
        return Ok(true);
    }
    match frame.msg_type {
        MSG_CONTROL_REDIRECT => return Ok(false),
        MSG_CONTROL_HELLO | MSG_CONTROL_DIRECTORY_SNAPSHOT | MSG_CONTROL_DIRECTORY_DELTA => {}
        MSG_CONTROL_ERROR => {
            let error = frame.decode::<ControlError>().map_err(|err| err.to_string())?;
            if relay.channels.contains_key(&error.channel) {
                client.enqueue_frame(&frame)?;
            }
            if relay.ended.remove(&error.channel) {
                relay.channels.remove(&error.channel);
            }
        }
        // To the client these sessions join the ones it already knows.
        MSG_CONTROL_ACTIVITY_SNAPSHOT => {
            let snapshot = frame.decode::<ActivitySnapshot>().map_err(|err| err.to_string())?;
            for session in snapshot.sessions.into_iter().filter(|session| !is_local(&session.session_id)) {
                let event = ActivityEvent::MembershipAdded { session, changed_at_unix_ms: super::unix_time_ms() };
                client.enqueue_control(MSG_CONTROL_ACTIVITY_EVENT, &event)?;
            }
        }
        MSG_CONTROL_ACTIVITY_EVENT => {
            let id = match frame.decode::<ActivityEvent>().map_err(|err| err.to_string())? {
                ActivityEvent::ActivityChanged { session, .. } | ActivityEvent::MembershipAdded { session, .. } => session.session_id,
                ActivityEvent::MembershipRemoved { session_id, .. } | ActivityEvent::RolesChanged { session_id, .. } => session_id,
                ActivityEvent::ProgramStatusChanged { session, .. } => session.session_id,
                _ => return Ok(true),
            };
            if !is_local(&id) && !older.is_moving(&id) {
                client.enqueue_frame(&frame)?;
            }
        }
        MSG_CONTROL_OBSERVATION => {
            let id = match frame.decode::<ObservationEvent>().map_err(|err| err.to_string())? {
                ObservationEvent::Observed(session) => session.session_id,
                ObservationEvent::Exited { session_id, .. } => session_id,
                _ => return Ok(true),
            };
            if !is_local(&id) && !older.is_moving(&id) {
                client.enqueue_frame(&frame)?;
            }
        }
        MSG_CONTROL_EXIT => {
            let exit = frame.decode::<ChannelExit>().map_err(|err| err.to_string())?;
            if relay.channels.contains_key(&exit.channel) {
                relay.ended.insert(exit.channel);
                client.enqueue_frame(&frame)?;
            }
        }
        _ => {}
    }
    Ok(true)
}

/// As [`pass_on`], to a client of the compact format.
fn pass_on_message(
    relay: &mut Relay,
    message: DaemonMessage,
    client: &mut PacketClient,
    is_local: &impl Fn(&str) -> bool,
    older: &OlderProcesses,
) -> Result<bool, String> {
    let message = match message {
        DaemonMessage::Moved { .. } => return Ok(false),
        DaemonMessage::Directory(_) | DaemonMessage::DirectoryChanged(_) | DaemonMessage::SharedImage { .. } => return Ok(true),
        DaemonMessage::ActivitySnapshot(snapshot) => {
            for session in snapshot.sessions {
                let event = DaemonMessage::Activity(ActivityEvent::MembershipAdded { session, changed_at_unix_ms: 0 });
                pass_on_message(relay, event, client, is_local, older)?;
            }
            return Ok(true);
        }
        DaemonMessage::Activity(event) => match client.older_observations.translate(event) {
            Some(observation) => DaemonMessage::Observation(observation),
            None => return Ok(true),
        },
        message => message,
    };
    match message {
        DaemonMessage::ChannelError(error) => {
            if relay.channels.contains_key(&error.channel) {
                // The codec forgets the channel only after this.
                let channel = error.channel;
                client.send(DaemonMessage::ChannelError(error))?;
                if relay.ended.remove(&channel) {
                    relay.channels.remove(&channel);
                    client.take_channel(channel);
                }
            }
        }
        DaemonMessage::Observation(event) => {
            let id = match &event {
                ObservationEvent::Observed(session) => &session.session_id,
                ObservationEvent::Exited { session_id, .. } => session_id,
                _ => return Ok(true),
            };
            let tags = match &event {
                ObservationEvent::Observed(session) => &*session.tags,
                _ => older.tags(id).unwrap_or_default(),
            };
            if !is_local(id) && !older.is_moving(id) && client.allows(id, tags) {
                client.send(DaemonMessage::Observation(event))?;
            }
        }
        DaemonMessage::Exited(exit) => {
            if relay.channels.contains_key(&exit.channel) {
                relay.ended.insert(exit.channel);
                client.send(DaemonMessage::Exited(exit))?;
            }
        }
        DaemonMessage::Role { channel, view, mut state } if relay.channels.contains_key(&channel) => {
            state.limited = client.is_at_limit(Rights::new(state.role, state.size_vote != SizeVote::None));
            client.send(DaemonMessage::Role { channel, view, state })?;
        }
        message if message.channel().is_some_and(|channel| relay.channels.contains_key(&channel)) => client.send(message)?,
        _ => {}
    }
    Ok(true)
}

/// Close the client's relayed channels to a session if its tags are not within
/// the client's limit.
pub(super) fn close_relays_past_limit(client: &mut PacketClient, session_id: &str, tags: &[String]) -> Result<(), String> {
    if client.allows(session_id, tags) {
        return Ok(());
    }
    let relayed = client.relays.iter().flat_map(|relay| &relay.channels);
    let past: Vec<u32> = relayed.filter(|(_, relayed)| relayed.session_id == session_id).map(|(channel, _)| *channel).collect();
    for channel in past {
        let message = ClientMessage::CloseChannel(CloseChannel { channel, reason: None });
        relay(client, &Incoming::Message(Stamped { message, epoch: None }));
        client.send(DaemonMessage::ChannelError(super::past_limit(channel, session_id)))?;
        client.take_channel(channel);
    }
    Ok(())
}

/// Pass on what a client said if its channel is relayed, within its limit.
pub(super) fn relay(client: &mut PacketClient, incoming: &Incoming) -> bool {
    let subject = incoming.subject();
    let Some(at) = client.relays.iter().position(|relay| relay.channels.contains_key(&subject)) else { return false };
    let closes = incoming.closes();
    if incoming.controls() && !closes {
        return false;
    }
    let mut incoming = incoming.clone();
    if let Incoming::Message(Stamped { message, .. }) = &mut incoming {
        match message {
            ClientMessage::OpenView { open, .. } => client.limit_request(&mut open.role, &mut open.take, &mut open.size_vote),
            ClientMessage::Role { request, .. } => client.limit_request(&mut request.role, &mut request.take, &mut request.size_vote),
            ClientMessage::SizePolicy { .. } if !client.may_size() => return true,
            _ => {}
        }
    }
    let relay = &mut client.relays[at];
    relay.onward.say(&incoming);
    if closes {
        relay.channels.remove(&subject);
    }
    true
}

/// Open a channel on a session that stayed with an older process.
pub(super) fn open_relayed(
    older: &OlderProcesses,
    process: u64,
    layout: &RuntimeLayout,
    client: &mut PacketClient,
    mut requested: WaitingOpen,
) -> Result<(), String> {
    let id = requested.open.session_id.clone();
    let lease = match requested.admission.admit(&client.output_context, layout, &[&id]) {
        None => {
            client.waiting_open = Some(requested);
            return Ok(());
        }
        Some(Ok(mut leases)) => leases.remove(&id).flatten(),
        Some(Err(message)) => {
            return client.send(DaemonMessage::ChannelError(ControlError::new(requested.open.channel, message)));
        }
    };
    let Some(socket) = older.socket(process) else {
        return Err("the session's process has ended".into());
    };
    let WaitingOpen { open, default_view, .. } = requested;
    let channel = open.channel;
    if client.channels.contains_key(&channel) || client.relays.iter().any(|relay| relay.channels.contains_key(&channel)) {
        return Err("session channel is already open".into());
    }
    let session_id = open.session_id.clone();
    let message = if default_view {
        ClientMessage::OpenChannel(open)
    } else {
        ClientMessage::OpenAttachment(OpenAttachment { channel, session_id: open.session_id, identity: open.identity })
    };
    let incoming = if client.speaks_compact() {
        Incoming::Message(Stamped { message, epoch: None })
    } else {
        Incoming::Packet(codec::encode(&message, client.views).map_err(|err| format!("encode open-channel packet: {err}"))?)
    };
    let index = client.relays.iter().position(|relay| relay.process == process).unwrap_or_else(|| {
        let relay = Relay::open(process, socket, client);
        client.relays.push(relay);
        client.relays.len() - 1
    });
    let relay = &mut client.relays[index];
    relay.channels.insert(channel, Relayed { session_id, _lease: lease });
    relay.onward.say(&incoming);
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn a_list_fails_rather_than_leave_out_a_process_that_does_not_answer() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let socket = temp.path().join("older");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        // It accepts, and hangs up without an answer.
        thread::spawn(move || listener.incoming().for_each(drop));
        let mut older = OlderProcesses::take_over(&layout, 1, Vec::new());
        older.processes.push(Process {
            id: 1,
            socket,
            numbered: None,
            pid: None,
            entries: Some(HashMap::new()),
            unfollowed: None,
            retire_at: None,
            retired: false,
        });
        let (stream, mut client) = SessionStream::pair().unwrap();
        let request = Box::new(http::Request::get("/sessions").body(Vec::new()).unwrap());
        older.list(PendingHttpRequest { stream, request, admission: Default::default(), older_sessions: None });
        assert_eq!(http_uds::read_response(&mut client).unwrap().status, StatusCode::BAD_GATEWAY);
    }

    // The older process has let go of the session, and it is not here yet: the
    // moment that made Flotilla end a crew (flotilla-org/flotilla#5614).
    #[test]
    fn a_list_taken_while_a_session_is_between_two_processes_waits_for_its_move() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let socket = temp.path().join("older");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                http_uds::read_http_request_for_test(&mut stream);
                let _ = http_uds::write_json(&mut stream, StatusCode::OK, &http_uds::SessionListResponse { sessions: Vec::new() });
            }
        });
        let mut older = OlderProcesses::take_over(&layout, 1, Vec::new());
        older.processes.push(Process {
            id: 1,
            socket,
            numbered: None,
            pid: None,
            entries: Some(HashMap::new()),
            unfollowed: None,
            retire_at: None,
            retired: false,
        });
        older.moving.insert("moving".into(), 1);
        let (stream, _client) = SessionStream::pair().unwrap();
        let request = Box::new(http::Request::get("/sessions").body(Vec::new()).unwrap());
        older.list(PendingHttpRequest { stream, request, admission: Default::default(), older_sessions: None });
        let answered = older.rx.recv().unwrap();
        older.tx.send(answered).unwrap();
        let mut request = older.service(&layout, |_| false).requests.pop().unwrap();
        assert!(request.older_sessions.take().unwrap().is_empty(), "no process has it");
        assert!(older.missed_in(&HashSet::new()));

        older.park(request);
        assert!(older.service(&layout, |_| false).requests.is_empty(), "its move has not ended");
        let result = TransferResult {
            session_id: "moving".into(),
            address: "daemon:default".into(),
            hosting_epoch: 2,
            dropped_clients: Vec::new(),
            warning: None,
        };
        older.tx.send(Event::Moved { id: "moving".into(), result: Ok(result) }).unwrap();
        assert_eq!(older.service(&layout, |id| id == "moving").requests.len(), 1);
        assert!(!older.missed_in(&HashSet::new()));
    }

    fn hosting(socket: PathBuf, id: &str) -> Process {
        let entry = DirectoryEntry {
            session_id: id.into(),
            tags: Vec::new(),
            state: "running".into(),
            controller_count: 0,
            watcher_count: 0,
            controller: None,
            recreatable: false,
            cols: 80,
            rows: 24,
            epoch: None,
            protocol: cleat_protocol::packet::PROTOCOL_VERSION,
            at_prompt: false,
            running: None,
        };
        Process {
            id: 1,
            socket,
            numbered: None,
            pid: None,
            entries: Some(HashMap::from([(id.into(), entry)])),
            unfollowed: None,
            retire_at: None,
            retired: false,
        }
    }

    // flotilla-org/flotilla#6052: either process may be held up while a session
    // moves, for longer than the other waits.
    #[test]
    fn a_move_that_failed_is_tried_again_within_the_update_and_not_for_ever() {
        let (moved_it, timed_out, cut) = (Some(StatusCode::OK), Some(StatusCode::GATEWAY_TIMEOUT), None);
        let cases = [vec![timed_out, cut, moved_it], vec![Some(StatusCode::BAD_GATEWAY), moved_it], vec![timed_out; 9]];
        for answers in cases {
            let temp = tempfile::tempdir().unwrap();
            let layout = RuntimeLayout::new(temp.path().to_path_buf());
            let socket = temp.path().join("older");
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            let moves = answers.contains(&Some(StatusCode::OK));
            let expected = answers.len().min(TRIES as usize);
            let (asked, requests) = mpsc::channel();
            thread::spawn(move || {
                // Not the connections that only see whether it still runs.
                let asks = |stream: &SessionStream| {
                    nix::sys::socket::recv(stream.as_raw_fd(), &mut [0], nix::sys::socket::MsgFlags::MSG_PEEK) == Ok(1)
                };
                for (mut stream, answer) in listener.incoming().map(Result::unwrap).filter(asks).zip(answers) {
                    http_uds::read_http_request_for_test(&mut stream);
                    asked.send(()).unwrap();
                    let _ = match answer {
                        Some(StatusCode::OK) => http_uds::write_json(&mut stream, StatusCode::OK, &moved("moving")),
                        Some(failed) => http_uds::write_error(&mut stream, failed, "held up"),
                        None => Ok(()),
                    };
                }
            });
            let mut older = OlderProcesses::take_over(&layout, 1, Vec::new());
            older.processes.push(hosting(socket, "moving"));
            let (stream, mut command) = SessionStream::pair().unwrap();
            older.update(&layout, stream, false);
            let deadline = Instant::now() + Duration::from_secs(20);
            while older.pass.is_some() {
                assert!(Instant::now() < deadline, "the update did not end");
                older.service(&layout, |_| false);
            }
            let report: UpdateReport = serde_json::from_slice(&http_uds::read_response(&mut command).unwrap().body).unwrap();
            assert_eq!(requests.try_iter().count(), expected);
            assert_eq!((report.moved.len(), report.stayed.len()), if moves { (1, 0) } else { (0, 1) }, "{report:?}");
            assert!(moves || report.stayed[0].reason.contains("held up (tried 3 times)"), "{report:?}");
        }
    }

    fn moved(id: &str) -> TransferResult {
        TransferResult {
            session_id: id.into(),
            address: "daemon:default".into(),
            hosting_epoch: 2,
            dropped_clients: Vec::new(),
            warning: None,
        }
    }

    // The older process is stopped, and never answers.
    #[test]
    fn an_update_command_is_told_in_time_what_has_not_moved_and_the_move_goes_on() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let socket = temp.path().join("older");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mut older = OlderProcesses::take_over(&layout, 1, Vec::new());
        older.processes.push(hosting(socket, "stuck"));
        let ask = |older: &mut OlderProcesses| {
            let (stream, command) = SessionStream::pair().unwrap();
            older.update(&layout, stream, false);
            older.service(&layout, |_| false);
            command
        };
        let mut command = ask(&mut older);
        let (now, late) = (Instant::now(), Instant::now() + UPDATE_LIMIT);
        older.answer_late_updates(&layout, now);
        assert_eq!(older.waiting.len(), 1, "it has time yet");
        older.answer_late_updates(&layout, late);
        let report: UpdateReport = serde_json::from_slice(&http_uds::read_response(&mut command).unwrap().body).unwrap();
        assert_eq!(report.stayed[0].session_id, "stuck");
        assert!(report.stayed[0].reason.contains("still being moved"), "{report:?}");

        let mut command = ask(&mut older);
        older.tx.send(Event::Moved { id: "stuck".into(), result: Ok(moved("stuck")) }).unwrap();
        older.service(&layout, |_| true);
        let report: UpdateReport = serde_json::from_slice(&http_uds::read_response(&mut command).unwrap().body).unwrap();
        assert_eq!((report.moved.len(), report.stayed.len()), (1, 0), "{report:?}");

        // One that has not even said what it has.
        older.processes[0].entries = None;
        let mut command = ask(&mut older);
        older.answer_late_updates(&layout, late + UPDATE_LIMIT);
        let response = http_uds::read_response(&mut command).unwrap();
        assert_eq!(response.status, StatusCode::GATEWAY_TIMEOUT);
        assert!(String::from_utf8_lossy(&response.body).contains("has not said within 60 seconds"));
    }

    // An update that died left its older process handing over a session. The
    // next update asks again when that has ended, and not before.
    #[test]
    fn a_session_still_being_handed_over_is_asked_for_again_when_that_ends() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let socket = temp.path().join("older");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (asked, requests) = mpsc::channel();
        thread::spawn(move || {
            for (stream, answer) in listener.incoming().zip([StatusCode::CONFLICT, StatusCode::NOT_FOUND]) {
                let mut stream = stream.unwrap();
                http_uds::read_http_request_for_test(&mut stream);
                let _ = http_uds::write_error(&mut stream, answer, &format!("session moving{}", super::super::TRANSFERRING_SUFFIX));
                asked.send(answer).unwrap();
            }
        });
        let mut older = OlderProcesses::take_over(&layout, 1, Vec::new());
        let entry = DirectoryEntry {
            session_id: "moving".into(),
            tags: Vec::new(),
            state: "running".into(),
            controller_count: 0,
            watcher_count: 0,
            controller: None,
            recreatable: false,
            cols: 80,
            rows: 24,
            epoch: None,
            protocol: cleat_protocol::packet::PROTOCOL_VERSION,
            at_prompt: false,
            running: None,
        };
        older.processes.push(Process {
            id: 1,
            socket,
            numbered: None,
            pid: None,
            entries: Some(HashMap::from([("moving".into(), entry)])),
            unfollowed: None,
            retire_at: None,
            retired: false,
        });
        older.pass = Some(Pass::default());
        let deadline = Instant::now() + Duration::from_secs(10);
        while older.busy.is_empty() {
            assert!(Instant::now() < deadline);
            older.service(&layout, |_| false);
        }
        assert_eq!(requests.try_iter().count(), 1);
        for _ in 0..100 {
            older.service(&layout, |_| false);
        }
        assert_eq!(requests.try_iter().count(), 0, "nothing has changed");

        let delta = DirectoryDelta { daemon: None, upserted: Vec::new(), removed_session_ids: vec!["moving".into()] };
        older.tx.send(Event::Changed { process: 1, delta }).unwrap();
        while older.pass.is_some() {
            assert!(Instant::now() < deadline);
            older.service(&layout, |_| false);
        }
        assert!(older.unread.unwrap().stayed.is_empty(), "it has left");
    }
}
