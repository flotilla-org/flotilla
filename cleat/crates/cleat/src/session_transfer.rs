//! The daemon side of Transfer (issue #254): releasing a hosted session to
//! another daemon and adopting one from it. The exchange itself runs on
//! workers (`crate::transfer`); this module is the servicing loop's half,
//! which only ever polls channels and performs bounded local work.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use http::StatusCode;

use super::{
    announce_seat_state, broadcast_directory_remove, broadcast_directory_upsert, default_vt_engine, directory_entry_for_session,
    inspect_hosted_session, sync_packet_geometry, HostedSession, PacketClient, PendingHttpRequest,
};
use cleat_protocol::{
    message::DaemonMessage,
    packet::{ChannelRole, ControlError, DirectoryEntry},
    protocol::{InspectResult, TransferResult},
};

use crate::{
    child_observation::ChildObserver,
    host::actor::SessionActor,
    http_uds,
    platform::{ipc::SessionStream, pty::PtyChild},
    runtime::{RuntimeLayout, SessionMetadata},
    session_runtime::{AdoptedSession, SessionRuntime},
    transfer::{self, AdoptionOffer, CommitOutcome, HandshakeFailure, SourceDecision, SourceEvent},
    transfer_manifest::{FdManifestEntry, FdRole, FdTransferManifest, MANIFEST_VERSION, MIN_SUPPORTED_VERSION},
};

/// Daemon-wide Transfer state, owned by the servicing loop.
pub(super) struct TransferHub {
    outgoing: Vec<OutgoingTransfer>,
    offers_tx: Sender<AdoptionOffer>,
    offers_rx: Receiver<AdoptionOffer>,
    commits_tx: Sender<CommitOutcome>,
    commits_rx: Receiver<CommitOutcome>,
    pending_adoptions: HashMap<String, PendingAdoption>,
    /// Offers of a session whose last offer has not ended here yet: its source
    /// gave up on that one and tries again. They wait for that end.
    early_offers: Vec<AdoptionOffer>,
    /// Requests held back until an adoption ends, and those that one released.
    waiting: Vec<PendingHttpRequest>,
    pub(super) released: Vec<PendingHttpRequest>,
    /// Highest hosting epoch this daemon has seen per session id. An adoption
    /// must exceed it, so a stale or replayed manifest can never win.
    seen_epochs: HashMap<String, u64>,
    held: HashMap<String, HeldSession>,
    /// Ids another process of this daemon is handing over. Their directories
    /// are already in place.
    pub(super) expected: HashSet<String>,
    /// Ids a process of the previous release has lent out. It cannot hand the
    /// record over, so the session's return is an adoption of a new one here.
    pub(super) lent: HashSet<String>,
    /// The newer process that has been offered `held`, until it accepts.
    handing: Option<UnixStream>,
}

/// A session lent to another program, which returns or ends it over `holder`.
/// Only its record is here; the address stays taken for it.
pub(super) struct HeldSession {
    /// As last seen here, with the state `hosted-elsewhere`.
    pub record: InspectResult,
    pub holder: UnixStream,
}

impl HeldSession {
    pub(super) fn message(&self) -> String {
        format!("session {} is hosted elsewhere: {} holds it", self.record.session.id, holder_name(&self.holder))
    }

    pub(super) fn entry(&self) -> DirectoryEntry {
        DirectoryEntry {
            session_id: self.record.session.id.clone(),
            tags: self.record.session.tags.clone(),
            state: self.record.session.state.clone(),
            controller_count: 0,
            watcher_count: 0,
            controller: None,
            recreatable: false,
            cols: self.record.terminal.cols,
            rows: self.record.terminal.rows,
            epoch: None,
            protocol: cleat_protocol::packet::PROTOCOL_VERSION,
        }
    }
}

/// The program at the other end of a holder's connection.
fn holder_name(holder: &UnixStream) -> String {
    #[cfg(target_os = "linux")]
    let pid = nix::sys::socket::getsockopt(holder, nix::sys::socket::sockopt::PeerCredentials).ok().map(|peer| peer.pid());
    #[cfg(target_os = "macos")]
    let pid = nix::sys::socket::getsockopt(holder, nix::sys::socket::sockopt::LocalPeerPid).ok();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let pid: Option<i32> = {
        let _ = holder;
        None
    };
    pid.and_then(|pid| Some(format!("{} (pid {pid})", crate::platform::process::process_name(pid)?)))
        .unwrap_or_else(|| "another program".to_string())
}

struct OutgoingTransfer {
    session_id: String,
    response: SessionStream,
    target: RuntimeLayout,
    /// Both ends are processes of one daemon.
    same_daemon: bool,
    deadline: Instant,
    events: Receiver<SourceEvent>,
    decisions: Option<Sender<SourceDecision>>,
    phase: OutgoingPhase,
    dropped_clients: Vec<String>,
    embedded: bool,
}

enum OutgoingPhase {
    Probing,
    Handshaking,
    /// Committed here; waiting for the target to publish the session before
    /// attachments are closed.
    Committing(Box<Committed>),
}

struct Committed {
    result: TransferResult,
    since: Instant,
    released: HostedSession,
}

struct PendingAdoption {
    hosted: HostedSession,
    stream: UnixStream,
    epoch: u64,
    created_dir: bool,
}

impl TransferHub {
    pub(super) fn new() -> Self {
        let (offers_tx, offers_rx) = mpsc::channel();
        let (commits_tx, commits_rx) = mpsc::channel();
        Self {
            outgoing: Vec::new(),
            offers_tx,
            offers_rx,
            commits_tx,
            commits_rx,
            pending_adoptions: HashMap::new(),
            early_offers: Vec::new(),
            waiting: Vec::new(),
            released: Vec::new(),
            seen_epochs: HashMap::new(),
            held: HashMap::new(),
            expected: HashSet::new(),
            lent: HashSet::new(),
            handing: None,
        }
    }

    pub(super) fn note_epoch(&mut self, id: &str, epoch: u64) {
        let seen = self.seen_epochs.entry(id.to_string()).or_insert(epoch);
        *seen = (*seen).max(epoch);
    }

