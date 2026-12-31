#[cfg(unix)]
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
};
use std::{
    sync::{
        atomic::{AtomicI64, AtomicU64, AtomicU8, Ordering as AtomicOrdering},
        mpsc,
        mpsc::{Receiver, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
use nix::poll::PollTimeout;
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
#[cfg(target_os = "linux")]
use nix::sys::epoll::{Epoll, EpollCreateFlags, EpollEvent, EpollFlags};
#[cfg(target_os = "macos")]
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
#[cfg(unix)]
use nix::{
    errno::Errno,
    fcntl::{fcntl, FcntlArg, OFlag},
};

#[cfg(all(test, unix))]
use super::submission::CONTROLLER_QUEUE_BYTES;
pub(crate) use super::submission::{ControllerRefusalCause, DraftKeeping, SendError, SendMode, SendOutcome, SendPreconditions};
use super::{
    presentation::{GateTransition, PresentationGate},
    submission::{
        controller_event_is_activity, controller_expected_echo, guarded_write, ControllerActivity, ControllerReplayQueue,
        QueuedControllerInput, SUBMIT_ENTER_DELAY,
    },
};
#[cfg(unix)]
use crate::platform::pty::PtyChild;
use cleat_protocol::{
    protocol::{ChildExit, InspectResult},
    provider::{
        DirtyState, TerminalModifiers, TerminalMouseButton, TerminalMouseEvent, TerminalMouseEventKind, TerminalRenderUpdate,
        TerminalScrollbackExtent, TerminalScrollbarState, TerminalSnapshot, TerminalViewportKind, ViewportCommand, ViewportCommandOutcome,
    },
};

use crate::{
    protocol::SignalTarget,
    screen_activity::ScreenActivityTracker,
    session_runtime::{PtyOutput, SessionRuntime},
    vt,
};

const POSIX_SIGTERM: i32 = 15;
/// Ceiling on any reply wait against a session actor. The actor's pump slice
/// is budgeted (see `PTY_READ_BUDGET_PER_PUMP`), so healthy replies arrive in
/// milliseconds even under output flood; hitting this deadline means the
/// actor is genuinely wedged (stuck VT engine, blocked disk). Callers get an
/// error — and the daemon's servicing loop faults that one session — instead
/// of one actor freezing the entire control plane (ADR 0004: the servicing
/// side is never blocked).
const ACTOR_REPLY_DEADLINE: Duration = Duration::from_secs(5);
const RAW_OUTPUT_TAP_CHUNKS: usize = 64;

pub(crate) type WakeCallback = Arc<dyn Fn() + Send + Sync + 'static>;
pub(crate) type ImageResourceDataCallback = Box<dyn FnMut(&[u8]) -> bool + Send>;

pub(crate) struct RawOutputTap {
    rx: Receiver<RawOutputChunk>,
}

impl RawOutputTap {
    pub(crate) fn try_recv(&self) -> Result<RawOutputChunk, mpsc::TryRecvError> {
        self.rx.try_recv()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Result<RawOutputChunk, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    #[cfg(test)]
    pub(crate) fn test_channel(capacity: usize) -> (SyncSender<RawOutputChunk>, Self) {
        let (tx, rx) = mpsc::sync_channel(capacity);
        (tx, Self { rx })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RawOutputChunk {
    pub(crate) sequence: u64,
    /// Shared with every other tap and the actor's pump result: cloning a
    /// chunk to cross the actor→servicing channel is a refcount bump, not a
    /// payload copy (issue #135).
    pub(crate) bytes: Arc<[u8]>,
}

pub(crate) struct RawOutputReplay {
    pub(crate) payload: Option<Vec<u8>>,
    pub(crate) through_sequence: u64,
}

pub(crate) struct RawOutputRecovery {
    pub(crate) tap: RawOutputTap,
    pub(crate) payloads: Vec<Option<Vec<u8>>>,
}

#[derive(Clone, Debug)]
pub(crate) struct ObservationState {
    pub(crate) render_generation: u64,
    pub(crate) observed_generation: u64,
    dirty: DirtyState,
    dirty_rows: Vec<u16>,
    terminal_modes: Option<cleat_protocol::vt::TerminalModeState>,
    /// Publication is held for an open synchronized-output batch.
    held: bool,
    mirror: Option<Arc<ObservationMirror>>,
}

impl ObservationState {
    pub(crate) fn new(rows: u16) -> Self {
        Self::new_with_mirror(rows, None)
    }

    pub(crate) fn new_with_mirror(rows: u16, mirror: Option<Arc<ObservationMirror>>) -> Self {
        let mut state = Self {
            render_generation: 0,
            observed_generation: 0,
            dirty: DirtyState::Clean,
            dirty_rows: Vec::new(),
            terminal_modes: None,
            held: false,
            mirror,
        };
        state.mark_full(rows);
        state
    }

    /// Published dirty state: clean while publication is held, so pollers
    /// and wakes wait for the completed presentation.
    pub(crate) fn dirty(&self) -> DirtyState {
        if self.held {
            DirtyState::Clean
        } else {
            self.pending_dirty()
        }
    }

    /// Damage not yet observed, whether or not publication is held.
    pub(crate) fn pending_dirty(&self) -> DirtyState {
        if self.render_generation > self.observed_generation {
            self.dirty
        } else {
            DirtyState::Clean
        }
    }

    /// Hold or release publication. Damage accumulates while held; returns
    /// true when releasing exposes it, so the caller wakes the host.
    pub(crate) fn set_held(&mut self, held: bool) -> bool {
        if self.held == held {
            return false;
        }
        self.held = held;
        self.publish_mirror();
        !held && self.dirty() != DirtyState::Clean
    }

    pub(crate) fn mark_full(&mut self, _rows: u16) -> bool {
        let was_clean = self.dirty() == DirtyState::Clean;
        self.render_generation = self.render_generation.saturating_add(1);
        self.dirty = DirtyState::Full;
        self.dirty_rows.clear();
        self.publish_mirror();
        was_clean && !self.held
    }

    pub(crate) fn mark_partial_rows(&mut self, rows: impl IntoIterator<Item = u16>) -> bool {
        let was_clean = self.dirty() == DirtyState::Clean;
        self.render_generation = self.render_generation.saturating_add(1);
        if self.dirty != DirtyState::Full {
            self.dirty = DirtyState::Partial;
            for row in rows {
                if !self.dirty_rows.contains(&row) {
                    self.dirty_rows.push(row);
                }
            }
            self.dirty_rows.sort_unstable();
        }
        self.publish_mirror();
        was_clean && !self.held
    }

    pub(crate) fn mark_partial_unknown(&mut self) -> bool {
        let was_clean = self.dirty() == DirtyState::Clean;
        self.render_generation = self.render_generation.saturating_add(1);
        if self.dirty != DirtyState::Full {
            self.dirty = DirtyState::Partial;
            self.dirty_rows.clear();
        }
        self.publish_mirror();
        was_clean && !self.held
    }

    /// Publish the child's exit code to the mirror (once), waking observers
    /// on the transition.
    pub(crate) fn record_exit(&mut self, exit: ChildExit, wake: &WakeCallback) {
        if let Some(mirror) = &self.mirror {
            if !mirror.exited() {
                mirror.record_exit(exit);
                wake();
            }
        }
    }

    pub(crate) fn sync_terminal_modes(&mut self, terminal_modes: cleat_protocol::vt::TerminalModeState) -> bool {
        let previous = self.terminal_modes.replace(terminal_modes);
        match previous {
            None => false,
            Some(previous) if previous == terminal_modes => false,
            Some(_) => self.mark_partial_unknown(),
        }
    }

    pub(crate) fn mark_observed(&mut self, generation: u64) -> bool {
        if generation > self.render_generation {
            return false;
        }
        self.observed_generation = self.observed_generation.max(generation);
        if self.observed_generation >= self.render_generation {
            self.dirty = DirtyState::Clean;
            self.dirty_rows.clear();
        }
        self.publish_mirror();
        true
    }

    pub(crate) fn annotate_snapshot(&self, snapshot: &mut TerminalSnapshot) {
        snapshot.render_generation = self.render_generation;
        snapshot.dirty = self.pending_dirty();
        snapshot.dirty_rows = if snapshot.dirty == DirtyState::Partial {
            if self.dirty_rows.is_empty() {
                snapshot.dirty_rows.clone()
            } else {
                self.dirty_rows.clone()
            }
        } else {
            Vec::new()
        };
    }

    pub(crate) fn annotate_render_update(&self, update: &mut TerminalRenderUpdate) {
        update.render_generation = self.render_generation;
        let dirty = self.pending_dirty();
        if dirty == DirtyState::Clean {
            update.dirty = DirtyState::Clean;
            update.ops.clear();
        } else if update.dirty == DirtyState::Clean {
            update.dirty = dirty;
        }
    }

    fn publish_mirror(&self) {
        if let Some(mirror) = &self.mirror {
            let dirty = if self.held { DirtyState::Clean } else { self.dirty };
            mirror.store(self.render_generation, self.observed_generation, dirty);
        }
    }
}

/// Sentinel for "the session has not exited"; exit codes are i32, so this
/// value is unreachable.
const EXIT_CODE_UNSET: i64 = i64::MIN;
/// Sentinel for an exit observed without a status (an adopted child whose
/// source host could not forward it).
const EXIT_CODE_UNKNOWN: i64 = i64::MIN + 1;

#[derive(Debug)]
pub(crate) struct ObservationMirror {
    render_generation: AtomicU64,
    observed_generation: AtomicU64,
    dirty: AtomicU8,
    /// Exit code recorded by the actor when it reaps the child; lets the
    /// daemon's servicing loop poll for exit without a blocking round-trip
    /// into a possibly-busy actor (ADR 0004: never-blocked servicing side).
    exit_code: AtomicI64,
}

impl ObservationMirror {
    pub(crate) fn new() -> Self {
        Self {
            render_generation: AtomicU64::new(0),
            observed_generation: AtomicU64::new(0),
            dirty: AtomicU8::new(dirty_state_to_u8(DirtyState::Clean)),
            exit_code: AtomicI64::new(EXIT_CODE_UNSET),
        }
    }

    pub(crate) fn record_exit(&self, exit: ChildExit) {
        let value = match exit {
            ChildExit::Code(code) => code as i64,
            ChildExit::Unknown => EXIT_CODE_UNKNOWN,
        };
        self.exit_code.store(value, AtomicOrdering::SeqCst);
    }

    /// The exit code, when the child exited with a known status.
    #[cfg(test)]
    pub(crate) fn exit_code(&self) -> Option<i32> {
        self.exit().and_then(ChildExit::code)
    }

    /// How the child exited, once it has.
    pub(crate) fn exit(&self) -> Option<ChildExit> {
        match self.exit_code.load(AtomicOrdering::SeqCst) {
            EXIT_CODE_UNSET => None,
            EXIT_CODE_UNKNOWN => Some(ChildExit::Unknown),
            code => Some(ChildExit::Code(code as i32)),
        }
    }

    /// True once the child has exited, whether or not its status is known.
    pub(crate) fn exited(&self) -> bool {
        self.exit_code.load(AtomicOrdering::SeqCst) != EXIT_CODE_UNSET
    }

    pub(crate) fn store(&self, render_generation: u64, observed_generation: u64, dirty: DirtyState) {
        self.dirty.store(dirty_state_to_u8(dirty), AtomicOrdering::SeqCst);
        self.observed_generation.store(observed_generation, AtomicOrdering::SeqCst);
        self.render_generation.store(render_generation, AtomicOrdering::SeqCst);
    }

    pub(crate) fn dirty(&self) -> DirtyState {
        let render_generation = self.render_generation.load(AtomicOrdering::SeqCst);
        let observed_generation = self.observed_generation.load(AtomicOrdering::SeqCst);
        if render_generation > observed_generation {
            dirty_state_from_u8(self.dirty.load(AtomicOrdering::SeqCst))
        } else {
            DirtyState::Clean
        }
    }

    pub(crate) fn render_generation(&self) -> u64 {
        self.render_generation.load(AtomicOrdering::SeqCst)
    }
}

fn dirty_state_to_u8(dirty: DirtyState) -> u8 {
    match dirty {
        DirtyState::Clean => 0,
        DirtyState::Partial => 1,
        DirtyState::Full => 2,
    }
}

fn dirty_state_from_u8(value: u8) -> DirtyState {
    match value {
        1 => DirtyState::Partial,
        2 => DirtyState::Full,
        _ => {
            debug_assert_eq!(value, 0, "unexpected DirtyState byte");
            DirtyState::Clean
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionWheelEvent {
    pub(crate) modifiers: vt::MouseModifiers,
    pub(crate) cell_col: u16,
    pub(crate) cell_row: u16,
    pub(crate) x_px: f32,
    pub(crate) y_px: f32,
    pub(crate) wheel_delta_x: f32,
    pub(crate) wheel_delta_y: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionMouseEvent {
    pub(crate) action: vt::MouseAction,
    pub(crate) button: Option<vt::MouseButton>,
    pub(crate) any_button_pressed: bool,
    pub(crate) modifiers: vt::MouseModifiers,
    pub(crate) x_px: f32,
    pub(crate) y_px: f32,
}

pub(crate) enum SessionCommand {
    SetClipboardTarget {
        target: Option<u128>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    DrainClipboard {
        target: u128,
        reply: mpsc::Sender<Result<Vec<cleat_protocol::clipboard::ClipboardEvent>, String>>,
    },
    ClipboardSupported {
        reply: mpsc::Sender<Result<bool, String>>,
    },
    ClipboardLoss {
        reply: mpsc::Sender<Result<u64, String>>,
    },
    RetainInputSources {
        sources: Vec<u128>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Key {
        source: u128,
        event: Box<cleat_protocol::provider::TerminalKeyEvent>,
        reply: mpsc::Sender<Result<usize, String>>,
    },
    ReleaseInput {
        source: u128,
        reply: mpsc::Sender<Result<(), String>>,
    },
    SetAttachmentView {
        id: u128,
        command: ViewportCommand,
        reply: mpsc::Sender<Result<bool, String>>,
    },
    CaptureAttachmentView {
        id: u128,
        reply: mpsc::Sender<Result<Option<cleat_protocol::provider::CapturedView>, String>>,
    },
    ReleaseAttachmentView {
        id: u128,
    },
    Focus {
        focused: bool,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Resize {
        cols: u16,
        rows: u16,
        reply: mpsc::Sender<Result<(), String>>,
    },
    SetCellSize {
        cell_width_px: u32,
        cell_height_px: u32,
        reply: mpsc::Sender<Result<(), String>>,
    },
    ControllerInput {
        source: u128,
        event: Box<cleat_protocol::provider::TerminalInputEvent>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Send {
        text: Vec<u8>,
        mode: SendMode,
        preconditions: SendPreconditions,
        marker_name: Option<String>,
        key: Option<String>,
        reply: mpsc::Sender<Result<SendOutcome, SendError>>,
    },
    /// Write `keys`, which delete `draft` from the composer.
    ClearDraft {
        draft: String,
        keys: Vec<u8>,
        preconditions: SendPreconditions,
        marker_name: Option<String>,
        keeping: DraftKeeping,
        reply: mpsc::Sender<Result<SendOutcome, SendError>>,
    },
    RestoreDrafts {
        preconditions: SendPreconditions,
        reply: mpsc::Sender<Result<SendOutcome, SendError>>,
    },
    WriteInput {
        bytes: Vec<u8>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Wheel {
        event: SessionWheelEvent,
        reply: mpsc::Sender<Result<usize, String>>,
    },
    ApplicationWheel {
        event: SessionWheelEvent,
        reply: mpsc::Sender<Result<usize, String>>,
    },
    Mouse {
        source: u128,
        event: SessionMouseEvent,
        reply: mpsc::Sender<Result<usize, String>>,
    },
    Paste {
        text: Vec<u8>,
        reply: mpsc::Sender<Result<usize, String>>,
    },
    ScrollViewport {
        command: ViewportCommand,
        reply: mpsc::Sender<Result<ViewportCommandOutcome, String>>,
    },
    Snapshot {
        reply: mpsc::Sender<Result<TerminalSnapshot, String>>,
    },
    RenderUpdate {
        reply: mpsc::Sender<Result<TerminalRenderUpdate, String>>,
    },
    PacketRender {
        full: bool,
        reply: mpsc::Sender<Result<Option<cleat_protocol::image_delivery::RenderBundle>, String>>,
    },
    ScreenTree {
        reply: mpsc::Sender<Result<terminal_screen::ScreenTree, String>>,
    },
    FullSnapshot {
        reply: mpsc::Sender<Result<TerminalSnapshot, String>>,
    },
    ImageResourceData {
        image_id: u32,
        generation: u64,
        callback: ImageResourceDataCallback,
        reply: mpsc::Sender<Result<bool, String>>,
    },
    Inspect {
        has_controller: bool,
        watcher_count: usize,
        reply: mpsc::Sender<Result<InspectResult, String>>,
    },
    ApplyAttachState {
        cols: u16,
        rows: u16,
        capabilities: vt::ClientCapabilities,
        reply: mpsc::Sender<Result<RawOutputReplay, String>>,
    },
    ReplayPayload {
        capabilities: vt::ClientCapabilities,
        reply: mpsc::Sender<Result<RawOutputReplay, String>>,
    },
    CaptureText {
        reply: mpsc::Sender<Result<String, String>>,
    },
    ValidateTextMatching {
        reply: mpsc::Sender<Result<(), String>>,
    },
    ScreenContains {
        text: String,
        reply: mpsc::Sender<Result<bool, String>>,
    },
    LastPtyOutputAt {
        reply: mpsc::Sender<Result<Option<Instant>, String>>,
    },
    FlushScreenActivity,
    FlushRecording {
        reply: mpsc::Sender<Result<(), String>>,
    },
    Recording {
        reply: mpsc::Sender<Result<cleat_protocol::protocol::RecordingInspect, String>>,
    },
    RecordAttach {
        reply: mpsc::Sender<Result<(), String>>,
    },
    RecordDetach {
        reply: mpsc::Sender<Result<(), String>>,
    },
    WriteInputWithMark {
        bytes: Vec<u8>,
        marker_name: String,
        reply: mpsc::Sender<Result<u64, String>>,
    },
    PasteWithMark {
        text: Vec<u8>,
        marker_name: String,
        reply: mpsc::Sender<Result<u64, String>>,
    },
    SetRecording {
        enable: bool,
        only_if_off: bool,
        reply: mpsc::Sender<Result<(), String>>,
    },
    DiscardRecording {
        restart: bool,
        reply: mpsc::Sender<Result<Option<u64>, String>>,
    },
    Mark {
        name: Option<String>,
        reply: mpsc::Sender<Result<u64, String>>,
    },
    SetRecognizer {
        id: String,
        reply: mpsc::Sender<Result<Vec<String>, String>>,
    },
    UpdateTags {
        add: Vec<String>,
        remove: Vec<String>,
        reply: mpsc::Sender<Result<Vec<String>, String>>,
    },
    ResolveMarker {
        name: String,
        reply: mpsc::Sender<Result<Option<u64>, String>>,
    },
    ResolveNextMarker {
        after: u64,
        reply: mpsc::Sender<Result<Option<u64>, String>>,
    },
    #[cfg(unix)]
    TerminateTree {
        reply: mpsc::Sender<Result<crate::platform::signals::TreeTermination, String>>,
    },
    DispatchSignal {
        signal: i32,
        target: SignalTarget,
        reply: mpsc::Sender<Result<(), String>>,
    },
    ShouldKeepSessionDir {
        reply: mpsc::Sender<Result<bool, String>>,
    },
    MarkObserved {
        generation: u64,
        reply: mpsc::Sender<bool>,
    },
    ScrollbackExtent {
        reply: mpsc::Sender<TerminalScrollbackExtent>,
    },
    ScrollbarState {
        reply: mpsc::Sender<TerminalScrollbarState>,
    },
    SetQueryPassthrough {
        enabled: bool,
        reply: mpsc::Sender<Result<(), String>>,
    },
    SubscribeRawOutput {
        reply: mpsc::Sender<RawOutputTap>,
    },
    RecoverRawOutput {
        capabilities: Vec<vt::ClientCapabilities>,
        reply: mpsc::Sender<Result<RawOutputRecovery, String>>,
    },
    #[cfg(unix)]
    PrepareTransfer {
        reply: mpsc::Sender<Result<crate::session_runtime::TransferSource, String>>,
    },
    #[cfg(unix)]
    ReleaseTransfer {
        reply: mpsc::Sender<Result<Vec<u8>, String>>,
    },
    #[cfg(unix)]
    AbortTransfer {
        reply: mpsc::Sender<Result<(), String>>,
    },
    #[cfg(unix)]
    CommitTransfer {
        epoch: u64,
        address: String,
        reply: mpsc::Sender<Result<(), String>>,
    },
    #[cfg(unix)]
    ResumeAdopted {
        tail: Vec<u8>,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Stop {
        terminate: bool,
    },
}

pub(crate) struct SessionActor {
    tx: CommandSender,
    observation: Arc<ObservationMirror>,
    screen_activity: ScreenActivityTracker,
    program_status: Option<crate::program_status::ProgramStatusTracker>,
    clipboard: crate::clipboard::SharedClipboard,
    worker: Option<thread::JoinHandle<()>>,
}

struct CommandSender {
    tx: mpsc::Sender<SessionCommand>,
    #[cfg(unix)]
    wake: CommandWakeWriter,
}

impl CommandSender {
    #[cfg(unix)]
    fn new(tx: mpsc::Sender<SessionCommand>, wake: CommandWakeWriter) -> Self {
        Self { tx, wake }
    }

    #[cfg(not(unix))]
    fn new(tx: mpsc::Sender<SessionCommand>) -> Self {
        Self { tx }
    }

    #[cfg(test)]
    fn inert(tx: mpsc::Sender<SessionCommand>) -> Self {
        Self {
            tx,
            #[cfg(unix)]
            wake: CommandWakeWriter::noop(),
        }
    }

    // The error carries the unsent command back; it only crosses the threshold with the send key.
    #[allow(clippy::result_large_err)]
    fn send(&self, command: SessionCommand) -> Result<(), mpsc::SendError<SessionCommand>> {
        self.tx.send(command)?;
        #[cfg(unix)]
        self.wake.wake();
        Ok(())
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct CommandWakeWriter {
    fd: Option<Arc<OwnedFd>>,
}

#[cfg(unix)]
impl CommandWakeWriter {
    fn new(fd: OwnedFd) -> Self {
        Self { fd: Some(Arc::new(fd)) }
    }

    #[cfg(test)]
    fn noop() -> Self {
        Self { fd: None }
    }

    fn wake(&self) {
        let Some(fd) = &self.fd else {
            return;
        };
        let byte = [1u8];
        loop {
            let written = unsafe { libc::write(fd.as_raw_fd(), byte.as_ptr().cast(), byte.len()) };
            if written >= 0 {
                return;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
    }
}

#[cfg(unix)]
struct CommandWakeReader {
    fd: OwnedFd,
}

#[cfg(unix)]
impl CommandWakeReader {
    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            let read = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if read > 0 {
                continue;
            }
            if read == 0 {
                return;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
    }

    fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

#[cfg(unix)]
fn command_wake_pair() -> Result<(CommandWakeReader, CommandWakeWriter), String> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(format!("create actor command wake pipe: {}", io::Error::last_os_error()));
    }
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    set_fd_nonblocking(read.as_raw_fd()).map_err(|err| format!("set actor command wake read nonblocking: {err}"))?;
    set_fd_nonblocking(write.as_raw_fd()).map_err(|err| format!("set actor command wake write nonblocking: {err}"))?;
    Ok((CommandWakeReader { fd: read }, CommandWakeWriter::new(write)))
}

#[cfg(unix)]
fn set_fd_nonblocking(fd: RawFd) -> Result<(), Errno> {
    let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    let flags = OFlag::from_bits_truncate(fcntl(fd, FcntlArg::F_GETFL)?);
    fcntl(fd, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Default)]
struct ActorReadiness {
    pty_readable: bool,
    command_readable: bool,
}

#[cfg(unix)]
/// Wait for PTY output or a command, or until `timeout` (the presentation
/// recovery deadline) elapses with neither.
fn wait_actor_ready(pty_child: &PtyChild, command_fd: RawFd, timeout: Option<Duration>) -> Result<ActorReadiness, String> {
    #[cfg(target_os = "macos")]
    {
        wait_actor_ready_kqueue(pty_child.master_fd(), command_fd, timeout)
    }
    #[cfg(target_os = "linux")]
    {
        wait_actor_ready_epoll(pty_child.master_fd(), command_fd, timeout)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        wait_actor_ready_poll(pty_child.master_fd(), command_fd, timeout)
    }
}

/// Round up so a wait never returns just short of the deadline it serves.
#[cfg(all(unix, not(target_os = "macos")))]
fn poll_timeout(timeout: Option<Duration>) -> PollTimeout {
    timeout.map_or(PollTimeout::NONE, |timeout| {
        let millis = timeout.as_nanos().div_ceil(1_000_000);
        PollTimeout::try_from(millis).unwrap_or(PollTimeout::MAX)
    })
}

#[cfg(target_os = "macos")]
fn wait_actor_ready_kqueue(pty_fd: RawFd, command_fd: RawFd, timeout: Option<Duration>) -> Result<ActorReadiness, String> {
    const TOKEN_PTY: isize = 1;
    const TOKEN_COMMAND: isize = 2;

    let kqueue = Kqueue::new().map_err(|err| format!("create actor kqueue: {err}"))?;
    let changes = [
        KEvent::new(pty_fd as _, EventFilter::EVFILT_READ, EvFlags::EV_ADD, FilterFlag::empty(), 0, TOKEN_PTY),
        KEvent::new(command_fd as _, EventFilter::EVFILT_READ, EvFlags::EV_ADD, FilterFlag::empty(), 0, TOKEN_COMMAND),
    ];
    let mut events = [KEvent::new(0, EventFilter::EVFILT_READ, EvFlags::empty(), FilterFlag::empty(), 0, 0); 2];
    let event_count = loop {
        let timeout = timeout
            .map(|timeout| libc::timespec { tv_sec: timeout.as_secs() as libc::time_t, tv_nsec: timeout.subsec_nanos() as libc::c_long });
        match kqueue.kevent(&changes, &mut events, timeout) {
            Ok(event_count) => break event_count,
            Err(Errno::EINTR) if timeout.is_none() => continue,
            // Let the caller recompute the remaining time to its deadline.
            Err(Errno::EINTR) => return Ok(ActorReadiness::default()),
            Err(err) => return Err(format!("kqueue actor fds: {err}")),
        }
    };

    let mut readiness = ActorReadiness::default();
    for event in events.iter().take(event_count) {
        if event.flags().contains(EvFlags::EV_ERROR) {
            if event.data() != 0 {
                return Err(format!("kqueue actor fd registration: {}", Errno::from_raw(event.data() as i32)));
            }
            continue;
        }
        match event.udata() {
            TOKEN_PTY => readiness.pty_readable = true,
            TOKEN_COMMAND => readiness.command_readable = true,
            _ => {}
        }
    }
    Ok(readiness)
}

#[cfg(target_os = "linux")]
fn wait_actor_ready_epoll(pty_fd: RawFd, command_fd: RawFd, timeout: Option<Duration>) -> Result<ActorReadiness, String> {
    const TOKEN_PTY: u64 = 1;
    const TOKEN_COMMAND: u64 = 2;

    let epoll = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC).map_err(|err| format!("create actor epoll: {err}"))?;
    let read_or_closed = EpollFlags::EPOLLIN | EpollFlags::EPOLLHUP | EpollFlags::EPOLLERR;
    epoll
        .add(unsafe { std::os::fd::BorrowedFd::borrow_raw(pty_fd) }, EpollEvent::new(read_or_closed, TOKEN_PTY))
        .map_err(|err| format!("register pty with actor epoll: {err}"))?;
    epoll
        .add(unsafe { std::os::fd::BorrowedFd::borrow_raw(command_fd) }, EpollEvent::new(read_or_closed, TOKEN_COMMAND))
        .map_err(|err| format!("register command wake with actor epoll: {err}"))?;

    let mut events = [EpollEvent::empty(); 2];
    let event_count = loop {
        match epoll.wait(&mut events, poll_timeout(timeout)) {
            Ok(event_count) => break event_count,
            Err(Errno::EINTR) if timeout.is_none() => continue,
            // Let the caller recompute the remaining time to its deadline.
            Err(Errno::EINTR) => return Ok(ActorReadiness::default()),
            Err(err) => return Err(format!("epoll actor fds: {err}")),
        }
    };

    let mut readiness = ActorReadiness::default();
    for event in events.iter().take(event_count) {
        if event.events().intersects(read_or_closed) {
            match event.data() {
                TOKEN_PTY => readiness.pty_readable = true,
                TOKEN_COMMAND => readiness.command_readable = true,
                _ => {}
            }
        }
    }
    Ok(readiness)
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn wait_actor_ready_poll(pty_fd: RawFd, command_fd: RawFd, timeout: Option<Duration>) -> Result<ActorReadiness, String> {
    let mut fds = [
        PollFd::new(unsafe { std::os::fd::BorrowedFd::borrow_raw(pty_fd) }, PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR),
        PollFd::new(
            unsafe { std::os::fd::BorrowedFd::borrow_raw(command_fd) },
            PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR,
        ),
    ];
    loop {
        match poll(&mut fds, poll_timeout(timeout)) {
            Ok(_) => break,
            Err(Errno::EINTR) if timeout.is_none() => continue,
            // Let the caller recompute the remaining time to its deadline.
            Err(Errno::EINTR) => return Ok(ActorReadiness::default()),
            Err(err) => return Err(format!("poll actor fds: {err}")),
        }
    }
    let read_or_closed = PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR;
    Ok(ActorReadiness {
        pty_readable: fds[0].revents().unwrap_or_else(PollFlags::empty).intersects(read_or_closed),
        command_readable: fds[1].revents().unwrap_or_else(PollFlags::empty).intersects(read_or_closed),
    })
}

// One tracker cut point for attachment forwarding and ActivityEvent subscribers.
type ProgramStatusObservation =
    (u64, bool, Vec<cleat_protocol::program_status::ProgramStatusRecord>, Vec<cleat_protocol::recognizer::Role>, bool);

impl SessionActor {
    pub(crate) fn spawn(
        rows: u16,
        wake: WakeCallback,
        build_runtime: impl FnOnce() -> Result<SessionRuntime, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::spawn_inner(rows, wake, build_runtime, false)
    }

    /// Spawn the actor for an adopted session. It answers commands but does
    /// not read the PTY until [`Self::resume_adopted`] commits the adoption.
    #[cfg(unix)]
    pub(crate) fn spawn_adopted(
        rows: u16,
        wake: WakeCallback,
        build_runtime: impl FnOnce() -> Result<SessionRuntime, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::spawn_inner(rows, wake, build_runtime, true)
    }

    fn spawn_inner(
        rows: u16,
        wake: WakeCallback,
        build_runtime: impl FnOnce() -> Result<SessionRuntime, String> + Send + 'static,
        pty_paused: bool,
    ) -> Result<Self, String> {
        let observation = Arc::new(ObservationMirror::new());
        let actor_observation = observation.clone();
        let clipboard = crate::clipboard::SharedClipboard::default();
        let actor_clipboard = clipboard.clone();
        let (tx, rx) = mpsc::channel();
        #[cfg(unix)]
        let (command_wake_reader, command_wake_writer) = command_wake_pair()?;
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = thread::spawn(move || match build_runtime() {
            Ok(runtime) => {
                let observation = ObservationState::new_with_mirror(rows, Some(actor_observation));
                #[cfg(unix)]
                session_actor_loop(runtime, wake, observation, ready_tx, rx, command_wake_reader, pty_paused, actor_clipboard);
                #[cfg(not(unix))]
                session_actor_loop(runtime, wake, observation, ready_tx, rx, pty_paused, actor_clipboard);
            }
            Err(err) => {
                let _ = ready_tx.send(Err(err));
            }
        });
        #[cfg(unix)]
        let tx = CommandSender::new(tx, command_wake_writer);
        #[cfg(not(unix))]
        let tx = CommandSender::new(tx);
        match ready_rx.recv().map_err(|_| "session actor did not report startup".to_string())? {
            Ok((screen_activity, program_status)) => {
                Ok(Self { tx, observation, screen_activity, program_status, clipboard, worker: Some(worker) })
            }
            Err(err) => {
                let _ = worker.join();
                Err(err)
            }
        }
    }

    #[cfg(test)]
    // The inert handle has no actor, so its clipboard stays empty and unsupported (`supported == false`).
    pub(crate) fn from_parts(
        tx: mpsc::Sender<SessionCommand>,
        observation: Arc<ObservationMirror>,
        worker: Option<thread::JoinHandle<()>>,
    ) -> Self {
        Self {
            tx: CommandSender::inert(tx),
            observation,
            screen_activity: ScreenActivityTracker::new(0),
            program_status: None,
            clipboard: Default::default(),
            worker,
        }
    }

    /// Pending clipboard events and the loss count, shared with the actor.
    pub(crate) fn clipboard(&self) -> &crate::clipboard::SharedClipboard {
        &self.clipboard
    }

    pub(crate) fn observation(&self) -> &ObservationMirror {
        &self.observation
    }

    pub(crate) fn screen_activity(&self) -> &ScreenActivityTracker {
        &self.screen_activity
    }

    /// True when the actor's worker thread has stopped. Combined with a
    /// missing mirror exit code this means the actor died without reaping
    /// its child — the session must be faulted.
    pub(crate) fn worker_finished(&self) -> bool {
        self.worker.as_ref().map(|worker| worker.is_finished()).unwrap_or(true)
    }

    pub(crate) fn request<T>(&self, make_command: impl FnOnce(mpsc::Sender<T>) -> SessionCommand, fallback: T) -> T {
        let (reply, recv) = mpsc::channel();
        if self.tx.send(make_command(reply)).is_err() {
            return fallback;
        }
        recv.recv_timeout(ACTOR_REPLY_DEADLINE).unwrap_or(fallback)
    }

    pub(crate) fn request_result<T>(
        &self,
        make_command: impl FnOnce(mpsc::Sender<Result<T, String>>) -> SessionCommand,
    ) -> Result<T, String> {
        let (reply, recv) = mpsc::channel();
        self.tx.send(make_command(reply)).map_err(|_| "session actor is not running".to_string())?;
        match recv.recv_timeout(ACTOR_REPLY_DEADLINE) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(format!("session actor did not reply within {ACTOR_REPLY_DEADLINE:?}")),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("session actor did not reply".to_string()),
        }
    }

    /// Enable only when a raw-stream controller receives and answers terminal queries.
    /// Packet clients render structured state and leave query answering to the engine.
    pub(crate) fn set_query_passthrough(&self, enabled: bool) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::SetQueryPassthrough { enabled, reply })
    }

    pub(crate) fn set_clipboard_target(&self, target: Option<u128>) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::SetClipboardTarget { target, reply })
    }
    pub(crate) fn drain_clipboard(&self, target: u128) -> Result<Vec<cleat_protocol::clipboard::ClipboardEvent>, String> {
        self.request_result(|reply| SessionCommand::DrainClipboard { target, reply })
    }
    pub(crate) fn clipboard_supported(&self) -> Result<bool, String> {
        self.request_result(|reply| SessionCommand::ClipboardSupported { reply })
    }
    pub(crate) fn clipboard_loss(&self) -> Result<u64, String> {
        self.request_result(|reply| SessionCommand::ClipboardLoss { reply })
    }
    pub(crate) fn subscribe_raw_output(&self) -> Result<RawOutputTap, String> {
        let (reply, recv) = mpsc::channel();
        self.tx.send(SessionCommand::SubscribeRawOutput { reply }).map_err(|_| "session actor is not running".to_string())?;
        recv.recv().map_err(|_| "session actor did not reply".to_string())
    }

    pub(crate) fn recover_raw_output(&self, capabilities: Vec<vt::ClientCapabilities>) -> Result<RawOutputRecovery, String> {
        self.request_result(|reply| SessionCommand::RecoverRawOutput { capabilities, reply })
    }

    /// Internal acknowledgement; attach/send/provider wiring follows in #328.
    pub(crate) fn acknowledge_program_status(&self) {
        if let Some(tracker) = &self.program_status {
            tracker.acknowledge();
        }
    }

    pub(crate) fn program_status_available(&self) -> bool {
        self.program_status.is_some()
    }
    pub(crate) fn has_program_status(&self) -> bool {
        self.program_status.as_ref().is_some_and(|tracker| !tracker.is_empty())
    }
    pub(crate) fn program_status_matches(&self, states: &[cleat_protocol::program_status::ProgramState]) -> bool {
        self.program_status.as_ref().is_some_and(|tracker| tracker.matches_states(states))
    }
    pub(crate) fn program_status_since(&self, generation: Option<u64>) -> Option<ProgramStatusObservation> {
        match &self.program_status {
            Some(tracker) => tracker
                .observations_since(generation)
                .map(|(generation, records, roles, reported)| (generation, true, records, roles, reported)),
            None => (generation != Some(0)).then(|| (0, false, Vec::new(), Vec::new(), false)),
        }
    }

    pub(crate) fn program_status_tracker(&self) -> Option<&crate::program_status::ProgramStatusTracker> {
        self.program_status.as_ref()
    }

    pub(crate) fn inspect(&self, has_controller: bool, watcher_count: usize) -> Result<InspectResult, String> {
        self.request_result(|reply| SessionCommand::Inspect { has_controller, watcher_count, reply })
    }

    pub(crate) fn apply_attach_state(&self, cols: u16, rows: u16, capabilities: vt::ClientCapabilities) -> Result<RawOutputReplay, String> {
        self.request_result(|reply| SessionCommand::ApplyAttachState { cols, rows, capabilities, reply })
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::Resize { cols, rows, reply })
    }

    pub(crate) fn set_cell_size(&self, cell_width_px: u32, cell_height_px: u32) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::SetCellSize { cell_width_px, cell_height_px, reply })
    }

    pub(crate) fn controller_input(&self, source: u128, event: cleat_protocol::provider::TerminalInputEvent) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::ControllerInput { source, event: Box::new(event), reply })
    }

    #[cfg(all(test, unix))]
    pub(crate) fn begin_send(
        &self,
        text: Vec<u8>,
        mode: SendMode,
        preconditions: SendPreconditions,
        marker_name: Option<String>,
    ) -> Result<Receiver<Result<SendOutcome, SendError>>, String> {
        self.begin_keyed_send(text, mode, preconditions, marker_name, None)
    }

    pub(crate) fn begin_keyed_send(
        &self,
        text: Vec<u8>,
        mode: SendMode,
        preconditions: SendPreconditions,
        marker_name: Option<String>,
        key: Option<String>,
    ) -> Result<Receiver<Result<SendOutcome, SendError>>, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(SessionCommand::Send { text, mode, preconditions, marker_name, key, reply })
            .map_err(|_| "session actor unavailable".to_string())?;
        Ok(rx)
    }

    pub(crate) fn begin_clear_draft(
        &self,
        draft: &str,
        keys: Vec<u8>,
        preconditions: SendPreconditions,
        marker_name: Option<String>,
        keeping: DraftKeeping,
    ) -> Result<Receiver<Result<SendOutcome, SendError>>, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(SessionCommand::ClearDraft { draft: draft.into(), keys, preconditions, marker_name, keeping, reply })
            .map_err(|_| "session actor unavailable".to_string())?;
        Ok(rx)
    }

    /// Paste every set-aside draft into an empty composer, without Enter.
    pub(crate) fn begin_restore_drafts(&self, controller_idle: Duration) -> Result<Receiver<Result<SendOutcome, SendError>>, String> {
        let selector = terminal_screen::Selector::parse("composer[value='']").map_err(|error| error.to_string())?;
        let preconditions = SendPreconditions { controller_idle: Some(controller_idle), selector: Some(selector) };
        let (reply, rx) = mpsc::channel();
        self.tx.send(SessionCommand::RestoreDrafts { preconditions, reply }).map_err(|_| "session actor unavailable".to_string())?;
        Ok(rx)
    }

    pub(crate) fn write_input(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::WriteInput { bytes, reply })
    }

    pub(crate) fn application_wheel(&self, event: SessionWheelEvent) -> Result<usize, String> {
        self.request_result(|reply| SessionCommand::ApplicationWheel { event, reply })
    }

    pub(crate) fn key(&self, source: u128, event: cleat_protocol::provider::TerminalKeyEvent) -> Result<usize, String> {
        self.request_result(|reply| SessionCommand::Key { source, event: Box::new(event), reply })
    }
    pub(crate) fn retain_input_sources(&self, sources: Vec<u128>) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::RetainInputSources { sources, reply })
    }
    pub(crate) fn release_input(&self, source: u128) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::ReleaseInput { source, reply })
    }

    pub(crate) fn mouse(&self, source: u128, event: SessionMouseEvent) -> Result<usize, String> {
        self.request_result(|reply| SessionCommand::Mouse { source, event, reply })
    }

    pub(crate) fn paste(&self, text: Vec<u8>) -> Result<usize, String> {
        self.request_result(|reply| SessionCommand::Paste { text, reply })
    }

    pub(crate) fn replay_payload(&self, capabilities: vt::ClientCapabilities) -> Result<RawOutputReplay, String> {
        self.request_result(|reply| SessionCommand::ReplayPayload { capabilities, reply })
    }

    pub(crate) fn screen_tree(&self) -> Result<terminal_screen::ScreenTree, String> {
        self.request_result(|reply| SessionCommand::ScreenTree { reply })
    }

    pub(crate) fn full_snapshot(&self) -> Result<TerminalSnapshot, String> {
        self.request_result(|reply| SessionCommand::FullSnapshot { reply })
    }

    /// Render for the packet cache; `None` while a synchronized-output batch
    /// withholds publication (the cache already holds the retained frame).
    pub(crate) fn packet_render(&self, full: bool) -> Result<Option<cleat_protocol::image_delivery::RenderBundle>, String> {
        self.request_result(|reply| SessionCommand::PacketRender { full, reply })
    }

    pub(crate) fn capture_text(&self) -> Result<String, String> {
        self.request_result(|reply| SessionCommand::CaptureText { reply })
    }

    pub(crate) fn validate_text_matching(&self) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::ValidateTextMatching { reply })
    }

    pub(crate) fn screen_contains(&self, text: String) -> Result<bool, String> {
        self.request_result(|reply| SessionCommand::ScreenContains { text, reply })
    }

    pub(crate) fn last_pty_output_at(&self) -> Result<Option<Instant>, String> {
        self.request_result(|reply| SessionCommand::LastPtyOutputAt { reply })
    }

    pub(crate) fn release_attachment_view(&self, id: u128) {
        let _ = self.tx.send(SessionCommand::ReleaseAttachmentView { id });
    }

    pub(crate) fn enqueue_screen_activity_flush(&self) -> Result<(), String> {
        self.tx.send(SessionCommand::FlushScreenActivity).map_err(|_| "session actor is not running".to_string())
    }

    pub(crate) fn flush_recording(&self) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::FlushRecording { reply })
    }

    pub(crate) fn recording(&self) -> Result<cleat_protocol::protocol::RecordingInspect, String> {
        self.request_result(|reply| SessionCommand::Recording { reply })
    }

    pub(crate) fn record_attach(&self) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::RecordAttach { reply })
    }

    pub(crate) fn record_detach(&self) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::RecordDetach { reply })
    }

    pub(crate) fn write_input_with_mark(&self, bytes: Vec<u8>, marker_name: String) -> Result<u64, String> {
        self.request_result(|reply| SessionCommand::WriteInputWithMark { bytes, marker_name, reply })
    }

    pub(crate) fn paste_with_mark(&self, text: Vec<u8>, marker_name: String) -> Result<u64, String> {
        self.request_result(|reply| SessionCommand::PasteWithMark { text, marker_name, reply })
    }

    pub(crate) fn set_recording(&self, enable: bool, only_if_off: bool) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::SetRecording { enable, only_if_off, reply })
    }

    pub(crate) fn discard_recording(&self, restart: bool) -> Result<Option<u64>, String> {
        self.request_result(|reply| SessionCommand::DiscardRecording { restart, reply })
    }

    pub(crate) fn mark(&self, name: Option<String>) -> Result<u64, String> {
        self.request_result(|reply| SessionCommand::Mark { name, reply })
    }

    pub(crate) fn update_tags(&self, add: Vec<String>, remove: Vec<String>) -> Result<Vec<String>, String> {
        self.request_result(|reply| SessionCommand::UpdateTags { add, remove, reply })
    }

    pub(crate) fn set_recognizer(&self, id: String) -> Result<Vec<String>, String> {
        self.request_result(|reply| SessionCommand::SetRecognizer { id, reply })
    }

    pub(crate) fn resolve_marker(&self, name: String) -> Result<Option<u64>, String> {
        self.request_result(|reply| SessionCommand::ResolveMarker { name, reply })
    }

    pub(crate) fn resolve_next_marker_after(&self, after: u64) -> Result<Option<u64>, String> {
        self.request_result(|reply| SessionCommand::ResolveNextMarker { after, reply })
    }

    #[cfg(unix)]
    pub(crate) fn terminate_tree(&self) -> Result<crate::platform::signals::TreeTermination, String> {
        self.request_result(|reply| SessionCommand::TerminateTree { reply })
    }

    pub(crate) fn dispatch_signal(&self, signal: i32, target: SignalTarget) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::DispatchSignal { signal, target, reply })
    }

    pub(crate) fn should_keep_session_dir(&self) -> Result<bool, String> {
        self.request_result(|reply| SessionCommand::ShouldKeepSessionDir { reply })
    }

    #[cfg(unix)]
    pub(crate) fn prepare_transfer(&self) -> Result<crate::session_runtime::TransferSource, String> {
        self.request_result(|reply| SessionCommand::PrepareTransfer { reply })
    }

    /// Stop reading the PTY and return the output read since the transfer
    /// snapshot. Follow with [`Self::commit_transfer`] or [`Self::abort_transfer`].
    #[cfg(unix)]
    pub(crate) fn release_transfer(&self) -> Result<Vec<u8>, String> {
        self.request_result(|reply| SessionCommand::ReleaseTransfer { reply })
    }

    /// Keep the session here and resume reading the PTY.
    #[cfg(unix)]
    pub(crate) fn abort_transfer(&self) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::AbortTransfer { reply })
    }

    /// Returns the pid this host must keep reaping for the adopter.
    #[cfg(unix)]
    pub(crate) fn commit_transfer(&self, epoch: u64, address: String) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::CommitTransfer { epoch, address, reply })
    }

    #[cfg(unix)]
    pub(crate) fn resume_adopted(&self, tail: Vec<u8>) -> Result<(), String> {
        self.request_result(|reply| SessionCommand::ResumeAdopted { tail, reply })
    }
}

