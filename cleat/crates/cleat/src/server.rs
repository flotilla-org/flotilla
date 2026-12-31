use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use cleat_client::handshake::HandshakeError;
use cleat_protocol::{
    protocol::{AttachmentIdentity, SessionInfo, SessionStatus},
    vt::VtEngineKind,
};
use http::{Method, StatusCode};
use serde::de::DeserializeOwned;

use crate::{
    deadline::{self, Bounded},
    http_uds,
    platform::ipc::{try_connect_session_stream, SessionStream},
    runtime::{discoverable_runtime_roots, DaemonCoordinates, RuntimeLayout, TerminalSize},
    session::{
        attach_foreground, attach_packet_foreground, ensure_session_started, run_session_daemon, start_session,
        start_session_in_running_daemon, watch_foreground, AttachError, ForegroundAttach, RequestError, SessionStartOptions,
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartBound {
    Offset(u64),
    Marker(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum EndBound {
    Offset(u64),
    Marker(String),
    NextMarker,
    IdleGap(Duration),
    EndOfRecording,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackReason {
    /// `--until-next-marker` hit EOF without finding another marker.
    NoMarkerAfterStart,
    /// `--until-idle <dur>` hit EOF without finding a gap of that duration.
    NoIdleGap(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceOutcome {
    /// Byte offset where the slice started (resolved from `StartBound`).
    pub start_offset: u64,
    /// Byte offset where the slice ended, exclusive (resolved from `EndBound`,
    /// or file size if the soft ceiling fell back to EOF).
    pub end_offset: u64,
    /// `None` if the intended end bound was reached. `Some(reason)` when a
    /// soft-ceiling fallback to EOF kicked in. Primarily for future JSON
    /// output; the CLI uses it to decide whether to emit a stderr note.
    pub end_status: Option<FallbackReason>,
}

#[derive(Debug, Clone)]
pub struct SessionService {
    layout: RuntimeLayout,
    /// The hosting epoch this holder believes its session is at. Mutating
    /// requests state it, and the daemon refuses them when it is stale.
    hosting_epoch: Option<u64>,
}

/// One side of an update.
#[derive(Debug, Clone, serde::Serialize)]
pub struct HandoverProcess {
    /// The daemon's name: the same on both sides.
    pub name: String,
    pub pid: Option<u32>,
    pub build: Option<cleat_protocol::build_info::BuildInfo>,
    pub session_count: usize,
}

/// What an update did. Per-session outcomes are kept even when only part of it
/// succeeded.
#[derive(Debug, Clone, serde::Serialize)]
pub struct HandoverReport {
    pub changed: bool,
    pub installed: cleat_protocol::build_info::BuildInfo,
    pub old: HandoverProcess,
    pub current: HandoverProcess,
    pub warning: Option<String>,
    pub moved: Vec<cleat_protocol::protocol::TransferResult>,
    pub stayed: Vec<HandoverStayed>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HandoverStayed {
    pub session_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonInstance {
    name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttachOptions {
    /// Start recording before granting the attachment, unless the session's recording was
    /// paused or discarded; false preserves its current state.
    pub record: bool,
    pub identity: AttachmentIdentity,
    pub strict: bool,
    pub take: bool,
}

impl DaemonInstance {
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[derive(Debug, Clone, Copy)]
enum ListScope {
    Current,
    All,
}

impl SessionService {
    pub fn new(layout: RuntimeLayout) -> Self {
        Self { layout, hosting_epoch: None }
    }

    /// State `epoch` as this holder's hosting epoch on every request.
    pub fn with_hosting_epoch(mut self, epoch: Option<u64>) -> Self {
        self.hosting_epoch = epoch;
        self
    }

    pub fn discover() -> Result<Self, String> {
        Ok(Self::new(RuntimeLayout::discover()?))
    }

    pub fn with_daemon(&self, daemon_name: String) -> Result<Self, String> {
        Ok(Self::new(self.layout.clone().with_daemon(daemon_name)?).with_hosting_epoch(self.hosting_epoch))
    }

    /// The daemon that has the session: this one, or else another on this root
    /// that it was moved to by name.
    pub fn for_session(&self, id: &str) -> Result<Self, String> {
        crate::session_name::validate_session_name(id)?;
        let earlier = crate::numbered_layout::before_import(&self.layout);
        let mut found: Vec<_> = earlier.into_iter().filter(|layout| layout.session_dir(id).is_dir()).map(Self::new).collect();
        if !found.is_empty() {
            let hosts = |service: &Self| service.inspect(id).is_ok();
            let index = if found.len() == 1 { 0 } else { found.iter().position(hosts).unwrap_or(0) };
            return Ok(found.swap_remove(index).with_hosting_epoch(self.hosting_epoch));
        }
        if self.layout.session_dir(id).is_dir() {
            return Ok(self.clone());
        }
        match self.daemon_owning_session(id) {
            Ok(owner) => self.with_daemon(owner.name),
            // While sessions move, the daemon knows where each is; only one it
            // does not have can be with a numbered process it has not met.
            Err(_) => {
                let numbered = self.numbered_beside().into_iter().find(|numbered| numbered.layout.session_dir(id).is_dir());
                Ok(numbered.filter(|_| self.inspect(id).is_err()).unwrap_or_else(|| self.clone()).with_hosting_epoch(self.hosting_epoch))
            }
        }
    }

    /// Processes of the previous release that run beside this daemon. The
    /// daemon answers for those it took over from. Others are there where a
    /// host went back to that release, until the next update.
    fn numbered_beside(&self) -> Vec<Self> {
        let numbered = crate::numbered_layout::not_absorbed(&self.layout).into_iter();
        numbered.filter(|layout| !daemon_control_is_unavailable(layout)).map(Self::new).collect()
    }

    /// Where to attach to the session, creating it if nothing runs it.
    pub fn for_attach(&self, id: &str) -> Result<Self, String> {
        let service = self.for_session(id)?;
        // A recording of a dead process is continued by the daemon.
        Ok(if daemon_control_is_unavailable(&service.layout) { self.clone() } else { service })
    }

    /// Refuse an id that nothing here has. While a daemon runs, it is the one
    /// to say so: a session's directory can be on its way between processes.
    fn require_session(&self, id: &str) -> Result<(), String> {
        if self.layout.session_dir(id).exists() || self.daemon_runs()? {
            return Ok(());
        }
        Err(format!("missing session {id}"))
    }

    /// Whether the daemon can be connected to. One that lets a client wait for
    /// that is neither here nor gone, which is an error.
    fn daemon_runs(&self) -> Result<bool, String> {
        match crate::session::connect_daemon(&self.layout) {
            Err(err) if err.kind() == std::io::ErrorKind::TimedOut => {
                Err(RequestError::connecting(self.layout.socket_path().display(), &err).into())
            }
            connected => Ok(connected.is_ok()),
        }
    }

    /// Move a live session to the daemon `to` names (Transfer). The source
    /// daemon runs the exchange; the session keeps running throughout.
    #[cfg(unix)]
    pub fn transfer(
        &self,
        id: &str,
        to: &SessionService,
        timeout: Option<Duration>,
    ) -> Result<cleat_protocol::protocol::TransferResult, String> {
        let timeout = timeout.unwrap_or(crate::transfer::DEFAULT_HANDSHAKE_TIMEOUT);
        deadline::allow(timeout);
        self.require_session(id)?;
        crate::session::ensure_daemon_started(&to.layout)?;
        let runtime_root = std::path::absolute(to.layout.root()).map_err(|err| format!("resolve target runtime root: {err}"))?;
        let request = http_uds::SessionTransferRequest {
            runtime_root: runtime_root.display().to_string(),
            daemon: to.layout.daemon_name().to_string(),
            // Only a daemon of the previous release asks.
            drop_incompatible: true,
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        };
        self.http_json(id, Method::POST, &format!("/sessions/{}/transfer", crate::session_name::path_segment(id)), &request)
    }

    pub fn layout_root(&self) -> &std::path::Path {
        self.layout.root()
    }

    /// Query only the running daemon, without starting one or negotiating packets.
    pub fn daemon_build_info(&self) -> Result<Option<cleat_protocol::build_info::BuildInfo>, String> {
        Ok(self.daemon_build_status()?.build)
    }

    /// For a look at several daemons, or one again and again: one that takes
    /// long over this is passed over.
    pub(crate) fn daemon_build_status(&self) -> Result<crate::build_info::DaemonBuildStatus, String> {
        let _limit = deadline::within(&format!("asking daemon {}", self.layout.daemon_name()), Duration::from_secs(2));
        self.ask_build_status()
    }

    /// For a verb that is about this daemon, which has all its time.
    pub(crate) fn ask_build_status(&self) -> Result<crate::build_info::DaemonBuildStatus, String> {
        let response = self.daemon_exchange(Method::GET, "/", &[])?;
        if response.status != StatusCode::OK {
            return Err(http_error_message(response));
        }
        let status: crate::build_info::DaemonBuildStatus =
            serde_json::from_slice(&response.body).map_err(|err| format!("parse daemon build status: {err}"))?;
        Ok(status)
    }

    /// Update the daemon to this build: start a process that takes its address,
    /// and have it take over every session of the processes before it. The same
    /// call finishes an update that left sessions behind.
    pub fn handover(&self, drop_incompatible: bool) -> Result<HandoverReport, String> {
        let _update = self.layout.lock_update()?;
        // Finish an update whose new process died, if that is what is left.
        crate::session::connect_daemon(&self.layout).map_err(|err| format!("connect daemon: {err}"))?;
        let before = self.ask_build_status()?;
        let installed = crate::build_info::current();
        if installed.git_sha.is_none() {
            return Err("installed client has no git SHA; rebuild with revision metadata before updating".into());
        }
        let is_installed = |status: &crate::build_info::DaemonBuildStatus| {
            status
                .build
                .as_ref()
                .is_some_and(|build| build.git_sha == installed.git_sha && build.protocol_version == installed.protocol_version)
        };
        // Only a process of this layout reports its number.
        let replaced = before.pid.is_none() || !is_installed(&before);
        if replaced {
            let successor = crate::platform::daemon::spawn_daemon_process(self.layout.root(), self.layout.daemon_name(), true)?;
            deadline::unsettled(true);
            self.wait_for_successor(before.pid, successor, is_installed)?;
        }
        let update = |drop_incompatible| -> Result<http_uds::UpdateReport, String> {
            let body = serde_json::to_vec(&http_uds::UpdateRequest { drop_incompatible }).map_err(|err| err.to_string())?;
            // The daemon answers when every move has ended, or at this limit.
            deadline::allow(crate::session::UPDATE_LIMIT);
            let response = self.daemon_exchange(Method::POST, "/update", &body)?;
            if response.status != StatusCode::OK {
                return Err(http_error_message(response));
            }
            serde_json::from_slice(&response.body).map_err(|err| format!("read the update's outcome: {err}"))
        };
        let report = update(drop_incompatible)?;
        // Sessions have moved: without the report, that is not known.
        deadline::unsettled(true);
        let after = self.ask_build_status()?;
        let name = self.layout.daemon_name();
        Ok(HandoverReport {
            changed: replaced || !report.moved.is_empty(),
            installed,
            old: HandoverProcess { name: name.into(), pid: before.pid, build: before.build, session_count: report.stayed.len() },
            current: HandoverProcess { name: name.into(), pid: after.pid, build: after.build, session_count: after.session_count },
            warning: (!report.warnings.is_empty()).then(|| report.warnings.join("; ")),
            moved: report.moved,
            stayed: report
                .stayed
                .into_iter()
                .map(|stayed| HandoverStayed { session_id: stayed.session_id, reason: stayed.reason })
                .collect(),
        })
    }

    fn wait_for_successor(
        &self,
        before: Option<u32>,
        mut successor: crate::platform::daemon::Spawned,
        is_installed: impl Fn(&crate::build_info::DaemonBuildStatus) -> bool,
    ) -> Result<(), String> {
        const LIMIT: Duration = Duration::from_secs(30);
        let name = self.layout.daemon_name();
        let deadline = Instant::now() + LIMIT;
        loop {
            let ended = successor.has_ended();
            let status = self.daemon_build_status();
            if status.as_ref().is_ok_and(|status| status.pid.is_some() && status.pid != before && is_installed(status)) {
                return Ok(());
            }
            deadline::remaining().map_err(|err| err.to_string())?;
            if ended {
                return Err(format!("the new process of daemon {name} did not start; the one before it still serves"));
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "the new process of daemon {name} has not answered within {} seconds; it moves the sessions when it runs. Run this again to see how that went",
                    LIMIT.as_secs()
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn daemon_exchange(&self, method: Method, path: &str, body: &[u8]) -> Result<http_uds::HttpResponse, String> {
        let changes = deadline::changes(&method, path);
        let mut tries = 1;
        let response = loop {
            let mut stream =
                try_connect_session_stream(&self.layout.socket_path()).map(Bounded).map_err(|err| format!("connect daemon: {err}"))?;
            if changes {
                deadline::unsettled(true);
            }
            let answer = match http_uds::write_request(&mut stream, method.clone(), path, body) {
                Ok(()) => http_uds::read_response(&mut stream).map_err(|err| ("read daemon response", err)),
                Err(err) => Err(("write daemon request", err)),
            };
            match answer {
                Ok(response) => break response,
                // A daemon that was held up may close a connection unanswered.
                Err((_, err)) if !changes && http_uds::was_cut(&err) && tries < http_uds::TRIES => tries += 1,
                Err((step, err)) => return Err(format!("{step}: {err}")),
            }
        };
        if changes {
            deadline::unsettled(false);
        }
        Ok(response)
    }

    pub fn discover_daemons(&self) -> Vec<DaemonCoordinates> {
        let mut roots = discoverable_runtime_roots();
        roots.push(self.layout.root().to_path_buf());
        roots.sort();
        roots.dedup();

        let mut daemons = Vec::new();
        for root in roots {
            for name in daemon_names(&root).unwrap_or_default() {
                let layout = RuntimeLayout::new(root.clone()).with_daemon(name.clone()).expect("validated daemon");
                let status = Self::new(layout.clone()).daemon_build_status();
                daemons.push(DaemonCoordinates {
                    name,
                    runtime_root: root.clone(),
                    alive: status.is_ok(),
                    drain_state: status.as_ref().map_or_else(|_| crate::build_info::serving_state(), |status| status.drain_state.clone()),
                    build: status.ok().and_then(|status| status.build).or_else(|| {
                        std::fs::read(layout.daemon_dir().join("build.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    }),
                });
            }
        }
        daemons.sort_by(|left, right| left.runtime_root.cmp(&right.runtime_root).then_with(|| left.name.cmp(&right.name)));
        daemons.dedup();
        daemons
    }

    pub fn session_dir(&self, id: &str) -> std::path::PathBuf {
        self.layout.session_dir(id)
    }

    pub fn create(
        &self,
        name: Option<String>,
        vt_engine: Option<VtEngineKind>,
        cwd: Option<std::path::PathBuf>,
        cmd: Option<String>,
        record: bool,
    ) -> Result<SessionInfo, String> {
        self.create_with_size(name, vt_engine, cwd, cmd, record, TerminalSize::default())
    }

    pub fn create_with_size(
        &self,
        name: Option<String>,
        vt_engine: Option<VtEngineKind>,
        cwd: Option<std::path::PathBuf>,
        cmd: Option<String>,
        record: bool,
        initial_size: TerminalSize,
    ) -> Result<SessionInfo, String> {
        self.create_with_options(
            name,
            vt_engine,
            cwd,
            cmd,
            SessionStartOptions {
                record,
                initial_size,
                colors: cleat_protocol::vt::TerminalColors::default(),
                tags: Vec::new(),
                environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
                environment: Vec::new(),
                argv: None,
            },
        )
    }

    pub fn create_with_options(
        &self,
        name: Option<String>,
        vt_engine: Option<VtEngineKind>,
        cwd: Option<std::path::PathBuf>,
        cmd: Option<String>,
        options: SessionStartOptions,
    ) -> Result<SessionInfo, String> {
        let session = ensure_session_started(&self.layout, name, vt_engine, cwd, cmd, options)?;
        Ok(self.session_info_after_create(session))
    }

    pub fn create_with_options_in_running_daemon(
        &self,
        daemon: &DaemonInstance,
        name: Option<String>,
        vt_engine: Option<VtEngineKind>,
        cwd: Option<std::path::PathBuf>,
        cmd: Option<String>,
        options: SessionStartOptions,
    ) -> Result<SessionInfo, String> {
        if self.layout.daemon_name() != daemon.name() {
            return Err(format!("daemon {} does not match target {}", daemon.name, self.layout.daemon_name()));
        }
        let session = start_session_in_running_daemon(&self.layout, name, vt_engine, cwd, cmd, options)?;
        Ok(self.session_info_after_create(session))
    }

    fn session_info_after_create(&self, session: crate::runtime::SessionMetadata) -> SessionInfo {
        // If the daemon was already running, get real config via inspect.
        if let Ok(result) = self.inspect(&session.id) {
            return session_info_from_inspect(result, SessionStatus::Detached);
        }
        SessionInfo {
            id: session.id,
            vt_engine: session.vt_engine,
            vt_engine_status: crate::vt::vt_engine_status(session.vt_engine).to_string(),
            functional_vt_available: crate::vt::functional_vt_available(),
            cwd: session.cwd,
            cmd: session.cmd,
            argv: session.argv,
            tags: session.tags,
            status: SessionStatus::Detached,
            screen_activity: cleat_protocol::screen_activity::ScreenActivity::Stable,
            stable_since: None,
            last_output_at: None,
            controller: None,
            conpty: None,
            error: None,
            directory: None,
            draft_set_aside: false,
        }
    }

    pub fn list(&self) -> Result<Vec<SessionInfo>, String> {
        self.list_with_selectors(&[])
    }

    pub fn list_with_selectors(&self, selectors: &[String]) -> Result<Vec<SessionInfo>, String> {
        self.list_daemons(selectors, ListScope::Current)
    }

    pub fn list_all_with_selectors(&self, selectors: &[String]) -> Result<Vec<SessionInfo>, String> {
        self.list_daemons(selectors, ListScope::All)
    }

    pub fn daemon_owning_session(&self, id: &str) -> Result<DaemonInstance, String> {
        if !self.layout.root().exists() {
            return Err(format!("missing session {id}"));
        }
        let mut owners = Vec::new();
        let mut candidate_errors = Vec::new();
        for daemon_name in daemon_names(self.layout.root())? {
            let candidate = self.with_daemon(daemon_name.clone())?;
            // This daemon answers even for a session on its way between two of
            // its processes, whose directory may be missing for a moment.
            if (daemon_name != self.layout.daemon_name() && !candidate.session_dir(id).is_dir())
                || daemon_control_is_unavailable(&candidate.layout)
            {
                continue;
            }
            let path = format!("/sessions/{}", crate::session_name::path_segment(id));
            match candidate.http_request(id, Method::GET, &path, &()) {
                Ok(response) if response.status == StatusCode::OK => owners.push(DaemonInstance { name: daemon_name }),
                Ok(response) if response.status == StatusCode::NOT_FOUND => {}
                Ok(response) => candidate_errors.push(format!("{daemon_name}: {}", http_error_message(response))),
                Err(err) => candidate_errors.push(format!("{daemon_name}: {}", String::from(err))),
            }
        }

        match owners.as_slice() {
            [] if candidate_errors.is_empty() => Err(format!("missing session {id}")),
            [] => Err(format!("unable to resolve session {id}: {}", candidate_errors.join("; "))),
            [daemon] => Ok(daemon.clone()),
            _ => Err(format!(
                "session {id} exists in multiple daemons ({}); use --server to select the target daemon instead",
                owners.iter().map(|daemon| daemon.name.as_str()).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    fn list_daemons(&self, selectors: &[String], scope: ListScope) -> Result<Vec<SessionInfo>, String> {
        if !self.layout.root().exists() {
            return Ok(vec![]);
        }
        let names = match scope {
            ListScope::Current => vec![self.layout.daemon_name().to_string()],
            ListScope::All => daemon_names(self.layout.root())?,
        };
        let mut sessions = Vec::new();
        for daemon_name in names {
            let service = self.with_daemon(daemon_name)?;
            // A process that is replaced while it is asked no longer has every
            // session. The one the address leads to since then knows them all.
            sessions.extend(loop {
                let address = crate::numbered_layout::address(&service.layout);
                let listed = service.list_processes();
                if crate::numbered_layout::address(&service.layout) == address {
                    break listed?;
                }
            });
        }
        sessions.retain(|session| session_matches_selectors(session, selectors));
        sessions.sort_by(|a, b| (&a.id, a.error.is_some()).cmp(&(&b.id, b.error.is_some())));
        Ok(sessions)
    }

    fn list_processes(&self) -> Result<Vec<SessionInfo>, String> {
        let earlier = crate::numbered_layout::before_import(&self.layout);
        if earlier.is_empty() {
            return self.list_one_daemon();
        }
        let mut sessions = Vec::new();
        for layout in earlier {
            if daemon_control_is_unavailable(&layout) {
                let lost = recordings(&layout).unwrap_or_default().into_iter().filter(|(_, path)| !crate::numbered_layout::has_ended(path));
                sessions.extend(lost.map(|(id, path)| lost_session(id, path)));
            } else {
                sessions.extend(Self::new(layout).list_hosted()?);
            }
        }
        Ok(sessions)
    }

    fn list_hosted(&self) -> Result<Vec<SessionInfo>, String> {
        let listed: http_uds::SessionListResponse = self.http_json_daemon(Method::GET, "/sessions", &())?;
        Ok(self.hosted_sessions(listed))
    }

    /// What this numbered process has, asked of it even while the daemon
    /// answers in its place: nothing when it is gone. One that runs and does not
    /// answer fails the list: its sessions are not known to have ended.
    fn list_numbered(&self) -> Result<Vec<SessionInfo>, String> {
        let listed = self.daemon_exchange(Method::GET, "/sessions", &[]).and_then(json_body);
        match listed {
            Ok(listed) => Ok(self.hosted_sessions(listed)),
            Err(_) if daemon_control_is_unavailable(&self.layout) => Ok(Vec::new()),
            Err(err) => Err(format!("{}: {err}", self.layout.daemon_name())),
        }
    }

    fn hosted_sessions(&self, listed: http_uds::SessionListResponse) -> Vec<SessionInfo> {
        let info = |result: cleat_protocol::protocol::InspectResult| {
            let status = if has_controller_attachment(&result.attachments) { SessionStatus::Attached } else { SessionStatus::Detached };
            let directory = Some(self.layout.session_dir(&result.session.id));
            SessionInfo { directory, ..session_info_from_inspect(result, status) }
        };
        listed.sessions.into_iter().map(info).collect()
    }

    fn list_one_daemon(&self) -> Result<Vec<SessionInfo>, String> {
        if !self.layout.sessions_dir().is_dir() {
            return Ok(vec![]);
        }
        if daemon_control_is_unavailable(&self.layout) {
            if let Some(sessions) = sweep_dead_daemon_sessions(&self.layout)? {
                return Ok(sessions);
            }
            // An older process still runs without a newer one in front of it.
            crate::session::ensure_daemon_started(&self.layout)?;
        }
        // Read before the list is asked for: a session created since is not
        // taken for one that no process has.
        // The import empties numbered directories into the root, so in this
        // order a recording on its way is seen in one of them.
        let mut found = std::collections::BTreeMap::new();
        for numbered in crate::numbered_layout::not_absorbed(&self.layout) {
            for (id, path) in recordings(&numbered).unwrap_or_default() {
                found.entry(id).or_insert(path);
            }
        }
        found.extend(recordings(&self.layout)?);
        // Sessions only move into the daemon, so it is asked last: one that
        // moves meanwhile is in both lists, never in neither.
        let mut beside = Vec::new();
        for numbered in self.numbered_beside() {
            beside.extend(numbered.list_numbered()?);
        }
        let mut sessions = self.list_hosted()?;
        let mut hosted: std::collections::HashSet<_> = sessions.iter().map(|session| session.id.clone()).collect();
        sessions.extend(beside.into_iter().filter(|session| hosted.insert(session.id.clone())));
        // A session that ended is over. One whose process died under it is
        // reported as lost.
        let lost = found.into_iter().map(|(id, path)| {
            // It may have been moved into the root since.
            let path = if path.is_dir() { path } else { self.layout.session_dir(&id) };
            (id, path)
        });
        let lost = lost.filter(|(id, path)| {
            !hosted.contains(id) && crate::recreate::session_is_recreatable(path) && !crate::numbered_layout::has_ended(path)
        });
        sessions.extend(lost.map(|(id, path)| lost_session(id, path)));
        Ok(sessions)
    }

    /// Request termination through the daemon without waiting or local cleanup.
    pub(crate) fn request_end(&self, id: &str) -> Result<(), String> {
        // For daemon-attached handles: let DELETE reject sessions no longer
        // hosted here, rather than consulting local holder files as CLI kill does.
        let _limit = deadline::begin(format!("ending session {id}"), deadline::limit());
        self.http_no_content(id, Method::DELETE, &format!("/sessions/{}", crate::session_name::path_segment(id)), &())
    }

    pub fn kill(&self, id: &str) -> Result<(), String> {
        self.kill_with_purge(id, false)
    }

    pub fn kill_with_purge(&self, id: &str, purge: bool) -> Result<(), String> {
        self.require_session(id)?;
        if self.daemon_runs()? {
            let path = format!("/sessions/{}", crate::session_name::path_segment(id));
            let response = self.http_request(id, Method::DELETE, &path, &())?;
            match response.status {
                StatusCode::NO_CONTENT => {
                    // Asked to end, which is not to have ended.
                    deadline::unsettled(true);
                    self.wait_for_session_shutdown(id)?;
                }
                // What a dead session left behind.
                StatusCode::NOT_FOUND if self.layout.session_dir(id).exists() => {}
                _ => return Err(http_error_message(response)),
            }
            // The daemon owns normal exit cleanup. Never remove metadata or
            // recordings merely because termination was requested.
            if response.status == StatusCode::NO_CONTENT && !purge {
                return Ok(());
            }
        } else if sweep_dead_daemon_sessions(&self.layout)?.is_none() {
            return Err(format!("session {id} is with a process that nothing leads to; run cleat list, then try again"));
        }
        let directory = self.layout.session_dir(id);
        #[cfg(unix)]
        if crate::embedded_transfer::held_elsewhere(&directory) {
            return Err(format!("session {id} is hosted-elsewhere; its holder owns its lifetime"));
        }
        if purge || !crate::recreate::session_is_recreatable(&directory) {
            self.layout.remove_session(id)
        } else {
            self.remove_volatile_session_files(id);
            Ok(())
        }
    }

    fn wait_for_session_shutdown(&self, id: &str) -> Result<(), String> {
        // Allow the shared TERM→KILL path to finish before reporting success or
        // purging files that the live session may still be writing.
        let deadline = Instant::now() + crate::session::SESSION_TERMINATION_GRACE + Duration::from_secs(1);
        loop {
            // Shutdown polling must never auto-start the daemon it is waiting on.
            match self.http_request(id, Method::GET, &format!("/sessions/{}", crate::session_name::path_segment(id)), &()) {
                Ok(response) if response.status == StatusCode::OK => {}
                // Silence says nothing of the session.
                Err(RequestError::TimedOut(message)) => return Err(message),
                Ok(_) | Err(_) => return Ok(()),
            }
            if Instant::now() >= deadline {
                return Err(format!("session {id} did not shut down within the termination grace period"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn remove_volatile_session_files(&self, id: &str) {
        let _ = std::fs::remove_file(self.layout.foreground_path(id));
    }

    pub fn detach(&self, id: &str) -> Result<(), String> {
        self.require_session(id)?;

        self.http_no_content(id, Method::POST, &format!("/sessions/{}/detach", crate::session_name::path_segment(id)), &())
    }

    pub fn capture(&self, id: &str) -> Result<String, String> {
        self.require_session(id)?;

        let response: http_uds::ScreenResponse =
            self.http_json(id, Method::GET, &format!("/sessions/{}/screen", crate::session_name::path_segment(id)), &())?;
        Ok(response.text)
    }

    pub fn capture_slice_raw(&self, id: &str, start: StartBound, end: EndBound) -> Result<(String, SliceOutcome), String> {
        self.capture_slice_inner(id, start, end)
    }

    pub fn capture_slice_text(&self, id: &str, start: StartBound, end: EndBound) -> Result<(String, SliceOutcome), String> {
        // Today raw and text produce the same output; separation is for
        // future VT-rendered transcripts.
        self.capture_slice_inner(id, start, end)
    }

    /// Resolve start and end bounds into byte offsets in the cast file.
    /// Returns `(start_offset, end_offset, end_status)` where `end_status` is
    /// `Some(FallbackReason)` when a soft-ceiling bound fell back to EOF.
    ///
    /// Used by both `capture_slice_inner` (which then reads the byte range)
    /// and `replay` (which streams it).
    pub fn resolve_slice_range(
        &self,
        id: &str,
        start: StartBound,
        end: EndBound,
        cast_path: &std::path::Path,
    ) -> Result<(u64, u64, Option<FallbackReason>), String> {
        let start_offset = match start {
            StartBound::Offset(o) => o,
            StartBound::Marker(name) => self.resolve_marker(id, &name)?,
        };

        let held = crate::cast_reader::bounds(cast_path)?;
        let start_offset = held.held(start_offset)?;

        let (end_offset, end_status) = match end {
            EndBound::EndOfRecording => (held.end, None),
            EndBound::Offset(o) => {
                let o = held.held(o)?;
                if o < start_offset {
                    return Err(format!("end offset {o} precedes start offset {start_offset}"));
                }
                (o, None)
            }
            EndBound::Marker(name) => {
                let o = self.resolve_marker(id, &name)?;
                // Strict "after start" for named markers — equal-offset is
                // almost always a typo (e.g. `--since-marker m1 --until-marker m1`).
                // Raw offsets keep `<` (above) so `--since 0 --until 0` is a
                // legal empty slice.
                if o <= start_offset {
                    return Err(format!("marker '{name}' at offset {o} is not after start offset {start_offset}"));
                }
                (o, None)
            }
            EndBound::NextMarker => match self.resolve_next_marker_after(id, start_offset)? {
                Some(o) => (o, None),
                None => (held.end, Some(FallbackReason::NoMarkerAfterStart)),
            },
            EndBound::IdleGap(duration) => match crate::cast_reader::find_idle_gap_after(cast_path, start_offset, duration)? {
                Some(o) => (o, None),
                None => (held.end, Some(FallbackReason::NoIdleGap(duration))),
            },
        };

        Ok((start_offset, end_offset, end_status))
    }

    fn capture_slice_inner(&self, id: &str, start: StartBound, end: EndBound) -> Result<(String, SliceOutcome), String> {
        let cast_path = self.layout.session_dir(id).join(crate::recording::CAST_FILE_NAME);
        if !cast_path.exists() {
            return Err(format!("no recording for session {id}"));
        }

        let (start_offset, end_offset, end_status) = self.resolve_slice_range(id, start, end, &cast_path)?;

        let events = crate::cast_reader::read_output_between(&cast_path, start_offset, end_offset)?;
        let output: String = events.iter().map(|e| e.data.as_str()).collect();
        // Historical raw output is presentation, not a second status terminal.
        let header = crate::cast_reader::read_header(&cast_path)?;
        let output = if header.cleat.is_some_and(|meta| meta.engine == "passthrough") {
            output
        } else {
            String::from_utf8_lossy(&crate::status_output::StatusOutputFilter::default().push(output.as_bytes())).into_owned()
        };
        Ok((output, SliceOutcome { start_offset, end_offset, end_status }))
    }

    /// Acknowledge retained done/error results for a focus-aware client.
    pub fn acknowledge_program_status(&self, id: &str) -> Result<(), String> {
        self.http_no_content(
            id,
            Method::POST,
            &format!("/sessions/{}/input", crate::session_name::path_segment(id)),
            &http_uds::InputRequest::AcknowledgeProgramStatus,
        )
    }

    pub fn send_keys(&self, id: &str, bytes: &[u8]) -> Result<(), String> {
        self.require_session(id)?;

        self.http_no_content(
            id,
            Method::POST,
            &format!("/sessions/{}/keys", crate::session_name::path_segment(id)),
            &http_uds::KeysRequest { bytes: bytes.to_vec() },
        )
    }

    pub fn send_keys_with_mark(&self, id: &str, bytes: &[u8], marker_name: &str) -> Result<u64, String> {
        self.require_session(id)?;
        let response: http_uds::MarkResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/keys-with-mark", crate::session_name::path_segment(id)),
            &http_uds::KeysWithMarkRequest { bytes: bytes.to_vec(), marker_name: marker_name.to_string() },
        )?;
        Ok(response.offset)
    }

    pub(crate) fn send_transaction(
        &self,
        id: &str,
        input: &http_uds::InputRequest,
    ) -> Result<crate::host::submission::SendOutcome, crate::host::submission::SendError> {
        use crate::host::submission::{SendError, SendOutcome};
        if !self.layout.session_dir(id).exists() {
            return Err(format!("missing session {id}").into());
        }
        let response = self.http_request(
            id,
            Method::POST,
            &format!("/sessions/{}/input", crate::session_name::path_segment(id)),
            &input.transaction_body()?,
        );
        let response = response.map_err(String::from)?;
        if !response.status.is_success() {
            let status = response.status.as_u16();
            let mut error = serde_json::from_slice::<SendError>(&response.body).unwrap_or_else(|_| http_error_message(response).into());
            error.status = status;
            return Err(error);
        }
        let response: http_uds::SendResponse = serde_json::from_slice(&response.body).map_err(|e| SendError::from(e.to_string()))?;
        Ok(SendOutcome { marker_offset: response.marker_offset, already_submitted_at: response.already_submitted_at })
    }

    #[cfg(all(test, unix))]
    pub(crate) fn send_input(&self, id: &str, input: &http_uds::InputRequest) -> Result<(), String> {
        self.require_session(id)?;

        self.http_no_content(id, Method::POST, &format!("/sessions/{}/input", crate::session_name::path_segment(id)), input)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn send_paste_with_mark(&self, id: &str, text: &str, marker_name: &str) -> Result<u64, String> {
        self.require_session(id)?;

        let response: http_uds::MarkResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/paste-with-mark", crate::session_name::path_segment(id)),
            &http_uds::PasteWithMarkRequest { text: text.to_string(), marker_name: marker_name.to_string() },
        )?;
        Ok(response.offset)
    }

    pub fn attach(
        &self,
        name: Option<String>,
        vt_engine: Option<VtEngineKind>,
        cwd: Option<std::path::PathBuf>,
        cmd: Option<String>,
        no_create: bool,
        options: AttachOptions,
    ) -> Result<(SessionInfo, ForegroundAttach), AttachError> {
        let info = if no_create {
            let id = name.ok_or_else(|| "attach --no-create requires a session id".to_string())?;
            crate::session_name::validate_session_name(&id)?;
            self.require_session(&id)?;
            // inspect() may auto-start a daemon. An existing-only attachment
            // must neither start a replacement nor clean up retained state on
            // a connection, permission, protocol or session lookup failure.
            session_info_from_inspect(self.inspect_to_attach(&id)?, SessionStatus::Attached)
        } else {
            let session = start_session(
                &self.layout,
                name,
                vt_engine,
                cwd,
                cmd,
                SessionStartOptions { record: options.record, ..Default::default() },
                true,
            )?;
            // Get real config before taking the foreground slot.
            if let Ok(result) = self.inspect(&session.id) {
                session_info_from_inspect(result, SessionStatus::Attached)
            } else {
                SessionInfo {
                    id: session.id.clone(),
                    vt_engine: session.vt_engine,
                    vt_engine_status: crate::vt::vt_engine_status(session.vt_engine).to_string(),
                    functional_vt_available: crate::vt::functional_vt_available(),
                    cwd: session.cwd,
                    cmd: session.cmd,
                    argv: session.argv,
                    tags: session.tags,
                    status: SessionStatus::Attached,
                    screen_activity: cleat_protocol::screen_activity::ScreenActivity::Stable,
                    stable_since: None,
                    last_output_at: None,
                    controller: None,
                    conpty: None,
                    error: None,
                    directory: None,
                    draft_set_aside: false,
                }
            }
        };
        // Recording is part of setup, before observers can see the foreground
        // grant and act on it (including killing the session).
        if options.record {
            self.request_record(&info.id, http_uds::RecordRequest { enable: true, only_if_off: true })
                .map_err(RequestError::since_answered)?;
        }
        // Passthrough has no structured render surface, so it remains on the
        // legacy byte stream. Functional interactive terminals use packets.
        let attach = if info.vt_engine == VtEngineKind::Passthrough {
            attach_foreground(&self.layout, &info.id, options.identity, options.strict, options.take)?
        } else {
            attach_packet_foreground(
                &self.layout,
                &info.id,
                options.identity,
                cleat_protocol::packet::ChannelRole::Controller,
                options.strict,
                options.take,
            )?
        };
        Ok((info, attach))
    }

    /// The first answer that an attachment needs. A daemon that takes the
    /// question and goes away before it answers may have left the session live.
    fn inspect_to_attach(&self, id: &str) -> Result<cleat_protocol::protocol::InspectResult, AttachError> {
        let response = self.http_request(id, Method::GET, &format!("/sessions/{}", crate::session_name::path_segment(id)), &())?;
        Ok(json_body(response)?)
    }

    pub fn watch(&self, id: &str, identity: AttachmentIdentity) -> Result<ForegroundAttach, AttachError> {
        self.require_session(id)?;
        let vt_engine = self.inspect_to_attach(id)?.session.vt_engine;
        if vt_engine == VtEngineKind::Passthrough.as_str() {
            watch_foreground(&self.layout, id, identity)
        } else {
            attach_packet_foreground(&self.layout, id, identity, cleat_protocol::packet::ChannelRole::Watcher, false, false)
        }
    }

    pub fn connect_packets(
        &self,
        id: &str,
    ) -> Result<(cleat_protocol::packet::PacketClient<SessionStream>, cleat_protocol::packet::DirectorySnapshot), String> {
        self.require_session(id)?;
        self.connect_directory(&[]).and_then(|(client, directory)| {
            if directory.sessions.iter().any(|entry| entry.session_id == id) {
                Ok((client, directory))
            } else {
                Err(format!("session {id} was not present in packet directory"))
            }
        })
    }

    pub fn connect_directory(
        &self,
        selectors: &[String],
    ) -> Result<(cleat_protocol::packet::PacketClient<SessionStream>, cleat_protocol::packet::DirectorySnapshot), String> {
        let (client, directory, _) = self.connect_subscription(selectors, None, false, false)?;
        Ok((client, directory))
    }

    pub fn connect_activity(
        &self,
        selectors: &[String],
        stable_threshold: Duration,
    ) -> Result<(cleat_protocol::packet::PacketClient<SessionStream>, cleat_protocol::packet::ActivitySnapshot), String> {
        if stable_threshold.is_zero() {
            return Err("screen activity stability threshold must be greater than zero".to_string());
        }
        let stable_threshold_ms = u64::try_from(stable_threshold.as_millis())
            .map_err(|_| "screen activity stability threshold exceeds u64 milliseconds".to_string())?;
        if stable_threshold_ms == 0 {
            return Err("screen activity stability threshold must be at least one millisecond".to_string());
        }
        let (client, _, activity) = self.connect_subscription(selectors, Some(stable_threshold_ms), false, false)?;
        let activity = activity.ok_or_else(|| "packet stream did not send an activity snapshot".to_string())?;
        Ok((client, activity))
    }

    /// Subscribe to session-attributed store snapshots on the activity event path.
    /// An initial ProgramStatusChanged event is sent for every selected session.
    pub fn connect_program_status(&self, selectors: &[String]) -> Result<cleat_protocol::packet::PacketClient<SessionStream>, String> {
        let (client, _, _) = self.connect_subscription(selectors, None, true, false)?;
        Ok(client)
    }

    /// Subscribe to role changes and status snapshots, including their initial values.
    pub fn connect_recognizer(&self, selectors: &[String]) -> Result<cleat_protocol::packet::PacketClient<SessionStream>, String> {
        let (client, _, _) = self.connect_subscription(selectors, None, true, true)?;
        Ok(client)
    }

    fn connect_subscription(
        &self,
        selectors: &[String],
        screen_activity_stable_ms: Option<u64>,
        program_status: bool,
        recognizer_roles: bool,
    ) -> Result<
        (
            cleat_protocol::packet::PacketClient<SessionStream>,
            cleat_protocol::packet::DirectorySnapshot,
            Option<cleat_protocol::packet::ActivitySnapshot>,
        ),
        String,
    > {
        crate::session::ensure_daemon_started(&self.layout)?;

        let output_context = crate::output_admission::client_header()?;
        let (stream, directory) = crate::daemon_connection::connect_command_line(
            || connect_session_socket(&self.layout),
            &cleat_protocol::packet::PacketSubscribeRequest {
                recognizer_roles,
                program_status,
                selectors: selectors.to_vec(),
                screen_activity_stable_ms,
                virtual_placements: false,
                views: false,
                observations: false,
            },
            &output_context,
        )
        .map_err(HandshakeError::into_reason)?;
        let mut client = cleat_protocol::packet::PacketClient::new(Bounded(stream));
        let activity = if screen_activity_stable_ms.is_some() {
            let frame = client.read_frame().map_err(|err| format!("read packet activity snapshot: {err}"))?;
            if frame.channel != cleat_protocol::packet::CHANNEL_CONTROL
                || frame.msg_type != cleat_protocol::packet::MSG_CONTROL_ACTIVITY_SNAPSHOT
            {
                return Err("packet stream did not send an activity snapshot after the directory".to_string());
            }
            Some(
                frame
                    .decode::<cleat_protocol::packet::ActivitySnapshot>()
                    .map_err(|err| format!("decode packet activity snapshot: {err}"))?,
            )
        } else {
            None
        };
        Ok((client.map_stream(|stream| stream.0), directory, activity))
    }

    pub fn screen_query(&self, id: &str, select: Option<&str>, producer: &str, text_only: bool) -> Result<serde_json::Value, String> {
        let query = if text_only {
            String::new()
        } else {
            let mut query = format!("?tree=1&producer={}", crate::screen_query::encode(producer));
            if let Some(select) = select {
                query.push_str(&format!("&select={}", crate::screen_query::encode(select)));
            }
            query
        };
        self.http_json(id, Method::GET, &format!("/sessions/{}/screen{query}", crate::session_name::path_segment(id)), &())
    }

    pub fn inspect(&self, id: &str) -> Result<cleat_protocol::protocol::InspectResult, String> {
        self.require_session(id)?;
        self.http_json(id, Method::GET, &format!("/sessions/{}", crate::session_name::path_segment(id)), &())
    }

    pub fn update_tags(&self, id: &str, add: Vec<String>, remove: Vec<String>) -> Result<Vec<String>, String> {
        self.require_session(id)?;
        let response: http_uds::TagResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/tags", crate::session_name::path_segment(id)),
            &http_uds::TagRequest { add, remove },
        )?;
        Ok(response.tags)
    }

    /// Attach or replace the session's recognizer live; returns the new tags.
    pub fn set_recognizer(&self, id: &str, recognizer: &str) -> Result<Vec<String>, String> {
        self.require_session(id)?;
        let response: http_uds::TagResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/recognizer", crate::session_name::path_segment(id)),
            &http_uds::RecognizerRequest { id: recognizer.into() },
        )?;
        Ok(response.tags)
    }

    pub fn signal(&self, id: &str, signal: i32, target: crate::protocol::SignalTarget) -> Result<(), String> {
        self.require_session(id)?;
        self.http_no_content(
            id,
            Method::POST,
            &format!("/sessions/{}/signal", crate::session_name::path_segment(id)),
            &http_uds::SignalRequest { signal, target: signal_target_to_http(target) },
        )
    }

    pub fn mark(&self, id: &str) -> Result<u64, String> {
        self.mark_impl(id, None)
    }

    pub fn named_mark(&self, id: &str, name: &str) -> Result<u64, String> {
        self.mark_impl(id, Some(name))
    }

    fn mark_impl(&self, id: &str, name: Option<&str>) -> Result<u64, String> {
        self.require_session(id)?;
        let response: http_uds::MarkResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/mark", crate::session_name::path_segment(id)),
            &http_uds::MarkRequest { name: name.map(str::to_string) },
        )?;
        Ok(response.offset)
    }

    pub fn resolve_marker(&self, id: &str, name: &str) -> Result<u64, String> {
        self.require_session(id)?;
        let response: http_uds::MarkResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/resolve-marker", crate::session_name::path_segment(id)),
            &http_uds::ResolveMarkerRequest { name: name.to_string() },
        )?;
        Ok(response.offset)
    }

    pub fn resolve_next_marker_after(&self, id: &str, after: u64) -> Result<Option<u64>, String> {
        self.require_session(id)?;
        let response: http_uds::ResolveNextMarkerResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/resolve-next-marker", crate::session_name::path_segment(id)),
            &http_uds::ResolveNextMarkerRequest { after },
        )?;
        Ok(response.offset)
    }

    /// Start or resume a session's recording, or pause it and keep its history.
    pub fn record(&self, id: &str, enable: bool) -> Result<(), String> {
        self.request_record(id, http_uds::RecordRequest { enable, only_if_off: false }).map_err(Into::into)
    }

    /// Delete a session's recording and leave its program running. Nothing more is recorded until
    /// [`Self::record`], unless `restart`. Returns how many bytes were deleted.
    pub fn discard_recording(&self, id: &str, restart: bool) -> Result<u64, String> {
        self.require_session(id)?;
        let path = format!("/sessions/{}/record/discard", crate::session_name::path_segment(id));
        let response: http_uds::RecordDiscardResponse =
            self.http_json(id, Method::POST, &path, &http_uds::RecordDiscardRequest { restart })?;
        Ok(response.discarded_bytes)
    }

    fn request_record(&self, id: &str, request: http_uds::RecordRequest) -> Result<(), RequestError> {
        self.require_session(id)?;
        let path = format!("/sessions/{}/record", crate::session_name::path_segment(id));
        no_content(self.http_request(id, Method::POST, &path, &request)?).map_err(Into::into)
    }

    pub fn wait(
        &self,
        id: &str,
        conditions: Vec<crate::protocol::WaitCondition>,
        timeout_ms: u64,
    ) -> Result<(crate::protocol::WaitStatus, u64), String> {
        self.wait_with_condition(id, conditions, timeout_ms).map(|(status, elapsed, _)| (status, elapsed))
    }

    pub fn wait_with_condition(
        &self,
        id: &str,
        conditions: Vec<crate::protocol::WaitCondition>,
        timeout_ms: u64,
    ) -> Result<(crate::protocol::WaitStatus, u64, Option<serde_json::Value>), String> {
        deadline::allow(Duration::from_millis(timeout_ms));
        self.require_session(id)?;
        let conditions = conditions.into_iter().map(wait_condition_to_http).collect();
        let response: http_uds::WaitResultResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/wait", crate::session_name::path_segment(id)),
            &http_uds::WaitRequest { conditions, select: None, timeout_ms },
        )?;
        Ok((
            wait_status_from_http(response.status),
            response.elapsed_ms,
            response.condition.map(|condition| serde_json::to_value(condition).expect("wait condition")),
        ))
    }

    pub fn expect(&self, id: &str, text: &str, since_offset: u64, timeout_ms: u64) -> Result<(crate::protocol::WaitStatus, u64), String> {
        deadline::allow(Duration::from_millis(timeout_ms));
        self.require_session(id)?;
        let response: http_uds::WaitResultResponse = self.http_json(
            id,
            Method::POST,
            &format!("/sessions/{}/expect", crate::session_name::path_segment(id)),
            &http_uds::ExpectRequest { text: text.to_string(), since_offset, timeout_ms },
        )?;
        Ok((wait_status_from_http(response.status), response.elapsed_ms))
    }

    /// Serve in this process. With `replace`, take over from one that serves.
    pub fn serve(&self, replace: bool) -> Result<(), String> {
        run_session_daemon(self.layout.root(), self.layout.daemon_name(), replace)
    }

    fn http_json<T: serde::Serialize, R: DeserializeOwned>(&self, id: &str, method: Method, path: &str, body: &T) -> Result<R, String> {
        let response = self.http_request(id, method.clone(), path, body)?;
        json_body(response)
    }

    fn http_no_content<T: serde::Serialize>(&self, id: &str, method: Method, path: &str, body: &T) -> Result<(), String> {
        no_content(self.http_request(id, method, path, body)?)
    }

    fn http_json_daemon<T: serde::Serialize, R: DeserializeOwned>(&self, method: Method, path: &str, body: &T) -> Result<R, String> {
        json_body(self.http_request("", method, path, body)?)
    }

    /// Ask the daemon, and wait for its answer within the verb's time.
    fn http_request<T: serde::Serialize>(
        &self,
        id: &str,
        method: Method,
        path: &str,
        body: &T,
    ) -> Result<http_uds::HttpResponse, RequestError> {
        let body = if method == Method::GET || method == Method::DELETE {
            Vec::new()
        } else {
            serde_json::to_vec(body).map_err(|err| format!("serialize HTTP request: {err}"))?
        };
        let changes = deadline::changes(&method, path);
        crate::session::ask_newest(|| {
            let mut stream = match crate::session::connect_daemon(&self.layout) {
                Err(err) if !id.is_empty() && crate::session::is_unavailable(&err) => {
                    let message = format!("missing session {id}: no process serves daemon {}", self.layout.daemon_name());
                    return Err(RequestError::Unreached(message));
                }
                connected => connected.map(Bounded).map_err(|err| RequestError::connecting(self.layout.socket_path().display(), &err))?,
            };
            if changes {
                deadline::unsettled(true);
            }
            http_uds::write_request_with_epoch(&mut stream, method.clone(), path, &body, self.hosting_epoch)
                .map_err(|err| RequestError::asking("write HTTP request", &err))?;
            let response = http_uds::read_response(&mut stream).map_err(|err| RequestError::asking("read HTTP response", &err))?;
            if changes {
                deadline::unsettled(false);
            }
            Ok(response)
        })
    }
}

fn no_content(response: http_uds::HttpResponse) -> Result<(), String> {
    if response.status == StatusCode::NO_CONTENT {
        Ok(())
    } else {
        Err(http_error_message(response))
    }
}

/// The body of a successful answer, or the error of any other.
fn json_body<R: DeserializeOwned>(response: http_uds::HttpResponse) -> Result<R, String> {
    if response.status != StatusCode::OK {
        return Err(http_error_message(response));
    }
    serde_json::from_slice(&response.body).map_err(|err| format!("parse HTTP response: {err}"))
}

fn session_matches_selectors(session: &SessionInfo, selectors: &[String]) -> bool {
    selectors.iter().all(|selector| session.tags.contains(selector))
}

/// Every daemon on `root` by its one name.
fn daemon_names(root: &Path) -> Result<Vec<String>, String> {
    let entries = std::fs::read_dir(root).map_err(|err| format!("read runtime root {}: {err}", root.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("read runtime entry: {err}"))?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        // A leading dot marks the daemons' lock files and unfinished imports.
        if name.starts_with('.') {
            continue;
        }
        if RuntimeLayout::new(root.to_path_buf()).with_daemon(name.clone()).is_ok_and(|layout| layout.sessions_dir().is_dir()) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn daemon_control_is_unavailable(layout: &RuntimeLayout) -> bool {
    try_connect_session_stream(&layout.socket_path()).is_err_and(|err| crate::session::is_unavailable(&err))
}

/// Every session directory that holds a recording, by id.
fn recordings(layout: &RuntimeLayout) -> Result<Vec<(String, std::path::PathBuf)>, String> {
    let mut found = session_directories(layout)?;
    found.retain(|(_, path)| crate::recreate::session_is_recreatable(path));
    Ok(found)
}

fn session_directories(layout: &RuntimeLayout) -> Result<Vec<(String, std::path::PathBuf)>, String> {
    let failed = |err| format!("read daemon sessions directory {}: {err}", layout.sessions_dir().display());
    let mut found = Vec::new();
    for entry in std::fs::read_dir(layout.sessions_dir()).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        let id = path.file_name().and_then(|name| name.to_str()).and_then(crate::session_name::name_from_directory);
        if let Some(id) = id.filter(|_| path.is_dir()) {
            found.push((id, path));
        }
    }
    Ok(found)
}

/// Clean up after a daemon none of whose processes run, and list the sessions
/// they died under. `None` when one does run after all.
fn sweep_dead_daemon_sessions(layout: &RuntimeLayout) -> Result<Option<Vec<SessionInfo>>, String> {
    // No process of this daemon can start while its leftovers are removed.
    let _takeover = layout.lock_takeover()?;
    if !daemon_control_is_unavailable(layout) || crate::session::has_process(layout) {
        return Ok(None);
    }
    let mut sessions = Vec::new();
    for (id, path) in session_directories(layout)? {
        #[cfg(unix)]
        if crate::embedded_transfer::held_elsewhere(&path) {
            continue;
        }
        if !crate::recreate::session_is_recreatable(&path) {
            layout.remove_session(&id)?;
            continue;
        }
        let _ = std::fs::remove_file(layout.foreground_path(&id));
        if !crate::numbered_layout::has_ended(&path) {
            sessions.push(lost_session(id, path));
        }
    }
    remove_stale_daemon_file(layout.socket_path(), "socket")?;
    remove_stale_daemon_file(layout.daemon_pid_path(), "pid")?;
    Ok(Some(sessions))
}

/// A recording whose session no process has.
fn lost_session(id: String, directory: std::path::PathBuf) -> SessionInfo {
    SessionInfo {
        id,
        vt_engine: crate::vt::default_vt_engine_kind(),
        vt_engine_status: String::new(),
        functional_vt_available: false,
        cwd: None,
        cmd: None,
        argv: None,
        tags: Vec::new(),
        status: SessionStatus::Detached,
        screen_activity: cleat_protocol::screen_activity::ScreenActivity::Stable,
        stable_since: None,
        last_output_at: None,
        controller: None,
        conpty: None,
        error: Some("the process that hosted it is gone; session is recreatable".into()),
        directory: Some(directory),
        draft_set_aside: false,
    }
}

fn remove_stale_daemon_file(path: std::path::PathBuf, label: &str) -> Result<(), String> {
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("remove stale daemon {label} {}: {err}", path.display())),
    }
}

/// Resolve start and end bounds into byte offsets against a cast file without
/// going through the daemon. Marker-based bounds are rejected; the CLI is
/// expected to prevent these combinations via clap's `conflicts_with = "path"`
/// on the marker flags.
///
/// Mirrors [`SessionService::resolve_slice_range`] for path-based callers.
pub fn resolve_range_for_path(
    cast_path: &std::path::Path,
    start: StartBound,
    end: EndBound,
) -> Result<(u64, u64, Option<FallbackReason>), String> {
    let start_offset = match start {
        StartBound::Offset(o) => o,
        StartBound::Marker(_) => {
            return Err("path-based replay does not support marker start bounds".to_string());
        }
    };

    let held = crate::cast_reader::bounds(cast_path)?;
    let start_offset = held.held(start_offset)?;

    let (end_offset, end_status) = match end {
        EndBound::EndOfRecording => (held.end, None),
        EndBound::Offset(o) => {
            let o = held.held(o)?;
            if o < start_offset {
                return Err(format!("end offset {o} precedes start offset {start_offset}"));
            }
            (o, None)
        }
        EndBound::Marker(_) | EndBound::NextMarker => {
            return Err("path-based replay does not support marker end bounds".to_string());
        }
        EndBound::IdleGap(duration) => match crate::cast_reader::find_idle_gap_after(cast_path, start_offset, duration)? {
            Some(o) => (o, None),
            None => (held.end, Some(FallbackReason::NoIdleGap(duration))),
        },
    };

    Ok((start_offset, end_offset, end_status))
}

fn parse_vt_engine_kind(s: &str) -> VtEngineKind {
    match s {
        "ghostty" => VtEngineKind::Ghostty,
        _ => VtEngineKind::Passthrough,
    }
}

fn session_info_from_inspect(result: cleat_protocol::protocol::InspectResult, status: SessionStatus) -> SessionInfo {
    SessionInfo {
        id: result.session.id,
        vt_engine: parse_vt_engine_kind(&result.session.vt_engine),
        vt_engine_status: result.session.vt_engine_status,
        functional_vt_available: result.session.functional_vt_available,
        cwd: result.session.cwd,
        cmd: result.session.cmd,
        argv: result.session.argv,
        tags: result.session.tags,
        status,
        screen_activity: result.screen_activity,
        stable_since: result.stable_since,
        last_output_at: result.last_output_at,
        controller: controller_identity(&result.attachments),
        conpty: result.session.conpty,
        error: None,
        directory: None,
        draft_set_aside: result.draft_set_aside,
    }
}

fn has_controller_attachment(attachments: &[cleat_protocol::protocol::AttachmentInspect]) -> bool {
    attachments.iter().any(|attachment| attachment.role == "controller")
}

fn controller_identity(attachments: &[cleat_protocol::protocol::AttachmentInspect]) -> Option<AttachmentIdentity> {
    attachments.iter().find(|attachment| attachment.role == "controller").map(|attachment| attachment.identity.clone())
}

fn signal_target_to_http(target: crate::protocol::SignalTarget) -> http_uds::SignalTargetRequest {
    match target {
        crate::protocol::SignalTarget::Foreground => http_uds::SignalTargetRequest::Foreground,
        crate::protocol::SignalTarget::Leader => http_uds::SignalTargetRequest::Leader,
        crate::protocol::SignalTarget::Tree => http_uds::SignalTargetRequest::Tree,
    }
}

pub(crate) fn wait_condition_to_http(condition: crate::protocol::WaitCondition) -> http_uds::WaitConditionRequest {
    match condition {
        crate::protocol::WaitCondition::Select { select } => http_uds::WaitConditionRequest::Select { select },
        crate::protocol::WaitCondition::ProgramState { states } => http_uds::WaitConditionRequest::ProgramState { states },
        crate::protocol::WaitCondition::OutputIdle { quiet_ms } => http_uds::WaitConditionRequest::OutputIdle { quiet_ms },
        crate::protocol::WaitCondition::TextMatch { text } => http_uds::WaitConditionRequest::TextMatch { text },
        crate::protocol::WaitCondition::ScreenStable { stable_ms } => http_uds::WaitConditionRequest::ScreenStable { stable_ms },
    }
}

fn wait_status_from_http(status: http_uds::WaitStatusResponse) -> crate::protocol::WaitStatus {
    match status {
        http_uds::WaitStatusResponse::Ready => crate::protocol::WaitStatus::Ready,
        http_uds::WaitStatusResponse::Timeout => crate::protocol::WaitStatus::Timeout,
        http_uds::WaitStatusResponse::SessionGone => crate::protocol::WaitStatus::SessionGone,
    }
}

fn http_error_message(response: http_uds::HttpResponse) -> String {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response.body) {
        if value.get("error").is_some_and(|error| error.is_object()) {
            return value.to_string();
        }
        if let Some(message) = value.get("error").and_then(|value| value.as_str()) {
            return message.to_string();
        }
    }
    format!("HTTP request returned {}", response.status)
}

fn connect_session_socket(layout: &RuntimeLayout) -> Result<SessionStream, String> {
    crate::session::connect_daemon(layout).map_err(|err| format!("connect {}: {err}", layout.socket_path().display()))
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        fs,
        os::unix::net::{UnixListener, UnixStream},
        path::Path,
        process::Command,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use super::SessionService;
    use crate::{
        http_uds::{self, read_http_request_for_test},
        protocol::{WaitCondition, WaitStatus},
        runtime::RuntimeLayout,
        session::{daemon_pid_path, session_socket_path},
    };

    fn create_test_session_dir(root: &Path, id: &str) -> std::path::PathBuf {
        let layout = RuntimeLayout::new(root.to_path_buf());
        layout.ensure_daemon_dirs().expect("create daemon dirs");
        let session_dir = layout.session_dir(id);
        fs::create_dir_all(&session_dir).expect("create session dir");
        session_dir
    }

    /// Whether the peer connected only to see that something listens.
    fn is_probe(stream: &UnixStream) -> bool {
        use std::os::fd::AsRawFd;
        let mut byte = 0u8;
        // SAFETY: the one byte written to is live for the call.
        (unsafe { libc::recv(stream.as_raw_fd(), (&raw mut byte).cast(), 1, libc::MSG_PEEK) }) == 0
    }

    fn accept_request(listener: &UnixListener) -> UnixStream {
        loop {
            let (stream, _) = listener.accept().expect("accept connection");
            if !is_probe(&stream) {
                return stream;
            }
        }
    }

    #[test]
    fn kill_does_not_signal_unrelated_process_from_stale_pid_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let mut child = Command::new("sleep").arg("30").spawn().expect("spawn sleep");
        fs::write(daemon_pid_path(temp.path(), "alpha"), child.id().to_string()).expect("write pid");

        service.kill("alpha").expect("kill session");

        thread::sleep(Duration::from_millis(50));
        assert!(child.try_wait().expect("try_wait").is_none(), "unrelated process should still be alive");

        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn send_keys_missing_session_is_an_error() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));

        let err = service.send_keys("missing", b"hello").expect_err("missing session should error");

        assert!(err.contains("missing"));
    }

    #[test]
    fn send_keys_posts_http_request_to_session_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("write response");
        });

        service.send_keys("alpha", b"hello\r").expect("send keys");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert!(request.starts_with("POST /sessions/alpha/keys HTTP/1.1\r\n"), "{request}");
        assert!(request.ends_with(r#"{"bytes":[104,101,108,108,111,13]}"#), "{request}");
    }

    #[test]
    fn send_input_posts_http_request_to_session_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("write response");
        });

        service.send_input("alpha", &http_uds::InputRequest::Paste { text: "hello".to_string() }).expect("send input");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert!(request.starts_with("POST /sessions/alpha/input HTTP/1.1\r\n"), "{request}");
        assert!(request.ends_with(r#"{"kind":"paste","text":"hello"}"#), "{request}");
    }

    #[test]
    fn send_paste_with_mark_posts_http_request_to_session_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"offset\":42}",
                )
                .expect("write response");
        });

        let offset = service.send_paste_with_mark("alpha", "hello", "m1").expect("send paste with mark");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert_eq!(offset, 42);
        assert!(request.starts_with("POST /sessions/alpha/paste-with-mark HTTP/1.1\r\n"), "{request}");
        assert!(request.ends_with(r#"{"text":"hello","marker_name":"m1"}"#), "{request}");
    }

    #[test]
    fn kill_requests_termination_over_http_without_removing_session_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let mut stream = accept_request(&listener);
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("write response");
        });

        service.kill("alpha").expect("kill session");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert!(request.starts_with("DELETE /sessions/alpha HTTP/1.1\r\n"), "{request}");
        assert!(session_dir.exists(), "kill should leave normal exit cleanup to the daemon");
    }

    #[test]
    fn kill_timeout_returns_error_without_purging_live_session_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let session_dir = create_test_session_dir(temp.path(), "alpha");
        let cast = session_dir.join(crate::recording::CAST_FILE_NAME);
        fs::write(&cast, b"retained recording").unwrap();
        let listener = UnixListener::bind(session_socket_path(temp.path(), "alpha")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let (stop, stopped) = mpsc::channel();
        let daemon = thread::spawn(move || {
            let live: cleat_protocol::protocol::InspectResult = serde_json::from_value(serde_json::json!({
                "session": {"id": "alpha", "state": "detached", "vt_engine": "passthrough"},
                "terminal": {"rows": 24, "cols": 80},
                "process": {"leader_pid": 1},
                "attachments": [],
                "recording": {"active": true, "bytes_written": 18, "markers": {}}
            }))
            .unwrap();
            while let Err(mpsc::TryRecvError::Empty) = stopped.try_recv() {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(err) => panic!("accept: {err}"),
                };
                if is_probe(&stream) {
                    continue;
                }
                let request = read_http_request_for_test(&mut stream);
                if request.starts_with("DELETE ") {
                    http_uds::write_no_content(&mut stream).unwrap();
                } else {
                    assert!(request.starts_with("GET /sessions/alpha HTTP/1.1"), "{request}");
                    http_uds::write_json(&mut stream, http::StatusCode::OK, &live).unwrap();
                }
            }
        });

        let result = service.kill_with_purge("alpha", true);
        stop.send(()).unwrap();
        daemon.join().unwrap();
        assert_eq!(result.unwrap_err(), "session alpha did not shut down within the termination grace period");
        assert_eq!(fs::read(cast).unwrap(), b"retained recording", "timeout must not purge a live session");
    }

    #[test]
    fn kill_purge_preserved_recording_without_socket_returns_promptly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let session_dir = create_test_session_dir(temp.path(), "alpha");
        fs::write(session_dir.join(crate::recording::CAST_FILE_NAME), b"{\"version\":3}\n").expect("write cast");

        let started = Instant::now();
        service.kill_with_purge("alpha", true).expect("purge preserved recording");

        assert!(started.elapsed() < Duration::from_secs(1), "purge should not wait for a missing socket");
        assert!(!session_dir.exists(), "purge should remove the preserved recording directory");
    }

    #[test]
    fn listing_a_dead_daemon_starts_nothing_and_keeps_recordings() {
        let temp = tempfile::tempdir().expect("tempdir");
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let kept_dir = create_test_session_dir(temp.path(), "kept");
        let discarded_dir = create_test_session_dir(temp.path(), "discarded");
        fs::write(kept_dir.join(crate::recording::CAST_FILE_NAME), b"{\"version\":3}\n").expect("write cast");
        fs::write(layout.foreground_path("kept"), b"12345").expect("write foreground marker");
        fs::write(layout.daemon_pid_path(), "999999999").expect("write stale pid");

        let service = SessionService::new(layout.clone());
        let sessions = service.list_all_with_selectors(&[]).expect("list all");

        assert_eq!(sessions.iter().map(|session| session.id.as_str()).collect::<Vec<_>>(), ["kept"]);
        assert!(sessions[0].error.as_deref().is_some_and(|error| error.contains("recreatable")), "{sessions:?}");
        assert!(kept_dir.join(crate::recording::CAST_FILE_NAME).exists(), "recording should remain");
        assert!(!discarded_dir.exists(), "a session without a recording has nothing to return to");
        assert!(!layout.daemon_pid_path().exists() && !layout.socket_path().exists(), "no daemon runs");
    }

    #[test]
    fn list_without_sessions_does_not_start_a_daemon() {
        let temp = tempfile::tempdir().expect("tempdir");
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let service = SessionService::new(layout.clone());

        assert!(service.list().expect("list empty runtime").is_empty());
        assert!(!layout.daemon_dir().exists(), "empty list should not create a daemon directory");
    }

    #[test]
    fn list_http_error_from_reachable_daemon_does_not_sweep_sessions() {
        let temp = tempfile::tempdir().expect("tempdir");
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let kept_dir = create_test_session_dir(temp.path(), "kept");
        let discarded_dir = create_test_session_dir(temp.path(), "discarded");
        fs::write(kept_dir.join(crate::recording::CAST_FILE_NAME), b"{\"version\":3}\n").expect("write cast");
        fs::write(layout.daemon_pid_path(), std::process::id().to_string()).expect("write pid");

        let listener = UnixListener::bind(layout.socket_path()).expect("bind socket");
        let reader = thread::spawn(move || {
            use std::io::Write;

            let mut stream = accept_request(&listener);
            let _request = read_http_request_for_test(&mut stream);
            stream
                .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\noops")
                .expect("write error response");
            listener
        });

        let service = SessionService::new(layout.clone());
        let err = service.list_all_with_selectors(&[]).expect_err("live daemon HTTP error should propagate");

        let _listener = reader.join().expect("join reader");
        assert!(err.contains("500 Internal Server Error"), "{err}");
        assert!(kept_dir.exists(), "recreatable session should remain");
        assert!(discarded_dir.exists(), "non-recreatable live session should not be swept");
        assert!(layout.socket_path().exists(), "daemon socket should remain reachable");
        assert!(layout.daemon_pid_path().exists(), "daemon pid should remain");
    }

    /// A daemon, and beside it a process that a host started when it went back
    /// to the previous release, with a recorded session in its directory.
    fn daemon_with_a_numbered_process(root: &Path) -> (RuntimeLayout, UnixListener, UnixListener) {
        let layout = RuntimeLayout::new(root.to_path_buf());
        layout.ensure_daemon_dirs().unwrap();
        let session = root.join("default@1/sessions/crew");
        fs::create_dir_all(&session).unwrap();
        fs::write(session.join(crate::recording::CAST_FILE_NAME), "{\"version\":3}\n").unwrap();
        let daemon = UnixListener::bind(layout.socket_path()).unwrap();
        (layout, daemon, UnixListener::bind(root.join("default@1/socket")).unwrap())
    }

    fn inspected(id: &str) -> cleat_protocol::protocol::InspectResult {
        serde_json::from_value(serde_json::json!({
            "session": { "id": id, "state": "running", "vt_engine": "passthrough" },
            "terminal": { "cols": 80, "rows": 24 },
            "process": { "leader_pid": 1, "foreground_pgid": null },
            "attachments": [],
            "recording": { "active": true, "bytes_written": 0, "markers": {} },
        }))
        .unwrap()
    }

    /// Answer every list with the ids `hosted` gives at that moment.
    fn answer_lists(listener: UnixListener, hosted: impl Fn() -> Vec<&'static str> + Send + 'static) {
        thread::spawn(move || loop {
            let mut stream = accept_request(&listener);
            let request = read_http_request_for_test(&mut stream);
            let _ = if request.starts_with("GET /sessions ") {
                let sessions = hosted().into_iter().map(inspected).collect();
                http_uds::write_json(&mut stream, http::StatusCode::OK, &http_uds::SessionListResponse { sessions })
            } else {
                http_uds::write_json(&mut stream, http::StatusCode::OK, &serde_json::json!({ "drain_state": "serving" }))
            };
        });
    }

    // It runs, and does not say what it has. That is not the end of its session.
    #[test]
    fn a_list_fails_when_a_numbered_process_does_not_answer() {
        let temp = tempfile::tempdir().unwrap();
        let (layout, daemon, numbered) = daemon_with_a_numbered_process(temp.path());
        answer_lists(daemon, Vec::new);
        thread::spawn(move || numbered.incoming().for_each(drop));
        let listed = SessionService::new(layout).list();
        assert!(listed.is_err(), "{listed:?}");
    }

    // The next update moves its session into the daemon. Here that happens as
    // soon as either of the two has been asked.
    #[test]
    fn a_list_has_a_session_that_leaves_a_numbered_process_meanwhile() {
        use std::sync::{
            atomic::{AtomicBool, Ordering::SeqCst},
            Arc,
        };
        let temp = tempfile::tempdir().unwrap();
        let (layout, daemon, numbered) = daemon_with_a_numbered_process(temp.path());
        let moved = Arc::new(AtomicBool::new(false));
        let has = |here_once_moved: bool| {
            let moved = Arc::clone(&moved);
            move || if moved.swap(true, SeqCst) == here_once_moved { vec!["crew"] } else { Vec::new() }
        };
        answer_lists(daemon, has(true));
        answer_lists(numbered, has(false));
        let listed = SessionService::new(layout).list().unwrap();
        assert_eq!(listed.iter().map(|session| (session.id.as_str(), &session.error)).collect::<Vec<_>>(), [("crew", &None)]);
    }

    #[test]
    fn detach_posts_http_request_to_session_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("write response");
        });

        service.detach("alpha").expect("detach");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert!(request.starts_with("POST /sessions/alpha/detach HTTP/1.1\r\n"), "{request}");
    }

    #[test]
    fn wait_posts_http_request_to_session_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 34\r\nConnection: close\r\n\r\n{\"status\":\"ready\",\"elapsed_ms\":42}",
                )
                .expect("write response");
        });

        let result = service
            .wait("alpha", vec![WaitCondition::OutputIdle { quiet_ms: 250 }, WaitCondition::ScreenStable { stable_ms: 750 }], 5000)
            .expect("wait");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert_eq!(result, (WaitStatus::Ready, 42));
        assert!(request.starts_with("POST /sessions/alpha/wait HTTP/1.1\r\n"), "{request}");
        assert!(
            request.ends_with(
                r#"{"conditions":[{"kind":"output_idle","quiet_ms":250},{"kind":"screen_stable","stable_ms":750}],"timeout_ms":5000}"#
            ),
            "{request}"
        );
    }

    #[test]
    fn expect_posts_http_request_to_session_socket() {
        let temp = tempfile::tempdir().expect("tempdir");
        let service = SessionService::new(RuntimeLayout::new(temp.path().to_path_buf()));
        let _session_dir = create_test_session_dir(temp.path(), "alpha");

        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 37\r\nConnection: close\r\n\r\n{\"status\":\"timeout\",\"elapsed_ms\":500}",
                )
                .expect("write response");
        });

        let result = service.expect("alpha", "DONE", 123, 500).expect("expect");
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert_eq!(result, (WaitStatus::Timeout, 500));
        assert!(request.starts_with("POST /sessions/alpha/expect HTTP/1.1\r\n"), "{request}");
        assert!(request.ends_with(r#"{"text":"DONE","since_offset":123,"timeout_ms":500}"#), "{request}");
    }
}

#[cfg(test)]
#[path = "server_handover_tests.rs"]
mod handover_tests;