    pub(super) fn busy(&self) -> bool {
        !self.outgoing.is_empty() || !self.pending_adoptions.is_empty() || !self.held.is_empty()
    }

    pub(super) fn held(&self, id: &str) -> Option<&HeldSession> {
        self.held.get(id)
    }

    pub(super) fn all_held(&self) -> impl Iterator<Item = &HeldSession> {
        self.held.values()
    }

    /// Record a session its previous process had lent out.
    pub(super) fn hold(&mut self, held: HeldSession) {
        let id = held.record.session.id.clone();
        self.note_epoch(&id, held.record.hosting_epoch);
        self.held.insert(id, held);
    }

    /// Offer a newer process of this daemon the records of the sessions lent to
    /// other programs, each with the connection its holder will use. They stay
    /// here until it accepts.
    pub(super) fn hand_over_held(&mut self, mut stream: UnixStream) -> Result<(), String> {
        http_uds::write_transfer_switching_protocols(&mut stream).map_err(|err| format!("answer the newer process: {err}"))?;
        let count = u32::try_from(self.held.len()).map_err(|err| err.to_string())?;
        stream.write_all(&count.to_be_bytes()).map_err(|err| format!("offer lent sessions: {err}"))?;
        for held in self.held.values() {
            crate::fd_transfer::send_descriptors(&stream, &[held.holder.as_fd()])?;
            let record = serde_json::to_vec(&held.record).map_err(|err| err.to_string())?;
            let length = u32::try_from(record.len()).map_err(|err| err.to_string())?;
            stream.write_all(&[&length.to_be_bytes()[..], &record].concat()).map_err(|err| format!("offer lent sessions: {err}"))?;
        }
        stream.set_nonblocking(true).map_err(|err| err.to_string())?;
        self.handing = Some(stream);
        Ok(())
    }

    /// Whether a session that `listed` lacks has left its old process and is
    /// about to be this one's.
    pub(super) fn adopting_unlisted(&self, layout: &RuntimeLayout, listed: &HashSet<&str>) -> bool {
        self.pending_adoptions.iter().any(|(id, pending)| {
            !listed.contains(id.as_str()) && crate::hosting_epoch::read(&layout.session_dir(id)).is_ok_and(|epoch| epoch == pending.epoch)
        })
    }

    /// Hold a request back until an adoption that is under way ends.
    pub(super) fn park(&mut self, request: PendingHttpRequest) {
        self.waiting.push(request);
    }

    pub(super) fn transfer_pending(&self, id: &str) -> bool {
        self.pending_adoptions.contains_key(id) || self.outgoing.iter().any(|transfer| transfer.session_id == id)
    }

    /// Accept a `cleat-transfer/1` connection: the transport receive runs on a
    /// worker; the servicing loop sees only its validated result.
    pub(super) fn accept_incoming(&self, stream: UnixStream, embedded: bool) {
        let offers = self.offers_tx.clone();
        let spawned = thread::Builder::new()
            .name("cleat-transfer-in".into())
            .spawn(move || transfer::run_adoption_receiver_from(stream, offers, embedded));
        if let Err(err) = spawned {
            eprintln!("cleat: failed to spawn transfer receiver: {err}");
        }
    }

