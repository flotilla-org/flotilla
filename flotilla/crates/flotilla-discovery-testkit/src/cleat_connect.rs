//! A Cleat daemon's `/connect`, spoken by hand on a socket: what it says of its sessions is what a
//! test told it.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use cleat_protocol::{
    packet::{
        ActivityEvent, ActivitySession, ActivitySnapshot, ControlHello, DirectoryDelta, DirectoryEntry, DirectorySnapshot,
        ObservationEvent, ObservedRole, PacketFrame, ProgramStatusSession, RecognizerObservation, SessionObservation, CHANNEL_CONTROL,
        MSG_CONTROL_ACTIVITY_EVENT, MSG_CONTROL_ACTIVITY_SNAPSHOT, MSG_CONTROL_DIRECTORY_DELTA, MSG_CONTROL_DIRECTORY_SNAPSHOT,
        MSG_CONTROL_HELLO, MSG_CONTROL_OBSERVATION,
    },
    program_status::{ProgramState, ProgramStatusRecord, ProgramStatusSource},
    recognizer::Role,
    screen_activity::ScreenActivity,
};
use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::broadcast,
    task::JoinHandle,
};

/// A session a program runs in, with neither a recognizer nor a status of its own.
pub fn observation(session: &str) -> SessionObservation {
    SessionObservation {
        session_id: session.into(),
        tags: Vec::new(),
        activity: ScreenActivity::Stable,
        stable_since_unix_ms: 0,
        output_changed_at_unix_ms: None,
        program_status: Vec::new(),
        program_reported: false,
        recognizer: None,
    }
}

/// A tool's session, which nothing is read from, as its program prints.
pub fn printing(session: &str) -> SessionObservation {
    SessionObservation { activity: ScreenActivity::Active, ..observation(session) }
}

/// A session whose agent, read by `harness`'s recognizer, works or is at its empty composer.
pub fn crew(session: &str, harness: &str, working: bool) -> SessionObservation {
    let record = ProgramStatusRecord {
        id: String::new(),
        source: ProgramStatusSource::Recognizer,
        state: if working { ProgramState::Working } else { ProgramState::Idle },
        kind: None,
        progress: None,
        app: String::new(),
        msg: String::new(),
        title: String::new(),
        since: 0,
    };
    let composer = ObservedRole { role: "composer".into(), value: String::new(), state: None, kind: None };
    SessionObservation {
        activity: if working { ScreenActivity::Active } else { ScreenActivity::Stable },
        program_status: vec![record],
        recognizer: Some(RecognizerObservation { id: harness.into(), revision: 1, error: None, roles: vec![composer] }),
        ..observation(session)
    }
}

struct Held {
    observation: SessionObservation,
    controllers: u32,
    exited: Option<i32>,
}

struct Said {
    older: bool,
    sessions: Mutex<BTreeMap<String, Held>>,
    frames: broadcast::Sender<Vec<PacketFrame>>,
}

/// The daemon. Its connections end, and its socket closes, once it is dropped.
pub struct CleatConnect {
    said: Arc<Said>,
    serving: JoinHandle<()>,
}

impl Drop for CleatConnect {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl CleatConnect {
    /// Answers on `socket`.
    pub fn listen(socket: &Path) -> Self {
        Self::serve(socket, false)
    }

    /// As the release before observations answers: with activity events.
    pub fn older(socket: &Path) -> Self {
        Self::serve(socket, true)
    }

    fn serve(socket: &Path, older: bool) -> Self {
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket).expect("bind Cleat's socket");
        let said = Arc::new(Said { older, sessions: Mutex::default(), frames: broadcast::channel(64).0 });
        let answering = Arc::clone(&said);
        let serving = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                connections.spawn(answer(stream, Arc::clone(&answering)));
            }
        });
        Self { said, serving }
    }

    /// The daemon sees this of a session.
    pub fn show(&self, observation: SessionObservation) {
        self.occupied(observation, 0);
    }

    /// The daemon sees this of a session that `controllers` control.
    pub fn occupied(&self, observation: SessionObservation, controllers: u32) {
        let mut sessions = self.said.sessions();
        let known = sessions
            .insert(observation.session_id.clone(), Held { observation: observation.clone(), controllers, exited: None })
            .map(|held| held.controllers);
        let mut frames = Vec::new();
        if known != Some(controllers) {
            frames.push(control(
                MSG_CONTROL_DIRECTORY_DELTA,
                &DirectoryDelta { daemon: None, upserted: vec![entry(&observation, controllers)], removed_session_ids: Vec::new() },
            ));
        }
        frames.extend(self.said.seen(&observation, known.is_none()));
        let _ = self.said.frames.send(frames);
    }

    /// The session's program ended with `code`. The daemon keeps the session, and tells who connects
    /// later too; an older one says only that it runs no more.
    pub fn exit(&self, session: &str, code: i32) {
        let mut sessions = self.said.sessions();
        let held = sessions.get_mut(session).expect("a session shown before");
        held.exited = Some(code);
        let _ = self.said.frames.send(self.said.held(held, false));
    }

    /// Waits until nobody is connected.
    pub async fn left(&self) {
        self.said.frames.closed().await;
    }

    /// The daemon has the session no more.
    pub fn remove(&self, session: &str) {
        self.said.sessions().remove(session);
        let _ = self.said.frames.send(vec![control(
            MSG_CONTROL_DIRECTORY_DELTA,
            &DirectoryDelta { daemon: None, upserted: Vec::new(), removed_session_ids: vec![session.into()] },
        )]);
    }
}