/// How long `Drop` waits inline for the worker before handing the join to a
/// reaper thread. Covers the common case (the worker honors Stop within one
/// pump slice, tens of ms) without ever stalling the servicing thread on a
/// wedged worker.
const ACTOR_DROP_INLINE_WAIT: Duration = Duration::from_millis(100);

impl Drop for SessionActor {
    fn drop(&mut self) {
        let _ = self.tx.send(SessionCommand::Stop { terminate: true });
        if let Some(worker) = self.worker.take() {
            // Drop runs on the daemon's servicing thread, which must never
            // block long on one session (ADR 0004) — the residual inline
            // bound here is deliberately small and the slow path moves off
            // the shared thread entirely. The worker still runs its own
            // teardown (child terminate, recording flush) whenever it
            // finishes; the reaper just collects it.
            let deadline = Instant::now() + ACTOR_DROP_INLINE_WAIT;
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if worker.is_finished() {
                let _ = worker.join();
            } else {
                thread::spawn(move || {
                    let _ = worker.join();
                });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PumpOutcome {
    Clean,
    PartialUnknown,
    Full,
}

struct PumpResult {
    outcome: PumpOutcome,
    chunks: Vec<Arc<[u8]>>,
}

struct Submission {
    enter_at: Instant,
    marker_offset: Option<u64>,
    reply: mpsc::Sender<Result<SendOutcome, SendError>>,
}

struct SessionActorLoopState {
    controller: ControllerActivity,
    submission: Option<Submission>,
    controller_queue: ControllerReplayQueue,
    images: cleat_protocol::image_delivery::CaptureImages,
    observation: ObservationState,
    presentation: PresentationGate,
    exited: bool,
    exit: Option<ChildExit>,
    /// The PTY is not read while set: an adoption awaiting its commit, or a
    /// release awaiting its commit or abort.
    pty_paused: bool,
    queries_forwarded_to_client: bool,
    raw_output_taps: Vec<SyncSender<RawOutputChunk>>,
    last_raw_output_sequence: u64,
    /// Shared with the [`SessionActor`] handle so hosts poll without a round trip.
    clipboard: crate::clipboard::SharedClipboard,
}

fn pump_session_runtime(
    runtime: &mut SessionRuntime,
    exited: &mut bool,
    exit: &mut Option<ChildExit>,
    queries_forwarded_to_client: bool,
) -> Result<PumpResult, String> {
    let mut exited_now = false;
    if !*exited {
        if let Some(code) = runtime.child_exit_if_exited()? {
            runtime.record_exit(code);
            *exited = true;
            *exit = Some(code);
            exited_now = true;
        }
    }
    let output = if exited_now {
        let output = runtime.drain_output_after_exit(queries_forwarded_to_client)?;
        runtime.program_ended();
        output
    } else if *exited {
        PtyOutput { chunks: Vec::new() }
    } else {
        runtime.read_available_output(queries_forwarded_to_client)?
    };
    let outcome = if exited_now {
        PumpOutcome::Full
    } else if !output.chunks.is_empty() {
        PumpOutcome::PartialUnknown
    } else {
        PumpOutcome::Clean
    };
    Ok(PumpResult { outcome, chunks: output.chunks })
}

fn mark_full_and_wake(observation: &mut ObservationState, rows: u16, wake: &WakeCallback) {
    if observation.mark_full(rows) {
        wake();
    }
}

fn mark_partial_unknown_and_wake(observation: &mut ObservationState, wake: &WakeCallback) {
    if observation.mark_partial_unknown() {
        wake();
    }
}

/// Record that the host observed `generation`, re-arming the wake if the
/// session is still dirty afterwards.
///
/// Wakes are edge-triggered on the clean-to-dirty transition. Output that
/// arrives between a host's render and its (asynchronous) observation of that
/// render advances the generation while the session is already dirty, so it
/// fires no wake of its own; a stale observation then leaves the session dirty
/// with no wake pending. Waking again here gives the host the edge it missed.
fn mark_observed_and_wake(observation: &mut ObservationState, generation: u64, wake: &WakeCallback) -> bool {
    let marked = observation.mark_observed(generation);
    if marked && observation.dirty() != DirtyState::Clean {
        wake();
    }
    marked
}

fn sync_terminal_modes_and_wake(runtime: &SessionRuntime, observation: &mut ObservationState, wake: &WakeCallback) {
    if let Ok(terminal_modes) = runtime.terminal_mode_state() {
        if observation.sync_terminal_modes(terminal_modes) {
            wake();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn session_actor_loop(
    mut runtime: SessionRuntime,
    wake: WakeCallback,
    observation: ObservationState,
    ready: mpsc::Sender<Result<(ScreenActivityTracker, Option<crate::program_status::ProgramStatusTracker>), String>>,
    rx: mpsc::Receiver<SessionCommand>,
    #[cfg(unix)] command_wake: CommandWakeReader,
    pty_paused: bool,
    clipboard: crate::clipboard::SharedClipboard,
) {
    let mut state = SessionActorLoopState {
        controller: ControllerActivity::from_history(runtime.controller_input_history.clone()),
        submission: None,
        controller_queue: Default::default(),
        images: Default::default(),
        observation,
        presentation: PresentationGate::default(),
        exited: false,
        exit: None,
        pty_paused,
        queries_forwarded_to_client: false,
        raw_output_taps: Vec::new(),
        last_raw_output_sequence: 0,
        clipboard,
    };
    state.clipboard.set_supported(runtime.clipboard_supported());
    // Initialization/reconstructed history is never a live effect source.
    let _ = runtime.drain_clipboard();
    let _ = ready.send(Ok((runtime.screen_activity_tracker(), runtime.program_status_tracker())));
    loop {
        finish_submission(&mut runtime, &mut state, &wake);
        runtime.recognize();
        // Exit has been reaped and final output drained. EOF remains readable
        // forever, so monitoring the PTY here would turn an idle retained
        // terminal into a busy loop. Keep its state available for commands,
        // but do no background work until one arrives.
        if state.exited || state.pty_paused {
            let Ok(command) = rx.recv() else { break };
            #[cfg(unix)]
            command_wake.drain();
            if session_actor_handle_command(command, &mut runtime, &mut state, &wake) {
                break;
            }
            continue;
        }
        #[cfg(unix)]
        {
            let deadline = state
                .presentation
                .deadline()
                .into_iter()
                .chain(state.submission.as_ref().map(|s| s.enter_at))
                .chain(runtime.recognition_deadline())
                .min();
            let timeout = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            let readiness = match wait_actor_ready(runtime.pty_child(), command_wake.raw_fd(), timeout) {
                Ok(readiness) => readiness,
                Err(_) => {
                    let _ = runtime.dispatch_signal(POSIX_SIGTERM, SignalTarget::Leader);
                    break;
                }
            };
            if readiness.command_readable {
                command_wake.drain();
                if drain_session_commands(&rx, &mut runtime, &mut state, &wake) {
                    break;
                }
            }
            if readiness.pty_readable {
                session_actor_pump(&mut runtime, &mut state, &wake);
            } else if state.presentation.expired(Instant::now()) {
                reconcile_presentation(&mut runtime, &mut state, &wake);
            }
        }
        #[cfg(not(unix))]
        {
            match rx.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok(command) => {
                    if session_actor_handle_command(command, &mut runtime, &mut state, &wake) {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    session_actor_pump(&mut runtime, &mut state, &wake);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = runtime.dispatch_signal(POSIX_SIGTERM, SignalTarget::Leader);
                    break;
                }
            }
        }
    }
}

#[cfg(unix)]
fn drain_session_commands(
    rx: &mpsc::Receiver<SessionCommand>,
    runtime: &mut SessionRuntime,
    state: &mut SessionActorLoopState,
    wake: &WakeCallback,
) -> bool {
    loop {
        match rx.try_recv() {
            Ok(command) => {
                if session_actor_handle_command(command, runtime, state, wake) {
                    return true;
                }
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                let _ = runtime.dispatch_signal(POSIX_SIGTERM, SignalTarget::Leader);
                return true;
            }
        }
    }
}

fn session_actor_handle_command(
    command: SessionCommand,
    runtime: &mut SessionRuntime,
    state: &mut SessionActorLoopState,
    wake: &WakeCallback,
) -> bool {
    finish_submission(runtime, state, wake);
    let mut stop = false;
    match command {
        SessionCommand::SetClipboardTarget { target, reply } => {
            // Discard parser effects created by initialization or an adoption tail.
            let _ = runtime.drain_clipboard();
            state.clipboard.lock().set_target(target);
            let _ = reply.send(Ok(()));
        }
        SessionCommand::DrainClipboard { target, reply } => {
            let _ = reply.send(Ok(state.clipboard.lock().drain(target)));
        }
        SessionCommand::ClipboardSupported { reply } => {
            let _ = reply.send(Ok(runtime.clipboard_supported()));
        }
        SessionCommand::ClipboardLoss { reply } => {
            let _ = reply.send(Ok(state.clipboard.lock().queue.dropped));
        }
        SessionCommand::Resize { cols, rows, reply } => {
            // Nothing redraws an exited program's screen, and the alternate
            // screen does not reflow: keep its last frame, clipped by smaller
            // clients, instead of losing what a shrink would drop.
            if state.exited {
                let _ = reply.send(Ok(()));
                return false;
            }
            let cols = cols.max(1);
            let rows = rows.max(1);
            let result = runtime.resize(cols, rows).map(|_| {
                mark_full_and_wake(&mut state.observation, rows, wake);
            });
            let _ = reply.send(result);
        }
        SessionCommand::SetCellSize { cell_width_px, cell_height_px, reply } => {
            let result = runtime.set_cell_size(cell_width_px, cell_height_px).map(|_| {
                let rows = runtime.inspect(false, 0).terminal.rows;
                mark_full_and_wake(&mut state.observation, rows, wake);
            });
            let _ = reply.send(result);
        }
        SessionCommand::SetAttachmentView { id, command, reply } => {
            let _ = reply.send(runtime.set_attachment_view(id, command));
        }
        SessionCommand::CaptureAttachmentView { id, reply } => {
            let result = runtime.capture_attachment_view(id).map(|frame| {
                frame.map(|mut frame| {
                    frame.update.render_generation = state.observation.render_generation;
                    frame
                })
            });
            let _ = reply.send(result);
        }
        SessionCommand::ReleaseAttachmentView { id } => runtime.release_attachment_view(id),
        SessionCommand::Focus { focused, reply } => {
            let result = if state.submission.is_some() {
                state.controller_queue.push(QueuedControllerInput::Focus(focused))
            } else {
                runtime.focus(focused)
            };
            let _ = reply.send(result);
        }
        SessionCommand::ControllerInput { source, event, reply } => {
            let event = *event;
            if runtime.input_transfer_pending() || state.pty_paused || state.exited {
                let _ = reply.send(Err("controller input refused: session transferring or unavailable".into()));
                return false;
            }
            let active = controller_event_is_activity(&event);
            if active {
                if let Some(tracker) = runtime.program_status_tracker() {
                    tracker.acknowledge();
                }
            }
            let result = if state.submission.is_some() {
                let result = state.controller_queue.push(QueuedControllerInput::Event { source, event });
                if result.is_ok() && active {
                    // Quiet time measures controller admission, not the later replay write.
                    state.controller.accepted(Instant::now());
                }
                result
            } else {
                // Pump before writing so pre-existing output cannot satisfy this input's fence.
                session_actor_pump(runtime, state, wake);
                let expected = controller_expected_echo(&event);
                let result = write_controller_event(runtime, source, event);
                if let Ok(written) = result {
                    if active {
                        state.controller.accepted(Instant::now());
                    }
                    if written {
                        state.controller.written(expected);
                    }
                }
                result.map(|_| ())
            };
            let _ = reply.send(result);
        }
        SessionCommand::Send { text, mode, preconditions, marker_name, key, reply } => {
            // Before every guard: a repeat must not be refused as busy, or by a
            // selector the first send already changed.
            if let Some(at) = key.as_deref().and_then(|key| runtime.submitted_key_at(key)) {
                let _ = reply.send(Ok(SendOutcome { marker_offset: None, already_submitted_at: Some(at) }));
                return false;
            }
            let result = guarded_transaction(runtime, state, wake, &preconditions, |runtime| {
                let marker_offset = marker_name.map(|name| runtime.mark(Some(name))).transpose()?;
                match mode {
                    SendMode::Paste | SendMode::Submit => {
                        route_paste_on_actor(runtime, &text)?;
                    }
                    SendMode::Type { enter } => {
                        let mut bytes = text;
                        if enter {
                            bytes.push(b'\r');
                        }
                        runtime.write_input(&bytes)?;
                    }
                }
                Ok(marker_offset)
            });
            if result.is_ok() {
                if let Some(key) = key {
                    runtime.record_submitted_key(key);
                }
            }
            match result {
                Ok(marker_offset) if mode == SendMode::Submit => {
                    state.submission = Some(Submission { enter_at: Instant::now() + SUBMIT_ENTER_DELAY, marker_offset, reply });
                }
                result => {
                    let _ = reply.send(result.map(|marker_offset| SendOutcome { marker_offset, already_submitted_at: None }));
                }
            }
        }
        SessionCommand::ClearDraft { draft, keys, preconditions, marker_name, keeping, reply } => {
            let result = guarded_transaction(runtime, state, wake, &preconditions, |runtime| {
                if keeping == DraftKeeping::SetAside {
                    refuse_while_transferring(runtime)?;
                }
                let marker_offset = marker_name.map(|name| runtime.mark(Some(name))).transpose()?;
                // Before the write: one that fails partway may still delete some of the draft.
                if keeping == DraftKeeping::SetAside {
                    runtime.set_draft_aside(draft);
                }
                runtime.write_input(&keys)?;
                Ok(marker_offset)
            });
            let _ = reply.send(result.map(|marker_offset| SendOutcome { marker_offset, already_submitted_at: None }));
        }
        SessionCommand::RestoreDrafts { preconditions, reply } => {
            let result = match runtime.set_aside_text() {
                None => Ok(()),
                Some(text) => guarded_transaction(runtime, state, wake, &preconditions, |runtime| {
                    refuse_while_transferring(runtime)?;
                    route_paste_on_actor(runtime, text.as_bytes())?;
                    runtime.drop_set_aside();
                    Ok(())
                }),
            };
            let _ = reply.send(result.map(|()| SendOutcome::default()));
        }
        SessionCommand::WriteInput { bytes, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: automation input refused".into())
            } else {
                runtime.write_input(&bytes)
            };
            let _ = reply.send(result);
        }
        SessionCommand::Wheel { event, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: wheel input refused".into())
            } else {
                route_wheel_event_on_actor(wake, runtime, &mut state.observation, event, true)
            };
            let _ = reply.send(result);
        }
        SessionCommand::ApplicationWheel { event, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: wheel input refused".into())
            } else {
                route_wheel_event_on_actor(wake, runtime, &mut state.observation, event, false)
            };
            let _ = reply.send(result);
        }
        SessionCommand::RetainInputSources { sources, reply } => {
            let result = if state.submission.is_some() {
                state.controller_queue.push(QueuedControllerInput::Retain(sources))
            } else {
                runtime.retain_input_sources(&sources)
            };
            let _ = reply.send(result);
        }
        SessionCommand::Key { source, event, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: direct key input refused".into())
            } else {
                runtime.key(source, *event)
            };
            let _ = reply.send(result);
        }
        SessionCommand::ReleaseInput { source, reply } => {
            let result = if state.submission.is_some() {
                state.controller_queue.push(QueuedControllerInput::Release(source))
            } else {
                runtime.release_input(source)
            };
            let _ = reply.send(result);
        }
        SessionCommand::Mouse { source, event, reply } => {
            let result =
                if state.submission.is_some() { Err("submission busy: mouse input refused".into()) } else { runtime.mouse(source, event) };
            let _ = reply.send(result);
        }
        SessionCommand::Paste { text, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: automation paste refused".into())
            } else {
                route_paste_on_actor(runtime, &text)
            };
            let _ = reply.send(result);
        }
        SessionCommand::ScrollViewport { command, reply } => {
            let result = runtime.scroll_viewport(command).inspect(|outcome| {
                if *outcome == ViewportCommandOutcome::Moved {
                    let rows = runtime.inspect(false, 0).terminal.rows;
                    mark_full_and_wake(&mut state.observation, rows, wake);
                }
            });
            let _ = reply.send(result);
        }
        SessionCommand::Snapshot { reply } => {
            sync_terminal_modes_and_wake(runtime, &mut state.observation, wake);
            let result = runtime.snapshot(state.observation.pending_dirty()).map(|mut snapshot| {
                state.observation.annotate_snapshot(&mut snapshot);
                snapshot
            });
            let _ = reply.send(result);
        }
        SessionCommand::RenderUpdate { reply } => {
            sync_terminal_modes_and_wake(runtime, &mut state.observation, wake);
            let observation = &state.observation;
            let result = state.presentation.present(|| {
                runtime.render_update(observation.pending_dirty()).map(|mut update| {
                    observation.annotate_render_update(&mut update);
                    update
                })
            });
            let _ = reply.send(result);
        }
        SessionCommand::PacketRender { full, reply } => {
            if full {
                session_actor_pump(runtime, state, wake);
            }
            sync_terminal_modes_and_wake(runtime, &mut state.observation, wake);
            let result = (|| {
                // The host already holds the retained presentation; send nothing.
                if state.presentation.withholding() {
                    return Ok(None);
                }
                let mut update = runtime.render_update(if full { DirtyState::Full } else { state.observation.pending_dirty() })?;
                if full {
                    update.render_generation = state.observation.render_generation;
                    update.dirty = DirtyState::Full;
                } else {
                    state.observation.annotate_render_update(&mut update);
                }
                let images = state.images.capture(&update.image_resources, |id, generation, callback| {
                    runtime.with_image_resource_data(id, generation, callback)
                })?;
                state.presentation.retain(&update);
                Ok(Some(cleat_protocol::image_delivery::RenderBundle::live(update, images)))
            })();
            if let Ok(Some(bundle)) = &result {
                // The daemon cache owns this captured generation, independently
                // of when each attachment acknowledges its delivered view.
                state.observation.mark_observed(bundle.packet.update.render_generation);
            }
            let _ = reply.send(result);
        }
        SessionCommand::ScreenTree { reply } => {
            session_actor_pump(runtime, state, wake);
            let result = runtime.render_update(DirtyState::Full).and_then(|mut update| {
                // Reading the VT consumes its row damage. Keep unpublished damage
                // as a full render request without inventing a new generation.
                if state.observation.pending_dirty() != DirtyState::Clean {
                    state.observation.dirty = DirtyState::Full;
                    state.observation.dirty_rows.clear();
                    state.observation.publish_mirror();
                }
                // Query snapshots retain every row, even after packet publication.
                update.render_generation = state.observation.render_generation;
                let grid = crate::screen_query::grid_from_update(update)?;
                let mut tree = terminal_screen::analyze(&grid);
                // Attach the latest completed observation; a query must not
                // force another recognition pass or advance its confirmations.
                runtime.attach_recognizer_roles(&mut tree);
                Ok(tree)
            });
            let _ = reply.send(result);
        }
        SessionCommand::FullSnapshot { reply } => {
            session_actor_pump(runtime, state, wake);
            let _ = reply.send(runtime.snapshot(DirtyState::Full));
        }
        SessionCommand::ImageResourceData { image_id, generation, mut callback, reply } => {
            let result = runtime.with_image_resource_data(image_id, generation, &mut callback);
            let _ = reply.send(result);
        }
        SessionCommand::Inspect { has_controller, watcher_count, reply } => {
            let mut inspect = runtime.inspect(has_controller, watcher_count);
            inspect.controller_input_generation = state.controller.generation;
            inspect.last_controller_input_at = state.controller.unix_ms;
            inspect.controller_fence = state.controller.fence(Instant::now());
            let _ = reply.send(Ok(inspect));
        }
        SessionCommand::ApplyAttachState { cols, rows, capabilities, reply } => {
            let cols = cols.max(1);
            let rows = rows.max(1);
            // Like a resize, attaching keeps an exited program's last frame.
            let payload = if state.exited {
                runtime.replay_payload(&capabilities)
            } else {
                runtime.apply_attach_state(cols, rows, &capabilities).inspect(|_| {
                    mark_full_and_wake(&mut state.observation, rows, wake);
                })
            };
            let result = payload.map(|payload| RawOutputReplay { payload, through_sequence: state.last_raw_output_sequence });
            let _ = reply.send(result);
        }
        SessionCommand::ReplayPayload { capabilities, reply } => {
            let result = runtime
                .replay_payload(&capabilities)
                .map(|payload| RawOutputReplay { payload, through_sequence: state.last_raw_output_sequence });
            let _ = reply.send(result);
        }
        SessionCommand::CaptureText { reply } => {
            let _ = reply.send(runtime.capture_text());
        }
        SessionCommand::ValidateTextMatching { reply } => {
            let _ = reply.send(runtime.validate_text_matching());
        }
        SessionCommand::ScreenContains { text, reply } => {
            let _ = reply.send(Ok(runtime.screen_contains(&text)));
        }
        SessionCommand::LastPtyOutputAt { reply } => {
            let _ = reply.send(Ok(runtime.last_pty_output_at()));
        }
        SessionCommand::FlushScreenActivity => {
            // A held batch's damage belongs to the frame published after it.
            // Output may arrive after the daemon captures a packet but before
            // this queued flush executes. Keep deferred VT damage until that
            // newer generation has actually been observed by the renderer.
            runtime.flush_screen_activity(!state.presentation.is_held() && state.observation.pending_dirty() == DirtyState::Clean);
        }
        SessionCommand::FlushRecording { reply } => {
            runtime.flush_recording();
            let _ = reply.send(Ok(()));
        }
        SessionCommand::Recording { reply } => {
            let _ = reply.send(Ok(runtime.recording()));
        }
        SessionCommand::RecordAttach { reply } => {
            runtime.record_attach();
            let _ = reply.send(Ok(()));
        }
        SessionCommand::RecordDetach { reply } => {
            runtime.record_detach();
            let _ = reply.send(Ok(()));
        }
        SessionCommand::WriteInputWithMark { bytes, marker_name, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: automation input refused".into())
            } else {
                runtime.write_input_with_mark(&bytes, marker_name)
            };
            let _ = reply.send(result);
        }
        SessionCommand::PasteWithMark { text, marker_name, reply } => {
            let result = if state.submission.is_some() {
                Err("submission busy: automation input refused".into())
            } else {
                runtime.encode_paste(&text).and_then(|bytes| runtime.write_input_with_mark(&bytes, marker_name))
            };
            let _ = reply.send(result);
        }
        SessionCommand::SetRecording { enable, only_if_off, reply } => {
            let _ = reply.send(runtime.set_recording(enable, only_if_off));
        }
        SessionCommand::DiscardRecording { restart, reply } => {
            let _ = reply.send(runtime.discard_recording(restart));
        }
        SessionCommand::Mark { name, reply } => {
            let _ = reply.send(runtime.mark(name));
        }
        SessionCommand::SetRecognizer { id, reply } => {
            let _ = reply.send(runtime.set_recognizer(&id));
        }
        SessionCommand::UpdateTags { add, remove, reply } => {
            let _ = reply.send(Ok(runtime.update_tags(add, remove)));
        }
        SessionCommand::ResolveMarker { name, reply } => {
            let _ = reply.send(Ok(runtime.resolve_marker(&name)));
        }
        SessionCommand::ResolveNextMarker { after, reply } => {
            let _ = reply.send(Ok(runtime.resolve_next_marker_after(after)));
        }
        #[cfg(unix)]
        SessionCommand::TerminateTree { reply } => {
            let _ = reply.send(runtime.terminate_tree());
        }
        SessionCommand::DispatchSignal { signal, target, reply } => {
            let _ = reply.send(runtime.dispatch_signal(signal, target));
        }
        SessionCommand::ShouldKeepSessionDir { reply } => {
            let _ = reply.send(Ok(runtime.should_keep_session_dir()));
        }
        SessionCommand::MarkObserved { generation, reply } => {
            let _ = reply.send(mark_observed_and_wake(&mut state.observation, generation, wake));
        }
        SessionCommand::ScrollbackExtent { reply } => {
            let extent = runtime.scrollback_extent().unwrap_or_else(|_| TerminalScrollbackExtent {
                normal_scrollback_rows: 0,
                live_rows: runtime.inspect(false, 0).terminal.rows,
                alternate_screen: false,
            });
            let _ = reply.send(extent);
        }
        SessionCommand::ScrollbarState { reply } => {
            let scrollbar = runtime.scrollbar_state().unwrap_or_else(|_| {
                TerminalScrollbarState::for_live_viewport(TerminalViewportKind::LiveNormal, runtime.inspect(false, 0).terminal.rows)
            });
            let _ = reply.send(scrollbar);
        }
        SessionCommand::SetQueryPassthrough { enabled, reply } => {
            state.queries_forwarded_to_client = enabled;
            let _ = reply.send(Ok(()));
        }
        SessionCommand::SubscribeRawOutput { reply } => {
            let (tx, rx) = mpsc::sync_channel(RAW_OUTPUT_TAP_CHUNKS);
            state.raw_output_taps.push(tx);
            let _ = reply.send(RawOutputTap { rx });
        }
        SessionCommand::RecoverRawOutput { capabilities, reply } => {
            let result = capabilities.iter().map(|capabilities| runtime.replay_payload(capabilities)).collect::<Result<Vec<_>, _>>().map(
                |payloads| {
                    let (tx, rx) = mpsc::sync_channel(RAW_OUTPUT_TAP_CHUNKS);
                    state.raw_output_taps.push(tx);
                    RawOutputRecovery { tap: RawOutputTap { rx }, payloads }
                },
            );
            let _ = reply.send(result);
        }
        #[cfg(unix)]
        SessionCommand::PrepareTransfer { reply } => {
            runtime.controller_input_history = state.controller.history();
            let result = if state.exited || state.submission.is_some() {
                Err(format!("session {} has exited or submission is busy", runtime.session_id()))
            } else {
                runtime.prepare_transfer()
            };
            if result.is_ok() {
                state.clipboard.lock().suspend();
            }
            let _ = reply.send(result);
        }
        #[cfg(unix)]
        SessionCommand::ReleaseTransfer { reply } => {
            // Drain what is already readable first so the tail ends at a
            // quiet point, then stop reading until commit or abort.
            session_actor_pump(runtime, state, wake);
            let result = if state.exited {
                runtime.abort_transfer();
                Err(format!("session {} exited during the transfer", runtime.session_id()))
            } else {
                runtime.transfer_tail()
            };
            state.pty_paused = result.is_ok();
            let _ = reply.send(result);
        }
        #[cfg(unix)]
        SessionCommand::AbortTransfer { reply } => {
            runtime.abort_transfer();
            state.clipboard.lock().resume();
            state.pty_paused = false;
            let _ = reply.send(Ok(()));
        }
        #[cfg(unix)]
        SessionCommand::CommitTransfer { epoch, address, reply } => {
            runtime.commit_transfer(epoch, &address);
            let _ = reply.send(Ok(()));
        }
        #[cfg(unix)]
        SessionCommand::ResumeAdopted { tail, reply } => {
            let result = runtime.resume_adopted(&tail);
            if result.is_ok() {
                state.controller.observe_output(&tail, Instant::now());
            }
            let _ = runtime.drain_clipboard();
            state.clipboard.lock().queue.clear();
            if result.is_ok() {
                state.pty_paused = false;
                let rows = runtime.inspect(false, 0).terminal.rows;
                mark_full_and_wake(&mut state.observation, rows, wake);
            }
            let _ = reply.send(result);
        }
        SessionCommand::Stop { terminate } => {
            if terminate && !state.exited && !runtime_released(runtime) {
                let _ = runtime.dispatch_signal(POSIX_SIGTERM, SignalTarget::Leader);
            }
            stop = true;
        }
    }
    if !stop {
        session_actor_pump(runtime, state, wake);
    }
    stop
}

fn write_controller_event(
    runtime: &mut SessionRuntime,
    source: u128,
    event: cleat_protocol::provider::TerminalInputEvent,
) -> Result<bool, String> {
    use cleat_protocol::provider::TerminalInputEvent as E;
    match event {
        E::RawBytes(bytes) => runtime.write_input(&bytes).map(|_| !bytes.is_empty()),
        E::Text(event) => runtime.write_input(event.text.as_bytes()).map(|_| !event.text.is_empty()),
        E::Paste(event) => route_paste_on_actor(runtime, event.text.as_bytes()).map(|n| n > 0),
        E::Key(event) => runtime.key(source, event).map(|n| n > 0),
        _ => Err("unsupported controller input event".into()),
    }
}

/// One write by automation. Static capability validation precedes the output pump and any screen
/// read; then controller observation fence -> predicates -> first write.
fn guarded_transaction<T>(
    runtime: &mut SessionRuntime,
    state: &mut SessionActorLoopState,
    wake: &WakeCallback,
    preconditions: &SendPreconditions,
    write: impl FnOnce(&mut SessionRuntime) -> Result<T, SendError>,
) -> Result<T, SendError> {
    preconditions.selector.as_ref().map(|selector| runtime.check_selector_support(selector)).transpose()?;
    session_actor_pump(runtime, state, wake);
    if state.submission.is_some() {
        return Err(SendError::controller(ControllerRefusalCause::Busy, "submission busy"));
    }
    if state.pty_paused || state.exited {
        return Err("session unavailable".into());
    }
    guarded_write(
        runtime,
        &mut state.controller,
        preconditions,
        Instant::now(),
        |runtime, selector, require_roles| runtime.check_selector(selector, require_roles),
        write,
    )
}

/// The adopting host already has the set-aside drafts as they were: a change here would be lost.
fn refuse_while_transferring(runtime: &SessionRuntime) -> Result<(), SendError> {
    if runtime.input_transfer_pending() {
        return Err(SendError::controller(ControllerRefusalCause::Busy, "session transferring"));
    }
    Ok(())
}

fn finish_submission(runtime: &mut SessionRuntime, state: &mut SessionActorLoopState, wake: &WakeCallback) {
    if !state.submission.as_ref().is_some_and(|s| state.exited || Instant::now() >= s.enter_at) {
        return;
    }
    let submission = state.submission.take().expect("submission exists");
    let result = if state.exited { Err("session exited before submission Enter".into()) } else { runtime.write_input(b"\r") };
    // Replay accepted controller events in order after the Enter attempt, including key releases.
    // Even if Enter fails, try every admitted event to preserve input; the resulting draft is uncertain.
    let mut replay_result = Ok(());
    while let Some(input) = state.controller_queue.pop() {
        let written = match input {
            QueuedControllerInput::Event { source, event } => {
                let expected = controller_expected_echo(&event);
                let result = write_controller_event(runtime, source, event);
                if let Ok(written) = result {
                    if written {
                        state.controller.written(expected);
                    }
                }
                result
            }
            QueuedControllerInput::Release(source) => runtime.release_input(source).map(|_| false),
            QueuedControllerInput::Retain(sources) => runtime.retain_input_sources(&sources).map(|_| false),
            QueuedControllerInput::Focus(focused) => runtime.focus(focused).map(|_| false),
        };
        if replay_result.is_ok() {
            replay_result = written.map(|_| ());
        }
    }
    // An error may follow a successful Enter: callers must not infer that retrying is safe.
    let _ = submission.reply.send(
        result
            .and(replay_result)
            .map(|_| SendOutcome { marker_offset: submission.marker_offset, already_submitted_at: None })
            .map_err(SendError::from),
    );
    wake();
}

fn runtime_released(runtime: &SessionRuntime) -> bool {
    #[cfg(unix)]
    {
        runtime.is_released()
    }
    #[cfg(not(unix))]
    {
        let _ = runtime;
        false
    }
}

#[cfg(not(debug_assertions))]
fn maybe_panic_actor_for_test(_session_id: &str) {}

/// Test hook mirroring `maybe_panic_for_containment_test`: lets a lifecycle
/// test kill the actor worker thread without recording an exit, to exercise
/// the daemon's worker-died fault path.
#[cfg(debug_assertions)]
fn maybe_panic_actor_for_test(session_id: &str) {
    if std::env::var("CLEAT_TEST_PANIC_ACTOR").as_deref() == Ok(session_id) {
        panic!("test-requested actor panic for session {session_id}");
    }
}

fn session_actor_pump(runtime: &mut SessionRuntime, state: &mut SessionActorLoopState, wake: &WakeCallback) {
    if state.pty_paused {
        return;
    }
    match pump_session_runtime(runtime, &mut state.exited, &mut state.exit, state.queries_forwarded_to_client) {
        Ok(result) => {
            // Fires only on pumps that read output, so session creation
            // (whose command handling also pumps) completes first.
            if !result.chunks.is_empty() {
                for chunk in &result.chunks {
                    state.controller.observe_output(chunk, Instant::now());
                }
                maybe_panic_actor_for_test(runtime.session_id());
            }
            publish_raw_output(&mut state.raw_output_taps, &mut state.last_raw_output_sequence, &result.chunks);
            // Flush actor-side after each pump slice: the servicing loop no
            // longer round-trips into the actor for it, and recording only
            // grows when the pump runs.
            if !result.chunks.is_empty() || state.exited {
                runtime.flush_recording();
            }
            // Before marking damage, so output that opens a batch never wakes.
            reconcile_presentation(runtime, state, wake);
            match result.outcome {
                PumpOutcome::Clean => {}
                PumpOutcome::PartialUnknown => mark_partial_unknown_and_wake(&mut state.observation, wake),
                PumpOutcome::Full => {
                    let rows = runtime.inspect(false, 0).terminal.rows;
                    mark_full_and_wake(&mut state.observation, rows, wake);
                }
            }
        }
        Err(_) => {
            reconcile_presentation(runtime, state, wake);
            let rows = runtime.inspect(false, 0).terminal.rows;
            mark_full_and_wake(&mut state.observation, rows, wake);
        }
    }
    if state.exited {
        if let Some(code) = state.exit {
            state.observation.record_exit(code, wake);
        }
    }
    let (events, dropped) = runtime.drain_clipboard();
    let changed = {
        let mut clipboard = state.clipboard.lock();
        let previous_loss = clipboard.queue.dropped;
        clipboard.queue.dropped = previous_loss.saturating_add(dropped);
        let mut accepted = false;
        for event in events {
            accepted |= clipboard.accept(event);
        }
        accepted || clipboard.queue.dropped != previous_loss
    };
    if changed {
        wake();
    }
    sync_terminal_modes_and_wake(runtime, &mut state.observation, wake);
}

/// Follow the engine's synchronized-output mode at the publication boundary.
/// A batch still open past its deadline, or when the child has exited and can
/// never finish it, is ended in the engine as Ghostty's own timer does.
fn reconcile_presentation(runtime: &mut SessionRuntime, state: &mut SessionActorLoopState, wake: &WakeCallback) {
    let now = Instant::now();
    let mut synchronized = runtime.synchronized_output_active().unwrap_or(false);
    if synchronized && (state.exited || state.presentation.expired(now)) {
        let _ = runtime.end_synchronized_output();
        synchronized = false;
    }
    match state.presentation.reconcile(synchronized, now) {
        GateTransition::Unchanged => {}
        GateTransition::Held => {
            state.observation.set_held(true);
        }
        GateTransition::Released => {
            if state.observation.set_held(false) {
                wake();
            }
        }
    }
}

fn publish_raw_output(taps: &mut Vec<SyncSender<RawOutputChunk>>, last_sequence: &mut u64, chunks: &[Arc<[u8]>]) {
    for bytes in chunks {
        *last_sequence = last_sequence.saturating_add(1);
        let chunk = RawOutputChunk { sequence: *last_sequence, bytes: Arc::clone(bytes) };
        taps.retain(|tap| tap.try_send(chunk.clone()).is_ok());
    }
}

fn route_paste_on_actor(runtime: &mut SessionRuntime, text: &[u8]) -> Result<usize, String> {
    let bytes = runtime.encode_paste(text)?;
    if bytes.is_empty() {
        return Ok(0);
    }
    runtime.write_input(&bytes)?;
    Ok(1)
}

fn route_wheel_event_on_actor(
    wake: &WakeCallback,
    runtime: &mut SessionRuntime,
    observation: &mut ObservationState,
    event: SessionWheelEvent,
    scroll_fallback: bool,
) -> Result<usize, String> {
    let modes = runtime.terminal_mode_state()?;
    if modes.mouse_tracking {
        let bytes = mouse_report_bytes_from_wheel(event, modes).ok_or_else(|| "mouse wheel event cannot be encoded".to_string())?;
        if bytes.is_empty() {
            return Ok(0);
        }
        runtime.write_input(&bytes)?;
        return Ok(1);
    }

    if modes.active_alternate_screen && modes.alternate_scroll {
        let bytes = alternate_scroll_cursor_bytes_from_wheel(event, modes);
        if bytes.is_empty() {
            return Ok(0);
        }
        runtime.write_input(&bytes)?;
        return Ok(1);
    }

    if !scroll_fallback {
        return Ok(0);
    }

    let delta_rows = viewport_delta_rows_from_wheel(event);
    if delta_rows == 0 {
        return Ok(0);
    }
    match runtime.scroll_viewport(ViewportCommand::DeltaRows(delta_rows)) {
        Ok(ViewportCommandOutcome::Moved) => {
            let rows = runtime.inspect(false, 0).terminal.rows;
            mark_full_and_wake(observation, rows, wake);
            Ok(0)
        }
        Ok(ViewportCommandOutcome::NoOp | ViewportCommandOutcome::Unsupported) => Ok(0),
        Err(err) => Err(err),
    }
}

fn wheel_tick_count(delta: f32) -> usize {
    if !delta.is_finite() {
        return 0;
    }
    let rounded = delta.round().abs();
    if rounded == 0.0 {
        0
    } else if rounded > usize::MAX as f32 {
        usize::MAX
    } else {
        rounded as usize
    }
}

fn viewport_delta_rows_from_wheel(event: SessionWheelEvent) -> i64 {
    if !event.wheel_delta_y.is_finite() {
        return 0;
    }
    let rounded = event.wheel_delta_y.round();
    if rounded == 0.0 {
        return 0;
    }
    let rows = if rounded > i64::MAX as f32 {
        i64::MAX
    } else if rounded < i64::MIN as f32 {
        i64::MIN
    } else {
        rounded as i64
    };
    rows.saturating_neg()
}

/// A mouse event as the actor takes it.
pub(crate) enum PointerEvent {
    Wheel(SessionWheelEvent),
    Mouse(SessionMouseEvent),
}

impl From<TerminalMouseEvent> for PointerEvent {
    fn from(event: TerminalMouseEvent) -> Self {
        let modifiers = vt::MouseModifiers {
            shift: event.modifiers.contains(TerminalModifiers::SHIFT),
            ctrl: event.modifiers.contains(TerminalModifiers::CTRL),
            alt: event.modifiers.contains(TerminalModifiers::ALT),
        };
        let action = match event.kind {
            TerminalMouseEventKind::Press => vt::MouseAction::Press,
            TerminalMouseEventKind::Release => vt::MouseAction::Release,
            TerminalMouseEventKind::Move => vt::MouseAction::Motion,
            TerminalMouseEventKind::Wheel => {
                return Self::Wheel(SessionWheelEvent {
                    modifiers,
                    cell_col: event.cell_col,
                    cell_row: event.cell_row,
                    x_px: event.x_px,
                    y_px: event.y_px,
                    wheel_delta_x: event.wheel_delta_x,
                    wheel_delta_y: event.wheel_delta_y,
                });
            }
        };
        let button = event.button.map(|button| match button {
            TerminalMouseButton::Left => vt::MouseButton::Left,
            TerminalMouseButton::Middle => vt::MouseButton::Middle,
            TerminalMouseButton::Right => vt::MouseButton::Right,
            TerminalMouseButton::Back => vt::MouseButton::Eight,
            TerminalMouseButton::Forward => vt::MouseButton::Nine,
        });
        let any_button_pressed = !event.buttons.is_empty();
        Self::Mouse(SessionMouseEvent { action, button, any_button_pressed, modifiers, x_px: event.x_px, y_px: event.y_px })
    }
}

pub(crate) fn alternate_scroll_cursor_bytes_from_wheel(event: SessionWheelEvent, modes: cleat_protocol::vt::TerminalModeState) -> Vec<u8> {
    let count = wheel_tick_count(event.wheel_delta_y);
    if count == 0 {
        return Vec::new();
    }
    let seq = if event.wheel_delta_y.is_sign_positive() {
        if modes.application_cursor_keys {
            b"\x1bOA".as_slice()
        } else {
            b"\x1b[A".as_slice()
        }
    } else if modes.application_cursor_keys {
        b"\x1bOB".as_slice()
    } else {
        b"\x1b[B".as_slice()
    };
    seq.repeat(count)
}

pub(crate) fn mouse_report_bytes_from_wheel(event: SessionWheelEvent, modes: cleat_protocol::vt::TerminalModeState) -> Option<Vec<u8>> {
    let y_count = wheel_tick_count(event.wheel_delta_y);
    let x_count = wheel_tick_count(event.wheel_delta_x);
    if y_count == 0 && x_count == 0 {
        return Some(Vec::new());
    }

    let mut out = Vec::new();
    let modifiers = mouse_report_modifier_code(event.modifiers);
    if y_count > 0 {
        let button = if event.wheel_delta_y.is_sign_positive() { 64 } else { 65 } + modifiers;
        append_mouse_report(&mut out, button, y_count, event, modes)?;
    }
    if x_count > 0 {
        let button = if event.wheel_delta_x.is_sign_positive() { 66 } else { 67 } + modifiers;
        append_mouse_report(&mut out, button, x_count, event, modes)?;
    }
    Some(out)
}

fn append_mouse_report(
    out: &mut Vec<u8>,
    button_code: u16,
    count: usize,
    event: SessionWheelEvent,
    modes: cleat_protocol::vt::TerminalModeState,
) -> Option<()> {
    let (x, y) = if modes.mouse_sgr_pixels {
        (pixel_coordinate(event.x_px), pixel_coordinate(event.y_px))
    } else {
        (u32::from(event.cell_col) + 1, u32::from(event.cell_row) + 1)
    };

    for _ in 0..count {
        if modes.mouse_sgr || modes.mouse_sgr_pixels {
            out.extend_from_slice(format!("\x1b[<{button_code};{x};{y}M").as_bytes());
        } else {
            let b = legacy_mouse_byte(button_code)?;
            let x = legacy_mouse_byte(u16::try_from(x).ok()?)?;
            let y = legacy_mouse_byte(u16::try_from(y).ok()?)?;
            out.extend_from_slice(&[b'\x1b', b'[', b'M', b, x, y]);
        }
    }
    Some(())
}

fn mouse_report_modifier_code(modifiers: vt::MouseModifiers) -> u16 {
    let mut code = 0;
    if modifiers.shift {
        code += 4;
    }
    if modifiers.alt {
        code += 8;
    }
    if modifiers.ctrl {
        code += 16;
    }
    code
}

fn pixel_coordinate(value: f32) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else if value >= u32::MAX as f32 {
        u32::MAX
    } else {
        value.round() as u32
    }
}