    /// Start releasing `id` to `target`. The session is frozen from here until
    /// the transfer commits or fails.
    pub(super) fn start_outgoing(
        &mut self,
        hosted: &mut HostedSession,
        response: SessionStream,
        target: RuntimeLayout,
        same_daemon: bool,
        timeout: Duration,
    ) {
        let (events_tx, events) = mpsc::channel();
        let (decisions, decisions_rx) = mpsc::channel();
        let deadline = Instant::now() + timeout;
        let socket = target.socket_path();
        let spawned = thread::Builder::new()
            .name(format!("cleat-transfer-out:{}", hosted.metadata.id))
            .spawn(move || transfer::run_source_worker(socket, deadline, events_tx, decisions_rx));
        let mut transfer = OutgoingTransfer {
            session_id: hosted.metadata.id.clone(),
            response,
            target,
            same_daemon,
            deadline,
            events,
            decisions: Some(decisions),
            phase: OutgoingPhase::Probing,
            dropped_clients: Vec::new(),
            embedded: false,
        };
        if let Err(err) = spawned {
            transfer.respond_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("start transfer worker: {err}"));
            return;
        }
        hosted.transferring = true;
        self.outgoing.push(transfer);
    }

    pub(super) fn start_embedded(&mut self, hosted: &mut HostedSession, response: SessionStream, target: RuntimeLayout) {
        let (events_tx, events) = mpsc::channel();
        let (decisions, decisions_rx) = mpsc::channel();
        let deadline = Instant::now() + transfer::DEFAULT_HANDSHAKE_TIMEOUT;
        let worker = match response.try_clone() {
            Ok(stream) => stream,
            Err(_) => return,
        };
        if thread::Builder::new()
            .name("cleat-release-embedded".into())
            .spawn(move || {
                transfer::run_embedded_source_worker(worker, deadline, events_tx, decisions_rx);
            })
            .is_err()
        {
            return;
        }
        hosted.transferring = true;
        self.outgoing.push(OutgoingTransfer {
            session_id: hosted.metadata.id.clone(),
            response,
            target,
            same_daemon: false,
            deadline,
            events,
            decisions: Some(decisions),
            phase: OutgoingPhase::Probing,
            dropped_clients: Vec::new(),
            embedded: true,
        });
    }

    /// One servicing pass: outgoing transfers and incoming adoptions. Never
    /// blocks on a peer.
    pub(super) fn service(
        &mut self,
        layout: &RuntimeLayout,
        sessions: &mut HashMap<String, HostedSession>,
        packet_clients: &mut Vec<PacketClient>,
    ) -> Result<bool, String> {
        let mut did_work = false;
        if let Some(stream) = &mut self.handing {
            let mut byte = [0];
            match stream.read(&mut byte) {
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                answer => {
                    did_work = true;
                    self.handing = None;
                    if matches!(answer, Ok(1)) {
                        for id in std::mem::take(&mut self.held).into_keys() {
                            broadcast_directory_remove(&id, packet_clients)?;
                        }
                    }
                }
            }
        }
        let ended: Vec<_> = self
            .held
            .iter()
            .filter(|(_, held)| {
                let mut byte = [0];
                !matches!((&held.holder).read(&mut byte), Err(err) if err.kind() == std::io::ErrorKind::WouldBlock)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            self.held.remove(&id);
            super::cleanup_exited_session(layout, &id, true);
            broadcast_directory_remove(&id, packet_clients)?;
            did_work = true;
        }
        let mut index = 0;
        while index < self.outgoing.len() {
            match self.service_outgoing(index, layout, sessions, packet_clients)? {
                Some(worked) => {
                    did_work |= worked;
                    index += 1;
                }
                None => {
                    did_work = true;
                    self.outgoing.swap_remove(index);
                }
            }
        }
        while let Ok((id, outcome)) = self.commits_rx.try_recv() {
            did_work = true;
            self.finish_adoption(layout, sessions, packet_clients, &id, outcome)?;
        }
        let mut offers = std::mem::take(&mut self.early_offers);
        let early = offers.len();
        offers.extend(self.offers_rx.try_iter());
        did_work |= offers.len() > early;
        for offer in offers {
            if self.pending_adoptions.contains_key(&offer.received.manifest.session.id) {
                self.early_offers.push(offer);
            } else {
                self.consider_offer(layout, sessions, offer);
            }
        }
        Ok(did_work)
    }

    /// `None` when the transfer is finished and must be dropped.
    fn service_outgoing(
        &mut self,
        index: usize,
        layout: &RuntimeLayout,
        sessions: &mut HashMap<String, HostedSession>,
        packet_clients: &mut Vec<PacketClient>,
    ) -> Result<Option<bool>, String> {
        let id = self.outgoing[index].session_id.clone();
        let event = match self.outgoing[index].events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                if matches!(self.outgoing[index].phase, OutgoingPhase::Committing(_)) {
                    Some(SourceEvent::Committed {
                        moved: Ok(()),
                        confirmed: Err("transfer worker stopped before the target confirmed".into()),
                    })
                } else {
                    Some(SourceEvent::Handshake(Err(HandshakeFailure::Failed("transfer worker stopped".into()))))
                }
            }
        };
        let transfer = &mut self.outgoing[index];
        if let OutgoingPhase::Committing(committed) = &mut transfer.phase {
            match event {
                Some(SourceEvent::Committed { moved, confirmed }) => {
                    if let Err(err) = moved {
                        eprintln!("transfer of {id}: {err}");
                        committed.result.warning = Some(err);
                    }
                    if let Err(err) = confirmed {
                        eprintln!("transfer of {id}: committed, but the target did not confirm: {err}");
                    }
                }
                _ if committed.since.elapsed() >= transfer::COMMITTED_WAIT => {
                    eprintln!("transfer of {id}: committed, but the target did not confirm in time");
                }
                _ => return Ok(Some(false)),
            }
            let OutgoingPhase::Committing(committed) = std::mem::replace(&mut transfer.phase, OutgoingPhase::Probing) else {
                unreachable!("phase matched above");
            };
            let Committed { result, mut released, .. } = *committed;
            // The target now hosts the session: attachments end here.
            release_transferred_session(&mut released, transfer.same_daemon, &result.address, packet_clients)?;
            if transfer.embedded {
                let mut record = inspect_hosted_session(&released, &[])?;
                record.session.state = "hosted-elsewhere".into();
                record.hosting_epoch = result.hosting_epoch;
                let holder = transfer.response.try_clone().map_err(|err| err.to_string())?;
                holder.set_nonblocking(true).map_err(|err| err.to_string())?;
                let held = HeldSession { record, holder };
                broadcast_directory_upsert(held.entry(), packet_clients)?;
                self.held.insert(id, held);
            } else {
                drop(released);
                transfer.respond(StatusCode::OK, &result);
            }
            return Ok(None);
        }
        let Some(hosted) = sessions.get_mut(&id) else {
            transfer.respond_error(StatusCode::CONFLICT, &format!("session {id} exited during the transfer"));
            return Ok(None);
        };
        let Some(event) = event else {
            if Instant::now() < transfer.deadline {
                return Ok(Some(false));
            }
            // Target slow or stalled: keep everything, never destroy (#8).
            let message = format!(
                "transfer of session {id} to daemon:{} timed out before the target was ready; the session was left in place",
                transfer.target.daemon_name()
            );
            abort_outgoing(hosted, transfer, packet_clients, layout, StatusCode::GATEWAY_TIMEOUT, &message);
            return Ok(None);
        };
        match event {
            SourceEvent::Probed(Err(err)) => {
                abort_outgoing(hosted, transfer, packet_clients, layout, StatusCode::BAD_GATEWAY, &err);
                Ok(None)
            }
            SourceEvent::Probed(Ok(())) => match prepare_outgoing(hosted, transfer, packet_clients) {
                Ok(()) => Ok(Some(true)),
                Err((status, message)) => {
                    abort_outgoing(hosted, transfer, packet_clients, layout, status, &message);
                    Ok(None)
                }
            },
            SourceEvent::Handshake(Err(failure)) => {
                let status = match failure {
                    HandshakeFailure::Refused(_) => StatusCode::CONFLICT,
                    HandshakeFailure::Failed(_) => StatusCode::BAD_GATEWAY,
                };
                abort_outgoing(hosted, transfer, packet_clients, layout, status, failure.message());
                Ok(None)
            }
            SourceEvent::Handshake(Ok(())) => {
                if Instant::now() >= transfer.deadline {
                    let message = format!("transfer of session {id} became ready after its deadline; the session was left in place");
                    abort_outgoing(hosted, transfer, packet_clients, layout, StatusCode::GATEWAY_TIMEOUT, &message);
                    return Ok(None);
                }
                self.commit_outgoing(index, layout, sessions, packet_clients)
            }
            SourceEvent::Committed { .. } => Ok(Some(false)),
        }
    }

    /// READY arrived: commit. Order matters: stop reading the PTY (tail),
    /// advance the epoch, mark the recording and give up the child. The worker
    /// then moves the directory and sends COMMIT; attachments are closed once
    /// the target confirms it hosts the session. Only a definitive epoch
    /// failure still aborts; after that the transfer is committed (ruling on
    /// #253).
    fn commit_outgoing(
        &mut self,
        index: usize,
        layout: &RuntimeLayout,
        sessions: &mut HashMap<String, HostedSession>,
        packet_clients: &mut Vec<PacketClient>,
    ) -> Result<Option<bool>, String> {
        let transfer = &mut self.outgoing[index];
        let id = transfer.session_id.clone();
        let hosted = sessions.get_mut(&id).expect("checked by caller");
        if !matches!(transfer.phase, OutgoingPhase::Handshaking) {
            abort_outgoing(hosted, transfer, packet_clients, layout, StatusCode::INTERNAL_SERVER_ERROR, "transfer ready out of order");
            return Ok(None);
        }
        let tail = match hosted.actor.release_transfer() {
            Ok(tail) => tail,
            // The target took so long that more was printed than a move carries.
            // Another try starts from the screen as it is then.
            Err(err) => {
                abort_outgoing(hosted, transfer, packet_clients, layout, StatusCode::BAD_GATEWAY, &err);
                return Ok(None);
            }
        };
        let session_dir = layout.session_dir(&id);
        let expected = hosted.hosting_epoch.saturating_add(1);
        let epoch = match crate::hosting_epoch::increment(&session_dir) {
            Ok(epoch) => epoch,
            Err(err) => match crate::hosting_epoch::read(&session_dir) {
                Ok(epoch) if epoch == expected => {
                    eprintln!("transfer of {id}: epoch sync after rename was ambiguous ({err}); treating as committed");
                    epoch
                }
                _ => {
                    let message =
                        format!("transfer of session {id} could not advance its hosting epoch: {err}; the session was left in place");
                    abort_outgoing(hosted, transfer, packet_clients, layout, StatusCode::INTERNAL_SERVER_ERROR, &message);
                    return Ok(None);
                }
            },
        };
        if epoch != expected {
            eprintln!("transfer of {id}: hosting epoch advanced to {epoch}, expected {expected}");
        }
        let address = if transfer.embedded { "embedded".into() } else { format!("daemon:{}", transfer.target.daemon_name()) };
        if let Err(err) = hosted.actor.commit_transfer(epoch, address.clone()) {
            // Committed regardless.
            eprintln!("transfer of {id}: releasing the session actor failed after commit: {err}");
        }
        // Hosted no more: nothing here reaches its PTY. Its channels stay open
        // (ignored) until the target confirms.
        let Some(released) = sessions.remove(&id) else {
            unreachable!("session checked above");
        };
        broadcast_directory_remove(&id, packet_clients)?;
        let dropped_clients = std::mem::take(&mut transfer.dropped_clients);
        transfer.phase = OutgoingPhase::Committing(Box::new(Committed {
            result: TransferResult { session_id: id.clone(), address, hosting_epoch: epoch, dropped_clients, warning: None },
            since: Instant::now(),
            released,
        }));
        if let Some(decisions) = &transfer.decisions {
            let relocation =
                transfer::Relocation { source: layout.session_dir(&id), target: transfer.target.clone(), session_id: id.clone() };
            let _ = decisions.send(SourceDecision::Commit { tail, relocation: (!transfer.embedded).then_some(relocation) });
        }
        self.note_epoch(&id, epoch);
        Ok(Some(true))
    }

    /// Validate an offer and build its runtime (not yet reading the PTY), then
    /// reply READY; or refuse it. The transport already checked the envelope.
    fn consider_offer(&mut self, layout: &RuntimeLayout, sessions: &HashMap<String, HostedSession>, offer: AdoptionOffer) {
        let AdoptionOffer { received, mut stream, embedded } = offer;
        let id = received.manifest.session.id.clone();
        let epoch = received.manifest.hosting_epoch;
        let returning = embedded && self.held.contains_key(&id);
        let mut created_dir = false;
        let adopted = self.validate_offer(layout, sessions, &received.manifest, returning).and_then(|()| {
            if embedded && !returning {
                crate::numbered_layout::unlink_session(layout, &id);
                fs::create_dir(layout.session_dir(&id)).map_err(|err| err.to_string())?;
                created_dir = true;
            }
            let (manifest, fds) = received.commit();
            adopt_session(layout, manifest, fds, created_dir)
        });
        let hosted = match adopted {
            Ok(hosted) => hosted,
            Err(reason) => {
                if created_dir {
                    let _ = fs::remove_dir_all(layout.session_dir(&id));
                }
                let _ = transfer::write_refusal(&mut stream, &reason);
                return;
            }
        };
        if let Err(err) = transfer::write_ready(&mut stream) {
            eprintln!("transfer of {id}: could not reply ready: {err}");
            if created_dir {
                let _ = fs::remove_dir_all(layout.session_dir(&id));
            }
            return;
        }
        let commit_stream = match stream.try_clone() {
            Ok(commit_stream) => commit_stream,
            Err(err) => {
                eprintln!("transfer of {id}: {err}");
                if created_dir {
                    let _ = fs::remove_dir_all(layout.session_dir(&id));
                }
                return;
            }
        };
        let outcomes = self.commits_tx.clone();
        let session_id = id.clone();
        if let Err(err) = thread::Builder::new()
            .name(format!("cleat-transfer-commit:{id}"))
            .spawn(move || transfer::run_commit_receiver(commit_stream, session_id, outcomes))
        {
            eprintln!("transfer of {id}: failed to spawn commit receiver: {err}");
            if created_dir {
                let _ = fs::remove_dir_all(layout.session_dir(&id));
            }
            return;
        }
        self.pending_adoptions.insert(id, PendingAdoption { hosted, stream, epoch, created_dir });
    }

    fn validate_offer(
        &self,
        layout: &RuntimeLayout,
        sessions: &HashMap<String, HostedSession>,
        manifest: &FdTransferManifest,
        returning: bool,
    ) -> Result<(), String> {
        maybe_refuse_adoption_for_test(&manifest.session.id)?;
        let id = &manifest.session.id;
        crate::session_name::validate_session_name(id)?;
        if sessions.contains_key(id) || (self.held.contains_key(id) && !returning) {
            return Err(format!("session {id} is already live on this daemon"));
        }
        if layout.session_dir(id).exists() && !returning && !self.expected.contains(id) && !self.lent.contains(id) {
            return Err(format!("this daemon retains state for session {id}; purge it (cleat kill --purge) before transferring here"));
        }
        if let Some(seen) = self.seen_epochs.get(id) {
            if manifest.hosting_epoch <= *seen {
                return Err(format!("hosting epoch {} for session {id} is not newer than epoch {seen} seen here", manifest.hosting_epoch));
            }
        }
        let engine = manifest.session.vt_engine;
        if manifest.replay_snapshot.engine != engine.as_str() {
            return Err(format!(
                "replay snapshot engine {} does not match session engine {}",
                manifest.replay_snapshot.engine,
                engine.as_str()
            ));
        }
        crate::vt::ensure_available(engine)
    }

    fn finish_adoption(
        &mut self,
        layout: &RuntimeLayout,
        sessions: &mut HashMap<String, HostedSession>,
        packet_clients: &mut Vec<PacketClient>,
        id: &str,
        outcome: Result<Option<Vec<u8>>, String>,
    ) -> Result<(), String> {
        let Some(mut pending) = self.pending_adoptions.remove(id) else {
            return Ok(());
        };
        self.released.append(&mut self.waiting);
        let session_dir = layout.session_dir(id);
        let tail = match outcome {
            Ok(Some(tail)) => tail,
            outcome => {
                // The commit frame never arrived. If the source got as far as
                // moving the directory at the new epoch it has committed:
                // adopt without the tail rather than strand the session.
                let committed = session_dir.is_dir() && crate::hosting_epoch::read(&session_dir).ok() == Some(pending.epoch);
                if !committed {
                    if pending.created_dir {
                        let _ = fs::remove_dir_all(&session_dir);
                    }
                    if let Err(err) = outcome {
                        eprintln!("transfer of {id} abandoned before commit: {err}");
                    }
                    return Ok(());
                }
                eprintln!("transfer of {id}: commit frame lost after the source committed; adopting without its output tail");
                Vec::new()
            }
        };
        if let Err(err) = fs::write(session_dir.join(crate::hosting_epoch::EPOCH_FILE_NAME), format!("{}\n", pending.epoch)) {
            eprintln!("persist adopted epoch for {id}: {err}");
        }
        if let Err(err) = pending.hosted.actor.resume_adopted(tail) {
            eprintln!("transfer of {id}: adoption failed at commit: {err}");
            return Ok(());
        }
        if !session_dir.is_dir() {
            // The source could not move its directory; keep the layout
            // invariant that a live session has one, at the adopted epoch.
            let _ = fs::create_dir_all(&session_dir);
            let _ = fs::write(session_dir.join(crate::hosting_epoch::EPOCH_FILE_NAME), format!("{}\n", pending.epoch));
        }
        self.held.remove(id);
        self.note_epoch(id, pending.epoch);
        let _ = transfer::write_committed(&mut pending.stream);
        let entry = directory_entry_for_session(layout, &pending.hosted, packet_clients)?;
        sessions.insert(id.to_string(), pending.hosted);
        broadcast_directory_upsert(entry, packet_clients)
    }
}