impl Said {
    fn sessions(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Held>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn held(&self, held: &Held, new: bool) -> Vec<PacketFrame> {
        let session_id = held.observation.session_id.clone();
        match (held.exited, self.older) {
            (None, _) => self.seen(&held.observation, new),
            (exit_code, false) => vec![control(MSG_CONTROL_OBSERVATION, &ObservationEvent::Exited { session_id, exit_code })],
            (_, true) => {
                let gone = ActivityEvent::MembershipRemoved { session_id, tags: tags(&held.observation), changed_at_unix_ms: 0 };
                vec![control(MSG_CONTROL_ACTIVITY_EVENT, &gone)]
            }
        }
    }

    fn seen(&self, observation: &SessionObservation, new: bool) -> Vec<PacketFrame> {
        if !self.older {
            return vec![control(MSG_CONTROL_OBSERVATION, &ObservationEvent::Observed(observation.clone()))];
        }
        let (session, changed_at_unix_ms) = (activity(observation), 0);
        let status = ProgramStatusSession {
            session_id: observation.session_id.clone(),
            tags: tags(observation),
            available: true,
            records: observation.program_status.clone(),
        };
        let roles = observation.recognizer.iter().flat_map(|recognizer| recognizer.roles.iter().map(role)).collect();
        let events = [
            match new {
                true => ActivityEvent::MembershipAdded { session, changed_at_unix_ms },
                false => ActivityEvent::ActivityChanged { session, changed_at_unix_ms },
            },
            ActivityEvent::ProgramStatusChanged { session: status, changed_at_unix_ms },
            ActivityEvent::RolesChanged { session_id: observation.session_id.clone(), tags: tags(observation), roles, changed_at_unix_ms },
        ];
        events.iter().map(|event| control(MSG_CONTROL_ACTIVITY_EVENT, event)).collect()
    }
}

fn role(seen: &ObservedRole) -> Role {
    let ObservedRole { role, value, state, kind } = seen.clone();
    Role { role, value, col: 0, row: 0, width: 1, height: 1, provenance: "exact".into(), state, kind }
}

fn control<T: Serialize>(message: u8, value: &T) -> PacketFrame {
    PacketFrame::new(CHANNEL_CONTROL, message, value).expect("a control frame")
}

/// As a daemon tags a session: with its recognizer among the rest.
fn tags(observation: &SessionObservation) -> Vec<String> {
    let recognizer = observation.recognizer.iter().map(|recognizer| format!("recognizer:{}", recognizer.id));
    observation.tags.iter().cloned().chain(recognizer).collect()
}

fn activity(observation: &SessionObservation) -> ActivitySession {
    ActivitySession {
        session_id: observation.session_id.clone(),
        tags: tags(observation),
        activity: observation.activity,
        stable_since_unix_ms: observation.stable_since_unix_ms,
        last_output_at_unix_ms: None,
    }
}

fn entry(observation: &SessionObservation, controller_count: u32) -> DirectoryEntry {
    DirectoryEntry {
        session_id: observation.session_id.clone(),
        tags: observation.tags.clone(),
        state: "running".into(),
        controller_count,
        watcher_count: 0,
        controller: None,
        recreatable: false,
        cols: 200,
        rows: 50,
        epoch: None,
        protocol: cleat_protocol::packet::PROTOCOL_VERSION,
        at_prompt: false,
        running: None,
    }
}

async fn answer(mut stream: UnixStream, said: Arc<Said>) -> std::io::Result<()> {
    let mut request = Vec::new();
    let head = loop {
        if let Some(at) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break at + 4;
        }
        if stream.read_buf(&mut request).await? == 0 {
            return Ok(());
        }
    };
    let length =
        String::from_utf8_lossy(&request[..head]).lines().find_map(|line| line.strip_prefix("Content-Length: ")?.parse::<usize>().ok());
    while request.len() < head + length.unwrap_or_default() {
        if stream.read_buf(&mut request).await? == 0 {
            return Ok(());
        }
    }
    let (mut later, opening) = {
        let sessions = said.sessions();
        let entries = sessions.values().map(|held| entry(&held.observation, held.controllers)).collect();
        let hello = ControlHello::current();
        let mut opening = Vec::new();
        if said.older {
            let sessions = sessions.values().filter(|held| held.exited.is_none()).map(|held| activity(&held.observation)).collect();
            opening.push(control(MSG_CONTROL_ACTIVITY_SNAPSHOT, &ActivitySnapshot { stable_threshold_ms: 1000, sessions }));
        }
        opening.insert(0, control(MSG_CONTROL_HELLO, &hello));
        opening.insert(1, control(MSG_CONTROL_DIRECTORY_SNAPSHOT, &DirectorySnapshot { daemon: None, sessions: entries }));
        opening.extend(sessions.values().flat_map(|held| said.held(held, false)));
        (said.frames.subscribe(), opening)
    };
    let accepted =
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: cleat-packet/1\r\nx-cleat-output-admission: 1\r\n\r\n";
    stream.write_all(accepted.as_bytes()).await?;
    let mut frames = Ok(opening);
    let mut ignored = [0; 1024];
    loop {
        let mut bytes = Vec::new();
        for frame in frames.unwrap_or_default() {
            frame.write(&mut bytes)?;
        }
        stream.write_all(&bytes).await?;
        frames = loop {
            tokio::select! {
                frames = later.recv() => break frames,
                read = stream.read(&mut ignored) => if read? == 0 { return Ok(()) },
            }
        };
        if frames.is_err() {
            return Ok(());
        }
    }
}