fn legacy_mouse_byte(value: u16) -> Option<u8> {
    let encoded = value.checked_add(32)?;
    u8::try_from(encoded).ok()
}

#[cfg(all(test, any(unix, windows)))]
mod idle_tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use cleat_protocol::vt::ScreenGrid;

    use crate::vt::{ClientCapabilities, VtEngine};

    struct ObservedEngine {
        inner: Box<dyn VtEngine>,
        polls: Arc<AtomicU64>,
        dropped: Arc<AtomicBool>,
    }
    impl Drop for ObservedEngine {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }
    impl VtEngine for ObservedEngine {
        fn feed(&mut self, b: &[u8]) -> Result<(), String> {
            self.inner.feed(b)
        }
        fn resize(&mut self, c: u16, r: u16) -> Result<(), String> {
            self.inner.resize(c, r)
        }
        fn supports_replay(&self) -> bool {
            self.inner.supports_replay()
        }
        fn replay_payload(&self, c: &ClientCapabilities) -> Result<Option<Vec<u8>>, String> {
            self.inner.replay_payload(c)
        }
        fn screen_text(&self) -> Result<String, String> {
            self.inner.screen_text()
        }
        fn screen_grid(&mut self) -> Result<ScreenGrid, String> {
            self.inner.screen_grid()
        }
        fn size(&self) -> (u16, u16) {
            self.inner.size()
        }
        fn terminal_mode_state(&self) -> Result<cleat_protocol::vt::TerminalModeState, String> {
            self.polls.fetch_add(1, Ordering::SeqCst);
            self.inner.terminal_mode_state()
        }
    }

    #[test]
    fn exited_session_is_idle_but_final_output_remains_queryable() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let polls = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let engine_polls = polls.clone();
        let engine_dropped = dropped.clone();
        #[cfg(unix)]
        let command = "printf final-output; exit 7";
        #[cfg(windows)]
        let command = "echo final-output & exit /b 7";
        let actor = SessionActor::spawn(24, Arc::new(|| {}), move || {
            let session = crate::runtime::SessionMetadata {
                id: "exited-idle".into(),
                vt_engine: vt::default_vt_engine_kind(),
                cwd: None,
                cmd: Some(command.into()),
                argv: None,
                tags: vec![],
                environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
                environment: vec![],
                record: false,
                initial_size: Default::default(),
                colors: Default::default(),
            };
            SessionRuntime::spawn(
                dir,
                &session,
                Box::new(ObservedEngine { inner: vt::make_default_vt_engine(80, 24), polls: engine_polls, dropped: engine_dropped }),
            )
        })
        .unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while actor.observation().exit_code().is_none() {
            assert!(Instant::now() < deadline, "child did not exit");
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(actor.observation().exit_code(), Some(7));
        actor.inspect(false, 0).unwrap();
        #[cfg(feature = "ghostty-vt")]
        assert!(actor.capture_text().unwrap().contains("final-output"));
        // Let the command's final pump complete, then observe an idle interval.
        thread::sleep(std::time::Duration::from_millis(30));
        let before = polls.load(Ordering::SeqCst);
        thread::sleep(std::time::Duration::from_millis(100));
        let after = polls.load(Ordering::SeqCst);
        // Still serve commands after parking and release the engine on close.
        actor.inspect(false, 0).unwrap();
        #[cfg(feature = "ghostty-vt")]
        assert!(actor.capture_text().unwrap().contains("final-output"));
        drop(actor);
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(after, before, "exited actor continued polling while idle");
    }
}