/// Ask an older process for the sessions it has lent out. `None` when there are
/// none. A byte written to the returned stream accepts them.
pub(super) fn take_held(socket: &std::path::Path) -> Result<Option<(Vec<HeldSession>, UnixStream)>, String> {
    let failed = |err: std::io::Error| err.to_string();
    let mut stream = UnixStream::connect(socket).map_err(failed)?;
    // No limit, on this thread that only follows the process: it may be stopped,
    // and is asked for these only once.
    http_uds::write_request(&mut stream, http::Method::POST, "/held-sessions", &[]).map_err(failed)?;
    let response = http_uds::read_transfer_response_head(&mut stream).map_err(failed)?;
    if response.status != StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!("HTTP {}", response.status));
    }
    let read_length = |stream: &mut UnixStream| -> Result<usize, String> {
        let mut length = [0; 4];
        stream.read_exact(&mut length).map_err(failed)?;
        Ok(u32::from_be_bytes(length) as usize)
    };
    let count = read_length(&mut stream)?;
    let mut records = Vec::new();
    for _ in 0..count {
        let descriptor = crate::fd_transfer::receive_descriptors(&stream)?.1.pop().ok_or("a lent session came without its holder")?;
        let mut record = vec![0; read_length(&mut stream)?];
        stream.read_exact(&mut record).map_err(failed)?;
        let holder = UnixStream::from(descriptor);
        holder.set_nonblocking(true).map_err(failed)?;
        records.push(HeldSession { record: serde_json::from_slice(&record).map_err(|err| err.to_string())?, holder });
    }
    Ok((!records.is_empty()).then_some((records, stream)))
}

impl OutgoingTransfer {
    fn respond<T: serde::Serialize>(&mut self, status: StatusCode, value: &T) {
        let _ = http_uds::write_json(&mut self.response, status, value);
    }

    fn respond_error(&mut self, status: StatusCode, message: &str) {
        if self.embedded {
            let _ = transfer::write_refusal(&mut self.response, message);
        } else {
            let _ = http_uds::write_error(&mut self.response, status, message);
        }
    }
}

/// The clients attached to `hosted` that a move ends. One within the daemon
/// ends only viewers of the plain stream: the others ask for the session again.
fn ended_clients(hosted: &HostedSession, packet_clients: &[PacketClient], same_daemon: bool) -> Vec<String> {
    let mut attached = Vec::new();
    for client in packet_clients.iter().filter(|client| !client.dead && !same_daemon) {
        for channel in client.channels.values().filter(|channel| channel.session_id == hosted.metadata.id) {
            attached.extend(channel.views.values().map(|view| describe_client(&channel.identity, view.role)));
        }
    }
    attached.extend(hosted.active_client.iter().map(|client| describe_client(&client.identity, ChannelRole::Controller)));
    attached.extend(hosted.watchers.iter().map(|client| describe_client(&client.identity, ChannelRole::Watcher)));
    attached
}