/// End-to-end synchronized-output publication through a real PTY child.
#[cfg(all(test, unix, feature = "ghostty-vt"))]
mod synchronized_output_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn spawn(id: &str, command: &str) -> (tempfile::TempDir, SessionActor, Arc<AtomicUsize>) {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        let (id, command) = (id.to_string(), command.to_string());
        let actor = SessionActor::spawn(
            3,
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            move || {
                let session = crate::runtime::SessionMetadata {
                    id,
                    vt_engine: cleat_protocol::vt::VtEngineKind::Ghostty,
                    cwd: None,
                    cmd: Some(command),
                    argv: None,
                    tags: vec![],
                    environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
                    environment: vec![],
                    record: false,
                    initial_size: Default::default(),
                    colors: Default::default(),
                };
                SessionRuntime::spawn(dir, &session, vt::make_default_vt_engine(20, 3))
            },
        )
        .unwrap();
        (temp, actor, wakes)
    }

    // A read-only screen query must not consume unpublished packet row damage.
    // Real PTY output between two packet renders exercises that interleaving.
    #[test]
    fn screen_query_preserves_pending_packet_rows() {
        let (_temp, actor, _wakes) =
            spawn("query-damage", "stty raw -echo; printf old; dd bs=1 count=1 >/dev/null 2>&1; printf new; sleep 10");
        wait_until("initial output", Duration::from_secs(5), || actor.capture_text().unwrap().contains("old"));
        actor.packet_render(true).unwrap().unwrap();
        actor.write_input(b"x".to_vec()).unwrap();
        wait_until("new output", Duration::from_secs(5), || actor.capture_text().unwrap().contains("new"));
        let generation = actor.observation().render_generation();
        let tree = actor.screen_tree().unwrap();
        assert_eq!(tree.generation, generation);
        let packet = actor.packet_render(false).unwrap().unwrap();
        assert!(text(&packet.packet.update).contains("new"), "query consumed packet row damage");
        assert_eq!(packet.packet.update.render_generation, generation, "reads must not create generations");
    }

    fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn render(actor: &SessionActor) -> TerminalRenderUpdate {
        actor.request_result(|reply| SessionCommand::RenderUpdate { reply }).unwrap()
    }

    fn observe(actor: &SessionActor, update: &TerminalRenderUpdate) {
        let generation = update.render_generation;
        assert!(actor.request(|reply| SessionCommand::MarkObserved { generation, reply }, false));
    }

    fn text(update: &TerminalRenderUpdate) -> String {
        update
            .ops
            .iter()
            .flat_map(|op| &op.rows)
            .flat_map(|row| &row.cells)
            .flat_map(|cell| cell.graphemes.iter().copied())
            .filter_map(char::from_u32)
            .collect()
    }

    /// Render and observe until `ready` holds, as a polling host does.
    fn present_until(actor: &SessionActor, what: &str, ready: impl Fn(&TerminalRenderUpdate) -> bool) -> TerminalRenderUpdate {
        let mut seen = None;
        wait_until(what, Duration::from_secs(10), || {
            if actor.observation().dirty() == DirtyState::Clean && seen.is_some() {
                return false;
            }
            let update = render(actor);
            observe(actor, &update);
            let done = ready(&update);
            seen = Some(update);
            done
        });
        seen.unwrap()
    }

    #[test]
    fn batch_split_across_reads_publishes_only_completed_frames() {
        // Each byte the test sends advances the child: the first opens the
        // batch, the second ends it, however the threads are scheduled.
        let (_temp, actor, wakes) = spawn(
            "sync-split",
            r"stty raw -echo; printf 'prompt> \033[?25h'; dd bs=1 count=1 >/dev/null 2>&1; printf '\033[?2026h\033[?25lMID'; dd bs=1 count=1 >/dev/null 2>&1; printf '\033[?25h\033[?2026l'; sleep 10",
        );
        let first = present_until(&actor, "initial prompt", |update| text(update).contains("prompt>") && update.cursor.visible);
        actor.write_input(b"x".to_vec()).unwrap();
        wait_until("mid-batch output parsed", Duration::from_secs(10), || actor.capture_text().unwrap().contains("MID"));
        let wakes_mid_batch = wakes.load(Ordering::SeqCst);

        // Parsed but not published: pollers see nothing new, and a render
        // serves the retained frame without acknowledging pending damage.
        assert_eq!(actor.observation().dirty(), DirtyState::Clean);
        let held = render(&actor);
        assert!(held.cursor.visible, "published the batch's hidden cursor");
        assert!(held.ops.is_empty());
        assert_eq!(held.render_generation, first.render_generation, "a withheld frame is not a new presentation");
        observe(&actor, &held);
        assert!(actor.packet_render(false).unwrap().is_none(), "packet path published mid-batch");
        assert_eq!(actor.observation().dirty(), DirtyState::Clean);
        assert_eq!(wakes.load(Ordering::SeqCst), wakes_mid_batch, "woke the host for a withheld frame");

        // The batch ends: one wake, and the completed frame carries the
        // damage withheld earlier.
        actor.write_input(b"y".to_vec()).unwrap();
        // The actor marks the frame dirty before it wakes the host, so wait
        // for the wake itself.
        wait_until("wake at batch end", Duration::from_secs(10), || wakes.load(Ordering::SeqCst) > wakes_mid_batch);
        assert_ne!(actor.observation().dirty(), DirtyState::Clean);
        let completed = render(&actor);
        assert!(completed.cursor.visible);
        assert!(text(&completed).contains("MID"), "completed frame lost mid-batch damage: {:?}", text(&completed));
        assert!(completed.render_generation > held.render_generation);
        observe(&actor, &completed);
    }

    #[test]
    fn activity_flush_preserves_output_arriving_after_packet_capture() {
        let (_temp, actor, _wakes) = spawn("activity-render-race", "cat");
        actor.packet_render(true).unwrap();
        actor.write_input(b"later-output\n".to_vec()).unwrap();
        wait_until("new output", Duration::from_secs(5), || actor.capture_text().unwrap().contains("later-output"));
        actor.enqueue_screen_activity_flush().unwrap();
        let update = actor.packet_render(false).unwrap().unwrap();
        assert!(text(&update.packet.update).contains("later-output"), "activity flush consumed unpublished render damage");
    }

    #[test]
    fn packet_render_withholds_mid_batch_and_resumes_after() {
        // As above: the test's first byte opens the batch, its second ends it.
        let (_temp, actor, _wakes) = spawn(
            "sync-packet",
            r"stty raw -echo; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; printf '\033[?2026h\033[?25lMID'; dd bs=1 count=1 >/dev/null 2>&1; printf '\033[?2026l'; sleep 10",
        );
        wait_until("initial output", Duration::from_secs(10), || actor.capture_text().unwrap().contains("ready"));
        let initial = actor.packet_render(true).unwrap().expect("first frame is rendered");
        actor.write_input(b"x".to_vec()).unwrap();
        wait_until("mid-batch output parsed", Duration::from_secs(10), || actor.capture_text().unwrap().contains("MID"));
        assert!(actor.packet_render(false).unwrap().is_none());
        assert!(actor.packet_render(true).unwrap().is_none(), "full render must use the host's retained frame");
        actor.write_input(b"y".to_vec()).unwrap();
        wait_until("batch end", Duration::from_secs(10), || actor.observation().dirty() != DirtyState::Clean);
        let completed = actor.packet_render(false).unwrap().expect("completed frame is published");
        assert!(completed.packet.update.render_generation > initial.packet.update.render_generation);
        assert!(!completed.packet.update.cursor.visible, "the program left its cursor hidden");
    }

    #[test]
    fn abandoned_batch_is_published_at_the_deadline_without_further_output() {
        // The child opens its batch only when the test sends a byte, so the
        // initial frame is presented first however the threads are scheduled.
        let (_temp, actor, wakes) = spawn(
            "sync-abandoned",
            r"stty raw -echo; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; printf '\033[?2026h\033[?25lstuck'; sleep 10",
        );
        present_until(&actor, "initial frame", |update| text(update).contains("ready") && update.cursor.visible);
        let wakes_before = wakes.load(Ordering::SeqCst);

        // The batch cannot open before its trigger is written, so a wake
        // earlier than the deadline after this instant is a premature release.
        let triggered_at = Instant::now();
        actor.write_input(b"x".to_vec()).unwrap();
        wait_until("deadline wake", Duration::from_secs(5), || wakes.load(Ordering::SeqCst) > wakes_before);
        let waited = triggered_at.elapsed();
        assert!(waited >= super::super::presentation::SYNCHRONIZED_OUTPUT_DEADLINE, "released before the deadline: {waited:?}");
        assert_ne!(actor.observation().dirty(), DirtyState::Clean);
        let update = render(&actor);
        assert!(text(&update).contains("stuck"));
        assert!(!update.cursor.visible, "the abandoned batch's own state is shown");
    }

    #[test]
    fn exit_mid_batch_publishes_final_state() {
        let (_temp, actor, _wakes) = spawn("sync-exit", r"printf 'ready'; sleep 0.3; printf '\033[?2026h\033[?25lgone'; sleep 0.2; exit 0");
        present_until(&actor, "initial frame", |update| text(update).contains("ready"));
        wait_until("exit", Duration::from_secs(10), || actor.observation().exit_code().is_some());
        let started = Instant::now();
        let update = present_until(&actor, "final frame", |update| text(update).contains("gone"));
        assert!(started.elapsed() < Duration::from_millis(900), "exit waited for the deadline");
        assert!(!update.cursor.visible);
    }

    // Nothing redraws an exited program, and the alternate screen does not
    // reflow: resizes and attaches keep its last frame in both hostings.
    #[test]
    fn exited_session_keeps_its_screen_through_resizes() {
        let (_temp, actor, _wakes) = spawn("exited-resize", r"printf '\033[?1049h\033[1;15Hmark'; exit 0");
        wait_until("exit", Duration::from_secs(10), || actor.observation().exited());
        assert!(actor.capture_text().unwrap().contains("mark"));
        let size = |actor: &SessionActor| {
            let terminal = actor.inspect(false, 0).unwrap().terminal;
            (terminal.cols, terminal.rows)
        };
        actor.resize(5, 2).unwrap();
        assert_eq!(size(&actor), (20, 3));
        actor.apply_attach_state(5, 2, vt::ClientCapabilities::conservative_fallback()).unwrap();
        assert_eq!(size(&actor), (20, 3));
        actor.resize(20, 3).unwrap();
        assert!(actor.capture_text().unwrap().contains("mark"));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn counting_wake() -> (WakeCallback, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let wake: WakeCallback = Arc::new(move || {
            counter.fetch_add(1, AtomicOrdering::SeqCst);
        });
        (wake, count)
    }

    #[test]
    fn stale_mark_observed_rewakes_when_output_arrived_after_render() {
        let (wake, wakes) = counting_wake();
        let mut observation = ObservationState::new(24);
        let initial = observation.render_generation;
        assert!(mark_observed_and_wake(&mut observation, initial, &wake));
        assert_eq!(observation.dirty(), DirtyState::Clean);
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 0, "observing the latest render needs no wake");

        // Output makes the session dirty: the clean-to-dirty edge wakes the host.
        mark_partial_unknown_and_wake(&mut observation, &wake);
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 1);

        // The host renders this generation...
        let mut update = TerminalRenderUpdate::default();
        observation.annotate_render_update(&mut update);
        let rendered = update.render_generation;

        // ...more output lands before its mark_observed. Already dirty, so no edge.
        mark_partial_unknown_and_wake(&mut observation, &wake);
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 1);

        // The stale observation leaves the session dirty and must wake again,
        // or the host never renders the newer output.
        assert!(mark_observed_and_wake(&mut observation, rendered, &wake));
        assert_eq!(observation.dirty(), DirtyState::Partial);
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 2, "stale observation must re-arm the wake");

        // Observing the newer render cleans the session without a spurious wake.
        let latest = observation.render_generation;
        assert!(mark_observed_and_wake(&mut observation, latest, &wake));
        assert_eq!(observation.dirty(), DirtyState::Clean);
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 2);
    }

    #[test]
    fn rejected_mark_observed_does_not_wake() {
        let (wake, wakes) = counting_wake();
        let mut observation = ObservationState::new(24);
        let future = observation.render_generation + 1;
        assert!(!mark_observed_and_wake(&mut observation, future, &wake));
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 0);
    }
}