fn prepare_outgoing(
    hosted: &mut HostedSession,
    transfer: &mut OutgoingTransfer,
    packet_clients: &[PacketClient],
) -> Result<(), (StatusCode, String)> {
    transfer.dropped_clients = ended_clients(hosted, packet_clients, transfer.same_daemon);

    let source = hosted.actor.prepare_transfer().map_err(|err| (StatusCode::CONFLICT, err))?;
    let mut fds: Vec<OwnedFd> = vec![source.pty_master];
    let mut roles = vec![FdRole::pty_master()];
    if let Some(recording) = source.recording {
        fds.push(recording.into());
        roles.push(FdRole::recording());
    }
    #[cfg(target_os = "linux")]
    match crate::child_observation::pidfd_open(source.child_pid) {
        Ok(pidfd) => {
            fds.push(pidfd);
            roles.push(FdRole::pidfd());
        }
        Err(err) => eprintln!("transfer of {}: no pidfd for the child ({err}); the adopter observes it by pid", hosted.metadata.id),
    }
    let version = test_manifest_version().unwrap_or(MANIFEST_VERSION);
    let manifest = FdTransferManifest {
        version,
        min_supported_version: MIN_SUPPORTED_VERSION.min(version),
        fds: roles.into_iter().enumerate().map(|(index, role)| FdManifestEntry { index, role }).collect(),
        session: source.session,
        size: source.size,
        cell_pixel_size: source.cell_pixel_size,
        child_pid: source.child_pid,
        // The epoch the adopter will hold once this host commits.
        hosting_epoch: source.hosting_epoch.saturating_add(1),
        replay_snapshot: source.replay_snapshot,
        markers: source.markers,
        submitted_keys: source.submitted_keys,
        set_aside_drafts: source.set_aside_drafts,
        recording_paused: source.recording_paused,
        controller_input_history: source.controller_input_history,
        program_status: source.program_status,
        program_reported: source.program_reported,
    };
    let Some(decisions) = &transfer.decisions else {
        let _ = hosted.actor.abort_transfer();
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "transfer worker is gone".into()));
    };
    if decisions.send(SourceDecision::Proceed { manifest: Box::new(manifest), fds }).is_err() {
        let _ = hosted.actor.abort_transfer();
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "transfer worker stopped".into()));
    }
    transfer.phase = OutgoingPhase::Handshaking;
    Ok(())
}

fn describe_client(identity: &cleat_protocol::protocol::AttachmentIdentity, role: ChannelRole) -> String {
    let role = match role {
        ChannelRole::Controller => "controller",
        ChannelRole::Watcher => "watcher",
    };
    format!("{} ({}, {role})", identity.name, identity.kind.as_str())
}

/// Leave the session exactly as it was: resume reading the PTY, unfreeze,
/// and tell the worker to stop. The target never adopts without COMMIT.
fn abort_outgoing(
    hosted: &mut HostedSession,
    transfer: &mut OutgoingTransfer,
    packet_clients: &mut Vec<PacketClient>,
    layout: &RuntimeLayout,
    status: StatusCode,
    message: &str,
) {
    if !matches!(transfer.phase, OutgoingPhase::Probing) {
        if let Err(err) = hosted.actor.abort_transfer() {
            eprintln!("transfer of {}: resuming the session failed: {err}", hosted.metadata.id);
        }
    }
    if let Some(decisions) = transfer.decisions.take() {
        let _ = decisions.send(SourceDecision::Abort);
    }
    unfreeze(hosted, packet_clients, layout);
    transfer.respond_error(status, message);
}

/// Apply whatever control changes were held back while frozen.
pub(super) fn unfreeze(hosted: &mut HostedSession, packet_clients: &mut Vec<PacketClient>, layout: &RuntimeLayout) {
    hosted.transferring = false;
    let _ = sync_packet_geometry(hosted);
    let _ = announce_seat_state(hosted, packet_clients);
    if let Ok(entry) = directory_entry_for_session(layout, hosted, packet_clients) {
        let _ = broadcast_directory_upsert(entry, packet_clients);
    }
}

/// End every attachment of a released session, and tell requests parked on it to
/// ask again. In an update the daemon's address stays, so its viewers only
/// connect again; otherwise they are told where the session went.
fn release_transferred_session(
    hosted: &mut HostedSession,
    same_daemon: bool,
    address: &str,
    packet_clients: &mut [PacketClient],
) -> Result<(), String> {
    let id = &hosted.metadata.id;
    let message = format!("session {id} moved to {address}");
    for client in packet_clients.iter_mut() {
        let channels: Vec<u32> =
            client.channels.iter().filter(|(_, channel)| channel.session_id == *id).map(|(channel, _)| *channel).collect();
        for channel in channels {
            let _ = client.send(DaemonMessage::ChannelError(ControlError::new(channel, message.clone())));
            client.take_channel(channel);
            if same_daemon {
                client.disconnect();
            }
        }
    }
    let waits = hosted.pending_waits.drain(..).map(|wait| wait.stream);
    for mut stream in waits.chain(hosted.pending_expects.drain(..).map(|expect| expect.stream)) {
        let _ = http_uds::write_error(&mut stream, StatusCode::MISDIRECTED_REQUEST, &message);
    }
    hosted.active_client = None;
    hosted.watchers.clear();
    Ok(())
}

pub(super) fn write_stale_holder(stream: &mut SessionStream, id: &str, current: u64, held: u64) -> std::io::Result<()> {
    http_uds::write_json(
        stream,
        StatusCode::CONFLICT,
        &serde_json::json!({
            "error": format!("stale holder: session {id} is at hosting epoch {current}; this holder's epoch {held} is stale"),
            "stale_holder": true,
            "hosting_epoch": current,
        }),
    )
}

/// Build the paused runtime for an offer. Everything here is local and
/// bounded; the PTY is not read until the source commits.
fn adopt_session(
    layout: &RuntimeLayout,
    mut manifest: FdTransferManifest,
    fds: Vec<OwnedFd>,
    created_dir: bool,
) -> Result<HostedSession, String> {
    let mut descriptors = transfer::classify_descriptors(&manifest, fds)?;
    #[cfg(target_os = "linux")]
    let observer = match descriptors.pidfd {
        Some(pidfd) => Some(ChildObserver::from_pidfd(pidfd)),
        None => ChildObserver::new(manifest.child_pid).ok(),
    };
    #[cfg(not(target_os = "linux"))]
    let observer = {
        drop(descriptors.pidfd);
        ChildObserver::new(manifest.child_pid).ok()
    };
    let pty_child = PtyChild::adopt(descriptors.pty_master, manifest.child_pid, observer)?;
    let id = manifest.session.id.clone();
    let session_dir = layout.session_dir(&id);
    if created_dir {
        let mut recorder = crate::recording::SessionRecorder::new(
            &session_dir,
            manifest.size.cols,
            manifest.size.rows,
            manifest.session.vt_engine.as_str(),
        )?;
        recorder.write_snapshot(
            &manifest.replay_snapshot.state,
            &manifest.replay_snapshot.engine,
            manifest.size.cols,
            manifest.size.rows,
            Duration::ZERO,
        );
        recorder.output(manifest.replay_snapshot.state.as_bytes(), Duration::ZERO);
        recorder.flush();
        descriptors.recording = Some(recorder.append_handle()?);
        manifest.session.record = true;
    }
    let size = manifest.size;
    let cell_pixel_size = manifest.cell_pixel_size;
    let hosting_epoch = manifest.hosting_epoch;
    let mut engine_session: SessionMetadata = manifest.session.clone();
    engine_session.initial_size = size;
    let adopted = AdoptedSession {
        session_dir,
        session: manifest.session.clone(),
        cell_pixel_size,
        hosting_epoch,
        replay_snapshot: manifest.replay_snapshot,
        markers: manifest.markers,
        submitted_keys: manifest.submitted_keys,
        set_aside_drafts: manifest.set_aside_drafts,
        recording_paused: manifest.recording_paused,
        controller_input_history: manifest.controller_input_history,
        program_status: manifest.program_status,
        program_reported: manifest.program_reported,
        pty_child,
        recording: descriptors.recording,
    };
    let actor = SessionActor::spawn_adopted(size.rows, std::sync::Arc::new(|| {}), move || {
        SessionRuntime::adopt(adopted, default_vt_engine(&engine_session)?)
    })?;
    let mut hosted = HostedSession::from_actor(manifest.session, actor, hosting_epoch)?;
    hosted.applied_size = (size.cols, size.rows);
    if cell_pixel_size.0 > 0 && cell_pixel_size.1 > 0 {
        hosted.applied_cell_size = (u32::from(cell_pixel_size.0), u32::from(cell_pixel_size.1));
    }
    Ok(hosted)
}

/// Test hook: a target that refuses all adoptions, or one selected ID (debug builds only).
#[cfg(debug_assertions)]
fn maybe_refuse_adoption_for_test(id: &str) -> Result<(), String> {
    if std::env::var("CLEAT_TEST_TRANSFER_REFUSE_ID").is_ok_and(|refused| refused != id) {
        return Ok(());
    }
    match std::env::var("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION") {
        Ok(reason) if !reason.is_empty() => Err(reason),
        _ => Ok(()),
    }
}

#[cfg(not(debug_assertions))]
fn maybe_refuse_adoption_for_test(_id: &str) -> Result<(), String> {
    Ok(())
}

/// Test hook: a source that sends a manifest version its target refuses.
#[cfg(debug_assertions)]
fn test_manifest_version() -> Option<u16> {
    std::env::var("CLEAT_TEST_TRANSFER_MANIFEST_VERSION").ok().and_then(|value| value.parse().ok())
}