#[cfg(all(test, unix))]
pub(crate) mod submission_tests {
    use super::*;
    use cleat_protocol::provider::{TerminalInputEvent, TerminalPasteEvent, TerminalTextEvent};

    pub(crate) fn spawn(command: &str) -> (tempfile::TempDir, SessionActor, RawOutputTap) {
        spawn_with(command, cleat_protocol::vt::VtEngineKind::Passthrough, vec![])
    }

    fn spawn_with(
        command: &str,
        kind: cleat_protocol::vt::VtEngineKind,
        tags: Vec<String>,
    ) -> (tempfile::TempDir, SessionActor, RawOutputTap) {
        spawn_before_subscribe(command, kind, tags, |_, _| {})
    }

    fn spawn_before_subscribe(
        command: &str,
        kind: cleat_protocol::vt::VtEngineKind,
        tags: Vec<String>,
        before_subscribe: impl FnOnce(&SessionActor, &std::path::Path),
    ) -> (tempfile::TempDir, SessionActor, RawOutputTap) {
        // Exercise shell quoting even when the system temp directory is simple.
        let temp = tempfile::Builder::new().prefix("submission's-").tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let waiting = dir.join("startup-waiting");
        // The child announces the barrier by opening this fifo, so the test
        // blocks on that event instead of polling against a wall-clock deadline.
        nix::unistd::mkfifo(&waiting, nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR).unwrap();
        let reached = await_fifo_writer(waiting.clone());
        // This shell is the subprocess boundary. Canonical input queues the
        // release even if the child has not reached read yet; echo stays off.
        let waiting_quoted = waiting.to_string_lossy().replace('\'', "'\\''");
        let command = format!("stty -echo; : > '{waiting_quoted}'; read cleat_test_start; {command}");
        let actor = SessionActor::spawn(24, Arc::new(|| {}), move || {
            let session = crate::runtime::SessionMetadata {
                id: "submission-test".into(),
                vt_engine: kind,
                cwd: None,
                // Not `cmd`: that runs `$SHELL -lc`, and a host login profile
                // (nvm on GitHub runners) delays every child by ~400 ms (#414).
                cmd: None,
                argv: Some(vec!["/bin/sh".into(), "-c".into(), command]),
                tags,
                environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
                environment: vec![],
                record: true,
                initial_size: Default::default(),
                colors: Default::default(),
            };
            SessionRuntime::spawn(dir, &session, vt::make_vt_engine_with_colors(kind, 80, 24, Default::default()).unwrap())
        })
        .unwrap();
        reached.recv_timeout(HANG_GUARD).expect("child did not reach startup barrier").expect("read startup fifo");
        before_subscribe(&actor, temp.path());
        let tap = actor.subscribe_raw_output().unwrap();
        // The raw tap is live-only. Release the child only after subscription,
        // rather than hoping the caller is scheduled within a startup sleep.
        actor.write_input(b"\n".to_vec()).unwrap();
        (temp, actor, tap)
    }