#[cfg(not(debug_assertions))]
fn test_manifest_version() -> Option<u16> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ghostty-vt")]
    fn running(layout: &RuntimeLayout, id: &str) -> HostedSession {
        let metadata = SessionMetadata {
            id: id.into(),
            vt_engine: cleat_protocol::vt::VtEngineKind::Ghostty,
            cwd: None,
            cmd: Some("cat".into()),
            argv: None,
            tags: Vec::new(),
            environment_policy: Default::default(),
            environment: Vec::new(),
            record: false,
            initial_size: Default::default(),
            colors: Default::default(),
        };
        let directory = layout.session_dir(id);
        std::fs::create_dir_all(&directory).unwrap();
        HostedSession::spawn(directory, metadata, layout.session_coordinates(id).unwrap()).unwrap()
    }

    // flotilla-org/flotilla#6052: whenever this target comes to read a request,
    // its clock is past the limit for one, and it cuts the first connection as
    // a daemon does that heard nothing in time.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_terminal_moves_to_a_target_that_is_held_up_past_its_limit() {
        use super::super::{HttpHandshakePoll, PendingHttpHandshake, SESSION_HTTP_HANDSHAKE_DEADLINE};
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let hosted = running(&layout, "moving");
        let program = nix::unistd::Pid::from_raw(inspect_hosted_session(&hosted, &[]).unwrap().process.leader_pid as i32);
        let listener = std::os::unix::net::UnixListener::bind(layout.socket_path()).unwrap();
        listener.set_nonblocking(true).unwrap();

        let (mut source, mut target) = (TransferHub::new(), TransferHub::new());
        target.expected.insert("moving".into());
        let (mut left, mut arrived) = (HashMap::from([("moving".to_string(), hosted)]), HashMap::new());
        let (response, mut answer) = UnixStream::pair().unwrap();
        source.start_outgoing(left.get_mut("moving").unwrap(), response, layout.clone(), true, Duration::from_secs(600));
        let mut connections = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while source.busy() {
            assert!(Instant::now() < deadline, "the move did not end");
            source.service(&layout, &mut left, &mut Vec::new()).unwrap();
            target.service(&layout, &mut arrived, &mut Vec::new()).unwrap();
            let Ok((stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(1));
                continue;
            };
            connections += 1;
            if connections == 1 {
                continue;
            }
            stream.set_nonblocking(false).unwrap();
            let mut ready = [nix::poll::PollFd::new(stream.as_fd(), nix::poll::PollFlags::POLLIN)];
            nix::poll::poll(&mut ready, nix::poll::PollTimeout::NONE).unwrap();
            let mut handshake = PendingHttpHandshake::new(stream).unwrap();
            let late = Instant::now() + SESSION_HTTP_HANDSHAKE_DEADLINE * 2;
            let Ok(HttpHandshakePoll::Ready(request)) = handshake.poll(late) else { panic!("the request was there") };
            let mut stream = handshake.into_stream();
            stream.set_nonblocking(false).unwrap();
            match http_uds::route(&request) {
                http_uds::Route::Root => http_uds::write_json(&mut stream, StatusCode::OK, &serde_json::json!({})).unwrap(),
                http_uds::Route::Transfer => {
                    http_uds::write_transfer_switching_protocols(&mut stream).unwrap();
                    target.accept_incoming(stream, false);
                }
                route => panic!("{route:?}"),
            }
        }
        assert_eq!(http_uds::read_response(&mut answer).unwrap().status, StatusCode::OK);
        assert!(left.is_empty() && arrived.contains_key("moving"));
        assert!(nix::sys::signal::kill(program, None).is_ok(), "its program runs on");
        assert_eq!(connections, 3, "one was cut; one asked whether it is there, one carried the terminal");
    }

    // A source that gave up on a target that was held up tries again, perhaps
    // before the target has learnt that the first try is over.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_second_try_waits_until_the_first_has_ended() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let hosted = running(&layout, "moving");
        let mut target = TransferHub::new();
        target.expected.insert("moving".into());
        let mut arrived = HashMap::new();

        // Each try as the source's own hub makes it, up to its descriptors.
        let offer = || {
            let (near, far) = UnixStream::pair().unwrap();
            let source = hosted.actor.prepare_transfer().unwrap();
            let manifest = FdTransferManifest {
                version: MANIFEST_VERSION,
                min_supported_version: MIN_SUPPORTED_VERSION,
                fds: vec![FdManifestEntry { index: 0, role: FdRole::pty_master() }],
                session: source.session,
                size: source.size,
                cell_pixel_size: source.cell_pixel_size,
                child_pid: source.child_pid,
                hosting_epoch: source.hosting_epoch + 1,
                replay_snapshot: source.replay_snapshot,
                markers: source.markers,
                submitted_keys: source.submitted_keys,
                set_aside_drafts: source.set_aside_drafts,
                recording_paused: source.recording_paused,
                controller_input_history: source.controller_input_history,
                program_status: source.program_status,
                program_reported: source.program_reported,
            };
            let pty = source.pty_master;
            let sending = thread::spawn(move || {
                let mut near = near;
                crate::fd_transfer::send(&mut near, &manifest, &[pty.as_fd()]).unwrap();
                near
            });
            let mut far = far;
            let received = crate::fd_transfer::receive(&mut far).unwrap();
            hosted.actor.abort_transfer().unwrap();
            (sending.join().unwrap(), AdoptionOffer { embedded: false, received, stream: far })
        };
        let (mut first, offered) = offer();
        target.offers_tx.send(offered).unwrap();
        target.service(&layout, &mut arrived, &mut Vec::new()).unwrap();
        let mut ready = [0; 5];
        first.read_exact(&mut ready).unwrap();
        assert_eq!(ready[0], 1, "ready");

        let (mut second, offered) = offer();
        target.offers_tx.send(offered).unwrap();
        target.service(&layout, &mut arrived, &mut Vec::new()).unwrap();
        second.set_nonblocking(true).unwrap();
        assert_eq!(second.read(&mut ready).unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "neither taken nor refused");

        drop(first);
        let deadline = Instant::now() + Duration::from_secs(20);
        while target.early_offers.len() == 1 {
            assert!(Instant::now() < deadline, "the first did not end");
            target.service(&layout, &mut arrived, &mut Vec::new()).unwrap();
        }
        second.set_nonblocking(false).unwrap();
        second.read_exact(&mut ready).unwrap();
        assert_eq!(ready[0], 1, "ready");
        assert!(arrived.is_empty(), "neither source has committed");
    }

    #[test]
    fn a_list_waits_for_an_adoption_to_end_and_is_not_asked_again_before() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let metadata = SessionMetadata {
            id: "moving".into(),
            vt_engine: cleat_protocol::vt::VtEngineKind::Passthrough,
            cwd: None,
            cmd: Some("cat".into()),
            argv: None,
            tags: Vec::new(),
            environment_policy: Default::default(),
            environment: Vec::new(),
            record: false,
            initial_size: Default::default(),
            colors: Default::default(),
        };
        let directory = layout.session_dir("moving");
        std::fs::create_dir_all(&directory).unwrap();
        let hosted = HostedSession::spawn(directory.clone(), metadata, layout.session_coordinates("moving").unwrap()).unwrap();
        let (stream, _source) = UnixStream::pair().unwrap();
        let mut transfers = TransferHub::new();
        transfers.pending_adoptions.insert("moving".into(), PendingAdoption { hosted, stream, epoch: 2, created_dir: false });

        assert!(!transfers.adopting_unlisted(&layout, &HashSet::new()), "its old process still has it");
        std::fs::write(directory.join(crate::hosting_epoch::EPOCH_FILE_NAME), "2\n").unwrap();
        assert!(!transfers.adopting_unlisted(&layout, &HashSet::from(["moving"])));
        assert!(transfers.adopting_unlisted(&layout, &HashSet::new()));

        let (stream, _client) = UnixStream::pair().unwrap();
        let request = Box::new(http::Request::get("/sessions").body(Vec::new()).unwrap());
        transfers.park(PendingHttpRequest { stream, request, admission: Default::default(), older_sessions: None });
        let (mut sessions, mut clients) = (HashMap::new(), Vec::new());
        transfers.service(&layout, &mut sessions, &mut clients).unwrap();
        assert!(transfers.released.is_empty(), "nothing has ended yet");
        transfers.commits_tx.send(("moving".into(), Ok(Some(Vec::new())))).unwrap();
        transfers.service(&layout, &mut sessions, &mut clients).unwrap();
        assert_eq!(transfers.released.len(), 1);
    }
}