    /// Bounds a wait on a child event only to fail a hung test; it is far
    /// beyond normal startup so a loaded runner never trips it.
    const HANG_GUARD: Duration = Duration::from_secs(120);

    /// Signals once a writer opens the fifo at `path`. Opening a fifo for
    /// reading blocks until a writer arrives, so the open itself is the event.
    /// If no writer ever arrives the thread stays blocked in `open` until the
    /// test process exits; the caller's hang guard fails the test meanwhile.
    fn await_fifo_writer(path: std::path::PathBuf) -> mpsc::Receiver<std::io::Result<()>> {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            // Drain to EOF so the child's open-and-close completes cleanly.
            let reached = std::fs::File::open(&path).and_then(|mut fifo| std::io::Read::read_to_end(&mut fifo, &mut Vec::new()));
            let _ = tx.send(reached.map(drop));
        });
        rx
    }

    fn collect_until(tap: &RawOutputTap, bytes: &mut Vec<u8>, needle: &[u8]) {
        while !bytes.windows(needle.len()).any(|w| w == needle) {
            let chunk = tap.recv_timeout(HANG_GUARD).unwrap_or_else(|err| panic!("missing {:?} in {:?}: {err}", needle, bytes));
            bytes.extend_from_slice(&chunk.bytes);
        }
    }

    // Startup output must reach a live-only tap even when the child gets to
    // its startup barrier before the subscribing caller is scheduled.
    #[test]
    fn startup_output_waits_for_raw_subscription() {
        let (_temp, _actor, tap) =
            spawn_before_subscribe("printf READY; sleep 10", cleat_protocol::vt::VtEngineKind::Passthrough, vec![], |actor, dir| {
                actor.flush_recording().unwrap();
                let recorded = std::fs::read_to_string(dir.join(crate::recording::CAST_FILE_NAME)).unwrap();
                assert!(!recorded.contains("READY"), "child ran before subscription: {recorded}");
            });
        let mut output = Vec::new();
        collect_until(&tap, &mut output, b"READY");
        assert_eq!(output, b"READY", "startup handshake must not leak into probe output");
    }

    // The actor must replay controller input after paste+Enter, byte-for-byte, and reject competing automation.
    // A real PTY child is the process boundary; its hex dump observes exactly the bytes delivered.
    // A repeat while the first keyed submission waits for its Enter is "already", not busy.
    #[test]
    fn repeated_key_while_enter_is_pending_answers_already() {
        let (_temp, actor, tap) = spawn("stty raw -echo; printf READY; dd bs=1 count=4 2>/dev/null | od -An -tx1; printf DONE; sleep 10");
        let mut output = Vec::new();
        collect_until(&tap, &mut output, b"READY");
        let first = actor.begin_keyed_send(b"abc".to_vec(), SendMode::Submit, Default::default(), None, Some("k".into())).unwrap();
        actor.inspect(false, 0).unwrap(); // FIFO barrier: paste is written, Enter is still held.
        assert!(first.try_recv().is_err());
        let repeat = actor.begin_keyed_send(b"BAD".to_vec(), SendMode::Submit, Default::default(), None, Some("k".into())).unwrap();
        let outcome = repeat.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        assert!(outcome.already_submitted_at.is_some());
        let other = actor.begin_keyed_send(b"BAD".to_vec(), SendMode::Submit, Default::default(), None, Some("other".into())).unwrap();
        let error = other.recv_timeout(Duration::from_secs(1)).unwrap().unwrap_err();
        assert_eq!(error.controller.unwrap().cause, ControllerRefusalCause::Busy);
        assert_eq!(first.recv_timeout(Duration::from_secs(1)).unwrap().unwrap().already_submitted_at, None);
        collect_until(&tap, &mut output, b"DONE");
        let text = String::from_utf8(output).unwrap();
        // od's column padding differs between platforms (macOS pads each byte), so compare tokens.
        let hex = text.split("READY").nth(1).unwrap().split("DONE").next().unwrap();
        let tokens: Vec<&str> = hex.split_whitespace().collect();
        assert_eq!(tokens, ["61", "62", "63", "0d"], "{text}");
    }

    #[test]
    fn submission_replays_raw_and_packet_input_losslessly_without_vt() {
        // Explicit generator: empty, ASCII, UTF-8, binary, LF and CR controller payloads.
        for payload in [vec![], b"x".to_vec(), "λ".as_bytes().to_vec(), vec![0, 255, b'\n', b'\r']] {
            let count = 12 + payload.len();
            let command = format!("stty raw -echo; printf READY; dd bs=1 count={count} 2>/dev/null | od -An -tx1; printf DONE; sleep 10");
            let (_temp, actor, tap) = spawn(&command);
            let mut output = Vec::new();
            collect_until(&tap, &mut output, b"READY");
            let submit = actor.begin_send(b"abc".to_vec(), SendMode::Submit, Default::default(), None).unwrap();
            actor.inspect(false, 0).unwrap(); // FIFO barrier: paste is written, Enter is still held.
            assert!(submit.try_recv().is_err());
            actor.controller_input(0, TerminalInputEvent::RawBytes(payload.clone())).unwrap();
            actor.controller_input(1, TerminalInputEvent::Text(TerminalTextEvent { text: "txt".into() })).unwrap();
            actor.controller_input(2, TerminalInputEvent::Paste(TerminalPasteEvent { text: "paste".into() })).unwrap();
            let second = actor.begin_send(b"BAD".to_vec(), SendMode::Submit, Default::default(), None).unwrap();
            let error = second.recv_timeout(Duration::from_secs(1)).unwrap().unwrap_err();
            assert_eq!(error.controller.unwrap().cause, ControllerRefusalCause::Busy);
            assert!(error.error.contains("busy"));
            assert!(actor.write_input(b"BAD".to_vec()).unwrap_err().contains("busy"));
            assert_eq!(submit.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(), SendOutcome::default());
            collect_until(&tap, &mut output, b"DONE");
            let text = String::from_utf8(output).unwrap();
            let hex = text.split("READY").nth(1).unwrap().split("DONE").next().unwrap();
            let delivered: Vec<u8> = hex.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
            let mut expected = b"abc\r".to_vec();
            expected.extend(&payload);
            expected.extend(b"txtpaste");
            assert_eq!(delivered, expected);
            assert_eq!(actor.inspect(false, 0).unwrap().controller_input_generation, u64::from(!payload.is_empty()) + 2);
        }
    }

    // Before any paste, quiet-time and the pending-output fence must both authorize the write.
    // Echo delayed beyond the requested quiet time must continue to refuse, including a zero-duration guard.
    #[test]
    fn controller_input_before_predicate_and_delayed_echo_fail_closed() {
        for event in [
            TerminalInputEvent::RawBytes(b"x".to_vec()),
            TerminalInputEvent::Text(TerminalTextEvent { text: "x".into() }),
            TerminalInputEvent::Paste(TerminalPasteEvent { text: "x".into() }),
        ] {
            let (_temp, actor, tap) = spawn(
                "stty raw -echo; printf READY; dd bs=1 count=1 of=/dev/null 2>/dev/null; printf NOISE; sleep 0.4; printf xECHO; sleep 10",
            );
            let mut output = Vec::new();
            collect_until(&tap, &mut output, b"READY");
            actor.controller_input(0, event).unwrap();
            for idle in [Duration::ZERO, Duration::from_millis(1), Duration::from_secs(10)] {
                let result = actor
                    .begin_send(
                        b"BAD".to_vec(),
                        SendMode::Submit,
                        SendPreconditions { controller_idle: Some(idle), ..Default::default() },
                        None,
                    )
                    .unwrap();
                assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
            }
            thread::sleep(Duration::from_millis(150));
            let result = actor
                .begin_send(
                    b"BAD".to_vec(),
                    SendMode::Submit,
                    SendPreconditions { controller_idle: Some(Duration::ZERO), ..Default::default() },
                    None,
                )
                .unwrap();
            assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().unwrap_err().error.contains("PTY echo"));
            collect_until(&tap, &mut output, b"ECHO");
            thread::sleep(SUBMIT_ENTER_DELAY + Duration::from_millis(20));
            let result = actor
                .begin_send(
                    b"ok".to_vec(),
                    SendMode::Type { enter: false },
                    SendPreconditions { controller_idle: Some(Duration::ZERO), ..Default::default() },
                    None,
                )
                .unwrap();
            assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
            assert_eq!(actor.inspect(false, 0).unwrap().controller_input_generation, 1);
        }
    }

    // Packet text/paste and raw attachment bytes share the same counter; HTTP automation and resize do not.
    #[test]
    fn controller_sources_share_activity_and_queue_overflow_is_explicit() {
        let (_temp, actor, _tap) = spawn("stty raw -echo; sleep 10");
        actor.write_input(b"automation".to_vec()).unwrap();
        actor.resize(20, 3).unwrap();
        assert_eq!(actor.inspect(false, 0).unwrap().controller_input_generation, 0);
        for (source, event) in [
            (0, TerminalInputEvent::RawBytes(b"raw".to_vec())),
            (1, TerminalInputEvent::Text(TerminalTextEvent { text: "text".into() })),
            (2, TerminalInputEvent::Paste(TerminalPasteEvent { text: "paste".into() })),
        ] {
            actor.controller_input(source, event).unwrap();
        }
        let inspection = actor.inspect(false, 0).unwrap();
        assert_eq!(inspection.controller_input_generation, 3);
        assert!(inspection.last_controller_input_at.is_some());
        let send = actor.begin_send(vec![], SendMode::Submit, Default::default(), None).unwrap();
        actor.inspect(false, 0).unwrap();
        let error = actor.controller_input(0, TerminalInputEvent::RawBytes(vec![b'x'; CONTROLLER_QUEUE_BYTES + 1])).unwrap_err();
        assert!(error.contains("input refused"));
        assert_eq!(actor.inspect(false, 0).unwrap().controller_input_generation, 3);
        assert!(send.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
    }

    // Unsupported selectors write neither bytes nor markers, even on the no-VT path.
    #[test]
    fn selector_without_vt_is_unsupported_before_writing() {
        let (_temp, actor, _tap) = spawn("stty raw -echo; sleep 10");
        let guard = SendPreconditions { selector: Some(terminal_screen::Selector::parse("screen").unwrap()), ..Default::default() };
        let error =
            actor.begin_send(b"BAD".to_vec(), SendMode::Submit, guard, Some("refused".into())).unwrap().recv().unwrap().unwrap_err();
        assert_eq!((error.status, error.reason.as_str()), (422, "unsupported"));
        assert_eq!(actor.resolve_marker("refused".into()).unwrap(), None);
    }

    // At the actual actor seam a quiet old draft must refuse without changing its
    // screen or marker store. Missing sources are statically unsupported; a running
    // source with no composer is only temporarily absent. Plain structure needs no source.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn atomic_selector_actor_outcomes_and_draft_conservation() {
        for (tags, source, expected) in [
            (vec!["recognizer:synthetic".into()], "composer[value='']", Some((409, "not-matched"))),
            (vec!["recognizer:synthetic".into()], "dialog", Some((409, "role-absent"))),
            (vec!["recognizer:synthetic".into()], "unknown-role", Some((422, "unsupported"))),
            (vec![], "composer[value='']", Some((422, "unsupported"))),
            (vec![], "prompt[phase=input]", Some((422, "unsupported"))),
            (vec![], "screen:has(row:has-text('Draft: abandoned'))", None),
        ] {
            let (_temp, actor, tap) = spawn_with(
                "stty raw -echo; printf 'Draft: abandoned'; dd bs=1 count=6 2>/dev/null | od -An -tx1 | tr -d ' \\n'; printf PROBED; sleep 10",
                cleat_protocol::vt::VtEngineKind::Ghostty,
                tags,
            );
            let mut output = Vec::new();
            collect_until(&tap, &mut output, b"Draft: abandoned");
            let before = actor.screen_tree().unwrap();
            let guard = SendPreconditions {
                controller_idle: Some(Duration::ZERO),
                selector: Some(terminal_screen::Selector::parse(source).unwrap()),
            };
            let result = actor.begin_send(b"BAD".to_vec(), SendMode::Submit, guard, Some("guarded".into())).unwrap().recv().unwrap();
            if let Some((status, reason)) = expected {
                let error = result.unwrap_err();
                assert_eq!((error.status, error.reason.as_str()), (status, reason), "{source}");
                assert_eq!(actor.resolve_marker("guarded".into()).unwrap(), None);
                assert_eq!(actor.screen_tree().unwrap(), before);
                actor.write_input(b"probe\r".to_vec()).unwrap();
                collect_until(&tap, &mut output, b"PROBED");
                assert!(String::from_utf8(output).unwrap().contains("70726f62650d"));
            } else {
                assert!(result.unwrap().marker_offset.is_some());
                assert!(actor.resolve_marker("guarded".into()).unwrap().is_some());
            }
        }
    }

    // #393: a controller key with no predictable echo leaves the fence unverifiable,
    // yet a guarded send whose recognizer selector matches the empty composer after
    // the quiet interval writes atomically and inspect records the selector clearance.
    // On a draft frame the same guard refuses and writes nothing. The frames use
    // the flotilla crew footer, which has no `? for shortcuts` hint.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn matched_composer_replaces_unverifiable_echo_fence() {
        use cleat_protocol::protocol::{ControllerFenceClearanceCause, ControllerFenceState};
        for (draft, cursor_col) in [("", 3), ("draft", 8)] {
            let (_temp, actor, tap) = spawn_with(
                &format!(
                    "stty raw -echo; rule=$(printf '%80s' '' | sed 's/ /─/g'); printf '\\033[2J\\033[H\\r\\n%s\\r\\n❯ {draft}\\r\\n%s\\r\\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\\r\\n\\r\\nREADY\\033[3;{cursor_col}H' \"$rule\" \"$rule\"; \
                     dd bs=1 count=5 2>/dev/null | od -An -tx1 | tr -d ' \\n'; printf DONE; sleep 10"
                ),
                cleat_protocol::vt::VtEngineKind::Ghostty,
                vec!["recognizer:claude-code".into()],
            );
            let mut output = Vec::new();
            collect_until(&tap, &mut output, b"READY");
            let left = cleat_protocol::provider::TerminalKeyEvent {
                key: cleat_protocol::provider::TerminalKey::Named(cleat_protocol::provider::TerminalNamedKey::ArrowLeft),
                modifiers: Default::default(),
                consumed_modifiers: Default::default(),
                action: Default::default(),
                generated_text: None,
                platform_keycode: 0,
                physical_key: None,
            };
            actor.controller_input(0, TerminalInputEvent::Key(left)).unwrap();
            assert_eq!(actor.inspect(false, 0).unwrap().controller_fence.state, ControllerFenceState::Unverifiable);
            let guard = SendPreconditions {
                controller_idle: Some(Duration::ZERO),
                selector: Some(terminal_screen::Selector::parse("composer[value='']").unwrap()),
            };
            let result = actor.begin_send(b"ok".to_vec(), SendMode::Type { enter: false }, guard, None).unwrap().recv().unwrap();
            let fence = actor.inspect(false, 0).unwrap().controller_fence;
            if draft.is_empty() {
                result.unwrap();
                assert_eq!(fence.state, ControllerFenceState::Clear);
                let cleared = fence.cleared_by.unwrap();
                assert_eq!((cleared.cause, cleared.generation), (ControllerFenceClearanceCause::Selector, 1));
                collect_until(&tap, &mut output, b"DONE");
                assert!(String::from_utf8(output).unwrap().contains("6f6bDONE"));
            } else {
                assert_eq!(result.unwrap_err().reason, "not-matched");
                assert_eq!(fence.state, ControllerFenceState::Unverifiable);
                actor.write_input(b"pr".to_vec()).unwrap();
                collect_until(&tap, &mut output, b"DONE");
                assert!(String::from_utf8(output).unwrap().contains("7072DONE"));
            }
        }
    }

    // A program that ends by itself takes its set-aside draft with it.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_set_aside_draft_goes_when_the_program_ends() {
        let (_temp, actor, tap) = spawn_with(
            "stty raw -echo; rule=$(printf '%80s' '' | sed 's/ /─/g'); printf '\\033[2J\\033[H\\r\\n%s\\r\\n❯ draft\\r\\n%s\\r\\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\\r\\n\\r\\nREADY\\033[3;8H' \"$rule\" \"$rule\"; \
             dd bs=1 count=26 >/dev/null 2>&1",
            cleat_protocol::vt::VtEngineKind::Ghostty,
            vec!["recognizer:claude-code".into()],
        );
        collect_until(&tap, &mut Vec::new(), b"READY");
        let (selector, keys) = crate::host::submission::composer_clear("draft").unwrap();
        assert_eq!(keys.len(), 25, "the program ends with the byte after these");
        let guard = SendPreconditions { controller_idle: Some(Duration::ZERO), selector: Some(selector) };
        actor.begin_clear_draft("draft", keys, guard, None, DraftKeeping::SetAside).unwrap().recv().unwrap().unwrap();
        assert!(actor.inspect(false, 0).unwrap().draft_set_aside);
        actor.write_input(b"x".to_vec()).unwrap();
        let deadline = Instant::now() + HANG_GUARD;
        while actor.inspect(false, 0).unwrap().draft_set_aside {
            assert!(Instant::now() < deadline, "the draft outlived its program");
            thread::sleep(Duration::from_millis(10));
        }
    }

    // Human bytes accepted between guarded paste and Enter are replayed after Enter.
    // Before the check and throughout delayed echo, the same selector-only guard refuses.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn atomic_selector_controller_interleavings() {
        let (_temp, actor, tap) = spawn_with(
            "stty raw -echo; printf READY; dd bs=1 count=4 2>/dev/null | od -An -tx1 | tr -d ' \\n'; printf DONE; sleep 10",
            cleat_protocol::vt::VtEngineKind::Ghostty,
            vec![],
        );
        let mut output = Vec::new();
        collect_until(&tap, &mut output, b"READY");
        let guard = || SendPreconditions { selector: Some(terminal_screen::Selector::parse("screen").unwrap()), ..Default::default() };
        let send = actor.begin_send(b"ok".to_vec(), SendMode::Submit, guard(), None).unwrap();
        actor.inspect(false, 0).unwrap(); // FIFO barrier after paste, before delayed Enter.
        actor.controller_input(0, TerminalInputEvent::RawBytes(b"x".to_vec())).unwrap();
        send.recv().unwrap().unwrap();
        collect_until(&tap, &mut output, b"DONE");
        assert!(String::from_utf8(output).unwrap().contains("6f6b0d78"));
        let error =
            actor.begin_send(b"BAD".to_vec(), SendMode::Submit, guard(), Some("refused".into())).unwrap().recv().unwrap().unwrap_err();
        assert_eq!((error.status, error.reason.as_str()), (409, "controller-active"));
        assert_eq!(actor.resolve_marker("refused".into()).unwrap(), None);
    }

    // Explicit sequence generator crosses zero, threshold-1, threshold, threshold+1 and pending-output states.
    // The quiet-time boundary is inclusive; unobserved accepted input always refuses, even after long quiet.
    #[test]
    fn controller_guard_boundaries_and_monotonicity() {
        let start = Instant::now();
        let preconditions = SendPreconditions { controller_idle: Some(Duration::from_millis(10)), ..Default::default() };
        let mut activity = ControllerActivity::default();
        assert!(activity.check(&preconditions, start).is_ok());
        for generation in 1..=4 {
            activity.accepted(start);
            assert_eq!(activity.generation, generation);
            for elapsed in [0, 9, 10, 11, 1000] {
                for pending in [false, true] {
                    activity.pending_output = pending;
                    let accepted = activity.check(&preconditions, start + Duration::from_millis(elapsed)).is_ok();
                    assert_eq!(accepted, !pending && elapsed >= 10);
                }
            }
        }
    }

    fn wheel(delta_y: f32, modifiers: vt::MouseModifiers) -> SessionWheelEvent {
        let event = TerminalMouseEvent {
            kind: TerminalMouseEventKind::Wheel,
            button: None,
            buttons: Default::default(),
            modifiers: TerminalModifiers::empty(),
            cell_col: 7,
            cell_row: 3,
            x_px: 0.0,
            y_px: 0.0,
            wheel_delta_x: 0.0,
            wheel_delta_y: delta_y,
        };
        let PointerEvent::Wheel(event) = PointerEvent::from(event) else { panic!("a wheel event stays one") };
        SessionWheelEvent { modifiers, ..event }
    }

    #[test]
    fn wheel_mouse_report_uses_sgr_coordinates_and_modifiers() {
        let modifiers = vt::MouseModifiers { shift: true, ctrl: true, alt: false };
        let modes = cleat_protocol::vt::TerminalModeState { mouse_tracking: true, mouse_sgr: true, ..Default::default() };
        assert_eq!(mouse_report_bytes_from_wheel(wheel(1.0, modifiers), modes).unwrap(), b"\x1b[<84;8;4M");
    }

    #[test]
    fn alternate_scroll_wheel_uses_cursor_key_mode() {
        let modes = cleat_protocol::vt::TerminalModeState { application_cursor_keys: true, ..Default::default() };
        let bytes = alternate_scroll_cursor_bytes_from_wheel(wheel(-2.0, vt::MouseModifiers::default()), modes);
        assert_eq!(bytes, b"\x1bOB\x1bOB");
    }
}
