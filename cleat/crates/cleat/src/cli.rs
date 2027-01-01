use std::{path::PathBuf, time::Duration};

use clap::{
    builder::{PossibleValuesParser, TypedValueParser},
    Args, CommandFactory, FromArgMatches, Parser, Subcommand,
};
use cleat_protocol::{
    packet::ChannelRole,
    program_status::ProgramState,
    protocol::{AttachmentIdentity, AttachmentKind},
    vt::VtEngineKind,
};

use crate::{
    deadline, http_uds,
    keys::encode_send_keys,
    protocol::{WaitCondition, WaitStatus},
    runtime::{validate_runtime_name, RuntimeLayout, TerminalSize, AMBIENT_DAEMON_ENV},
    server::{AttachOptions, DaemonInstance, EndBound, FallbackReason, SessionService, StartBound},
};

#[derive(Debug, Parser)]
#[command(
    name = "cleat",
    version = crate::build_info::version(),
    about = "Session daemon with a structured control plane for agents and terminal persistence",
    after_help = "Typical agent workflow:\n\
                  \x20 cleat launch --record my-session --cmd bash\n\
                  \x20 cleat send my-session 'make test' --mark-before m1\n\
                  \x20 cleat wait my-session --idle-time 2\n\
                  \x20 cleat transcript my-session --since-marker m1\n\
                  \x20 cleat kill my-session",
    // Mirrors after_help; BUILD_SUPPORT_MESSAGE appended at runtime via command().
    after_long_help = "Typical agent workflow:\n\
                       \x20 cleat launch --record my-session --cmd bash\n\
                       \x20 cleat send my-session 'make test' --mark-before m1\n\
                       \x20 cleat wait my-session --idle-time 2\n\
                       \x20 cleat transcript my-session --since-marker m1\n\
                       \x20 cleat kill my-session"
)]
pub struct Cli {
    #[arg(long, hide = true)]
    pub runtime_root: Option<PathBuf>,

    #[arg(long, global = true, value_parser = parse_daemon_name, help = "Select daemon (explicit > CLEAT_DAEMON > default)")]
    pub server: Option<String>,

    /// Refuse mutating operations unless the session is at this hosting epoch
    /// (see `cleat inspect`); guards a holder against acting on a session
    /// that has since been transferred.
    #[arg(long, global = true, value_name = "EPOCH", value_parser = clap::value_parser!(u64).range(1..))]
    pub hosting_epoch: Option<u64>,

    /// Give up when the daemon has not answered within this time (default 60s)
    #[arg(
        long,
        global = true,
        env = deadline::ENV,
        value_name = "DURATION",
        value_parser = deadline::parse,
        long_help = "Give up when the daemon has not answered within this time, e.g. 30s or 5m (default 60s).\n\
                     It covers the whole command, on top of any time the command itself asks for, such as\n\
                     `wait --timeout`. A command that streams (attach, watch, list --watch, packets, proxy)\n\
                     has it only until it is connected. A command that runs out of time exits 124, but\n\
                     attach and watch 75. If it was changing something, whether it did is then unknown."
    )]
    pub deadline: Option<Duration>,

    #[command(subcommand)]
    pub command: Command,
}

impl Command {
    fn session(&self) -> Option<&str> {
        match self {
            Command::Attach { id, .. } => id.as_deref(),
            Command::Watch { id, .. }
            | Command::Packets { id, .. }
            | Command::Tag { id, .. }
            | Command::Recognizer { command: RecognizerCommand::Set { id, .. } }
            | Command::Capture { id }
            | Command::Transcript { id, .. }
            | Command::Detach { id }
            | Command::Kill { id, .. }
            | Command::SendKeys { id, .. }
            | Command::Inspect { id, .. }
            | Command::Signal { id, .. }
            | Command::Record { id }
            | Command::Recording {
                command:
                    RecordingCommand::Status { id, .. }
                    | RecordingCommand::Pause { id }
                    | RecordingCommand::Resume { id }
                    | RecordingCommand::Discard { id, .. },
            }
            | Command::Mark { id, .. }
            | Command::Send { id, .. }
            | Command::ClearComposer { id, .. }
            | Command::RestoreComposer { id, .. }
            | Command::Escape { id }
            | Command::Interrupt { id }
            | Command::Wait { id, .. }
            | Command::Transfer { id, .. }
            | Command::Expect { id, .. } => Some(id.as_str()),
            Command::Replay { session, .. } => session.as_deref(),
            _ => None,
        }
    }

    /// As typed, for a message.
    fn verb(&self) -> &'static str {
        match self {
            Command::Attach { .. } => "attach",
            Command::Watch { .. } => "watch",
            Command::Packets { .. } => "packets",
            Command::Proxy { .. } => "proxy",
            Command::Launch { .. } => "launch",
            Command::List { .. } => "list",
            Command::Server { .. } => "server handover",
            Command::Version { .. } => "version",
            Command::Daemons { .. } => "daemons",
            Command::Tag { .. } => "tag",
            Command::Capture { .. } => "capture",
            Command::Transcript { .. } => "transcript",
            Command::Replay { .. } => "replay",
            Command::Recognizer { .. } => "recognizer set",
            Command::Detach { .. } => "detach",
            Command::Kill { .. } => "kill",
            Command::SendKeys { .. } => "send-keys",
            Command::Inspect { .. } => "inspect",
            Command::Signal { .. } => "signal",
            Command::Record { .. } => "record",
            Command::Recording { command: RecordingCommand::Status { .. } } => "recording status",
            Command::Recording { command: RecordingCommand::Pause { .. } } => "recording pause",
            Command::Recording { command: RecordingCommand::Resume { .. } } => "recording resume",
            Command::Recording { command: RecordingCommand::Discard { .. } } => "recording discard",
            Command::Mark { .. } => "mark",
            Command::Send { .. } => "send",
            Command::ClearComposer { .. } => "clear-composer",
            Command::RestoreComposer { .. } => "restore-composer",
            Command::Interrupt { .. } => "interrupt",
            Command::Escape { .. } => "escape",
            Command::Wait { .. } => "wait",
            Command::Expect { .. } => "expect",
            Command::Transfer { .. } => "transfer",
            Command::Serve { .. } => "serve",
        }
    }
}

impl Cli {
    /// Adds product-level validation that clap cannot express across a global
    /// option and a field on one subcommand.
    pub fn try_parse_from<I, T>(args: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        <Self as Parser>::try_parse_from(args)?.validate_daemon_target()
    }

    fn validate_daemon_target(self) -> Result<Self, clap::Error> {
        if self.socket().is_some() && (self.runtime_root.is_some() || self.server.is_some() || self.hosting_epoch.is_some()) {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::ArgumentConflict,
                "--socket cannot be used with --runtime-root, --server, or --hosting-epoch",
            )
            .with_cmd(&Self::command()));
        }
        if let Command::Attach { connection: ConnectionOptions { socket: Some(_), .. }, record, .. } = &self.command {
            if record.record || record.no_record {
                return Err(clap::Error::raw(
                    clap::error::ErrorKind::ArgumentConflict,
                    "the argument '--socket <PATH>' cannot be used with '--record' or '--no-record'",
                )
                .with_cmd(&Self::command()));
            }
        }
        if let Command::Proxy { daemon, runtime_root } = &self.command {
            if (daemon.is_some() && self.server.is_some()) || (runtime_root.is_some() && self.runtime_root.is_some()) {
                return Err(clap::Error::raw(
                    clap::error::ErrorKind::ArgumentConflict,
                    "proxy takes its daemon and runtime root once: use --daemon and --runtime-root after `proxy`",
                )
                .with_cmd(&Self::command()));
            }
        }
        if self.has_conflicting_daemon_targets() {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::ArgumentConflict,
                "the argument '--server <SERVER>' cannot be used with '--from <SESSION>'",
            )
            .with_cmd(&Self::command()));
        }
        Ok(self)
    }

    fn socket(&self) -> Option<&std::path::Path> {
        match &self.command {
            Command::Attach { connection: ConnectionOptions { socket, .. }, .. }
            | Command::Watch { connection: ConnectionOptions { socket, .. }, .. }
            | Command::Packets { socket, .. } => socket.as_deref(),
            _ => None,
        }
    }

    fn has_conflicting_daemon_targets(&self) -> bool {
        self.server.is_some() && matches!(&self.command, Command::Launch { from: Some(_), .. })
    }
}

/// Recording flags shared by the session-creating commands. Recording is on by
/// default; `--no-record` opts out, and `CLEAT_RECORD` sets a boolish baseline
/// (`CLEAT_RECORD=0` disables) that an explicit flag overrides.
#[derive(Debug, Clone, Default, PartialEq, Args)]
pub struct RecordFlags {
    /// Record output to an asciicast file (default)
    #[arg(long, overrides_with = "no_record")]
    pub record: bool,
    /// Disable output recording
    #[arg(long = "no-record", overrides_with = "record")]
    pub no_record: bool,
}

/// How `attach` and `watch` reach a session.
#[derive(Debug, Clone, Default, PartialEq, Args)]
pub struct ConnectionOptions {
    /// Connect only to this Unix socket (forwarded or remote daemon)
    #[arg(long, value_name = "PATH", requires = "id", conflicts_with_all = ["server", "hosting_epoch"])]
    pub socket: Option<PathBuf>,
    #[arg(long, help = "Fail if the session does not exist")]
    pub no_create: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Args)]
pub struct AttachmentFlags {
    /// Name this attachment in seat status and watcher banners
    #[arg(long, env = "CLEAT_ATTACHMENT_IDENTITY", value_name = "NAME")]
    pub identity: Option<String>,
    /// Describe what owns this attachment
    #[arg(long = "identity-kind", env = "CLEAT_ATTACHMENT_KIND", value_parser = parse_attachment_kind, default_value = "principal")]
    pub identity_kind: AttachmentKind,
}

impl AttachmentFlags {
    fn resolve(self) -> AttachmentIdentity {
        let name = self
            .identity
            .or_else(|| std::env::var("USER").ok())
            .or_else(|| std::env::var("USERNAME").ok())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("cleat-{}", std::process::id()));
        AttachmentIdentity { kind: self.identity_kind, name }
    }
}

impl RecordFlags {
    /// Resolve the effective recording setting. Default is on; `CLEAT_RECORD`
    /// provides a boolish opt-out baseline that an explicit flag overrides.
    pub fn enabled(&self) -> bool {
        if self.record {
            true
        } else if self.no_record {
            false
        } else {
            record_default_from_env()
        }
    }
}

fn record_default_from_env() -> bool {
    match std::env::var("CLEAT_RECORD") {
        Ok(value) => parse_boolish(&value).unwrap_or(true),
        Err(_) => true,
    }
}

fn parse_boolish(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum ServerCommand {
    /// Update the running daemon to this Cleat: a new process takes its address and moves every session over
    Handover {
        /// Detach viewers that a previous release says cannot follow a session, instead of leaving it behind
        #[arg(long)]
        drop_incompatible: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum RecordingCommand {
    /// Show whether the session is recorded, and how much is held
    #[command(after_long_help = "The state is one of:\n\
                           \x20 active     output is being recorded\n\
                           \x20 paused     not recording; the history is kept\n\
                           \x20 discarded  not recording; the history was deleted\n\
                           \x20 off        the session is not recorded\n\n\
                           starts_at is the first offset still held. It is above 0 once history\n\
                           was discarded.")]
    Status {
        id: String,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    /// Stop recording and keep the history
    #[command(after_long_help = "What the program writes while paused is not recorded. Resuming marks the\n\
                           gap in the recording. The file stays: use discard to free its space.")]
    Pause { id: String },
    /// Record again, after a pause or a discard
    #[command(after_long_help = "Also starts a recording where there is none, as the record command does.\n\
                           The recording goes on with a snapshot of the screen as it is now.")]
    Resume { id: String },
    /// Delete the recorded history and stop recording; the program keeps running
    #[command(after_long_help = "Frees the recording's disk space at once and cannot be undone. Offsets and\n\
                           markers from before are gone too: commands that use one say so, and a\n\
                           replay under way stops with an error. New offsets count on from the old\n\
                           ones. Prints how many bytes were deleted.\n\n\
                           A session that was discarded and not resumed leaves no recording when it\n\
                           ends. Filesystem snapshots may still hold the deleted data.")]
    Discard {
        id: String,
        /// Record again at once
        #[arg(long)]
        restart: bool,
    },
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum RecognizerCommand {
    /// Load or replace the recognizer of a live session
    #[command(after_long_help = "Loads ID (an add-on file or bundled rules, as for launch --recognizer) and \
                           makes it the session's only recognizer, replacing any running one. The \
                           recognizer:ID tag replaces the previous selection, so recreation and host \
                           transfer keep it like a launch-time choice. Re-run after editing an add-on \
                           file to reload it. A file that fails to load changes nothing.")]
    Set {
        #[arg(value_name = "SESSION")]
        id: String,
        #[arg(value_name = "ID")]
        recognizer: String,
    },
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum Command {
    /// Attach to a session interactively
    #[command(after_long_help = "By default, creates a new session if the ID does not exist (equivalent\n\
                           to launch + attach). Use --no-create to fail if the session is missing.\n\
                           \n\
                           Unlike launch, attach enters interactive foreground mode — your terminal\n\
                           is connected to the session's PTY until you detach.\n\
                           \n\
                           Controllers share input and use the intersection of their content sizes.\n\
                           If another attachment holds exclusive control, attach falls back to watch\n\
                           mode. Use --strict to refuse instead, or --take to demote other drivers and\n\
                           claim exclusive control. --identity and --identity-kind name the attachment.\n\
                           \n\
                           Press Ctrl-] then d to detach this attachment. Ctrl-] shows other commands.\n\
                           \n\
                           Exit status: 0 for detach or a clean session end; 75 (EX_TEMPFAIL) when\n\
                           the session may still be live and a fresh connect could recover it, as when\n\
                           its daemon goes away or stays silent, or nothing answers at --socket;\n\
                           1 for refusals, unknown sessions, a daemon that isn't running here,\n\
                           or other errors.")]
    Attach {
        /// Outer terminal status support: auto probes once (200 ms; late replies discarded for 3 s).
        #[arg(long, value_enum, default_value = "auto")]
        program_status: crate::attach_status::ProgramStatusMode,
        #[arg(value_name = "ID")]
        id: Option<String>,
        #[command(flatten)]
        connection: ConnectionOptions,
        #[arg(long, value_parser = vt_engine_parser(), conflicts_with = "socket", help = crate::vt::VT_ENGINE_HELP)]
        vt: Option<VtEngineKind>,
        #[arg(long, conflicts_with = "socket", help = "Working directory for the session")]
        cwd: Option<PathBuf>,
        #[arg(long, conflicts_with = "socket", help = "Command to run (default: user's shell)")]
        cmd: Option<String>,
        #[arg(long, conflicts_with = "take", help = "Fail when exclusive control prevents driving")]
        strict: bool,
        #[arg(long, conflicts_with = "strict", help = "Take exclusive control and demote other drivers to watchers")]
        take: bool,
        #[command(flatten)]
        attachment: AttachmentFlags,
        #[command(flatten)]
        record: RecordFlags,
    },
    /// Watch a session read-only
    #[command(after_long_help = "Attaches as a read-only watcher. The session keeps its existing\n\
                           controllers; watcher typing is discarded and its size does not affect the PTY.\n\
                           Exit status: 0 for detach or a clean session end; 75 (EX_TEMPFAIL) when\n\
                           the session may still be live and a fresh connect could recover it, as when\n\
                           its daemon goes away or stays silent, or nothing answers at --socket;\n\
                           1 for refusals, unknown sessions, a daemon that isn't running here,\n\
                           or other errors.")]
    Watch {
        #[arg(long, value_enum, default_value = "auto")]
        program_status: crate::attach_status::ProgramStatusMode,
        #[arg(value_name = "ID")]
        id: String,
        #[command(flatten)]
        connection: ConnectionOptions,
        #[command(flatten)]
        attachment: AttachmentFlags,
    },
    /// Subscribe to packet render updates and print debug summaries
    Packets {
        #[arg(value_name = "ID")]
        id: String,
        /// Connect only to this Unix socket (forwarded or remote daemon)
        #[arg(long, value_name = "PATH", conflicts_with_all = ["server", "hosting_epoch"])]
        socket: Option<PathBuf>,
        #[arg(long, default_value_t = 1, value_parser = parse_positive_usize, help = "Number of render packets to print")]
        count: usize,
    },
    /// Relay stdio to a daemon's packet socket (the far end of a remote attach)
    #[command(after_long_help = "Connects to the daemon's socket and copies bytes between it and stdin/stdout\n\
                           until either side closes, without interpreting them. A provider's command\n\
                           transport runs it on the daemon's host, e.g. `ssh host cleat proxy --daemon work`.\n\
                           It never starts or recovers a daemon: an unreachable daemon exits non-zero with\n\
                           a one-line reason on stderr. SSH is the authentication; the proxy adds none.")]
    Proxy {
        /// Daemon to relay to (explicit > CLEAT_DAEMON > default)
        #[arg(long, value_name = "NAME", value_parser = parse_daemon_name)]
        daemon: Option<String>,
        /// Runtime root holding the daemon (default: discovered)
        #[arg(long, value_name = "PATH")]
        runtime_root: Option<PathBuf>,
    },
    /// Create a new session
    #[command(
        alias = "create",
        after_long_help = "Without a command, the session runs the user's login shell ($SHELL; PowerShell on Windows).\n\
                           --cmd runs a command line through that shell: `$SHELL -lc CMD` (`cmd.exe /D /C CMD` on Windows),\n\
                           so login profiles apply. Arguments after `--` are executed directly instead, with no shell and no\n\
                           profile: the program is searched on the PATH of the child environment (--env/--env-clear).\n\
                           Example: cleat launch work --env-clear --env PATH=/opt/bin:/usr/bin -- tool --flag 'two words'\n\
                           \n\
                           Tip: launch a shell (e.g. zsh) and use `send` to run commands.\nSessions exit when the launched process exits."
    )]
    Launch {
        #[arg(value_name = "ID", help = "Session name: any text without NUL")]
        id: Option<String>,
        /// Launch in the daemon that owns this source session
        #[arg(long, value_name = "SESSION", value_parser = parse_session_name)]
        from: Option<String>,
        #[arg(long, help = "Output as JSON")]
        json: bool,
        #[arg(long, value_name = "COLSxROWS", value_parser = parse_terminal_size, help = "Initial terminal size, e.g. 120x40")]
        size: Option<TerminalSize>,
        #[arg(long, value_parser = vt_engine_parser(), help = crate::vt::VT_ENGINE_HELP)]
        vt: Option<VtEngineKind>,
        #[arg(long, help = "Working directory for the session")]
        cwd: Option<PathBuf>,
        #[arg(long, help = "Command to run (default: user's shell)")]
        cmd: Option<String>,
        #[arg(long = "tag", value_name = "TAG", allow_hyphen_values = true, help = "Attach an opaque tag to the session; repeatable")]
        tags: Vec<String>,
        /// Select an application recognizer explicitly.
        #[arg(long)]
        recognizer: Option<String>,
        #[arg(long = "env", value_name = "NAME=VALUE", value_parser = parse_environment, help = "Set a child environment variable; repeatable")]
        environment: Vec<(String, String)>,
        /// Start with an empty child environment before applying --env and Cleat identity/coordinates.
        #[arg(long)]
        env_clear: bool,
        #[command(flatten)]
        record: RecordFlags,
        /// Program and arguments to run directly, without a shell or login profile
        #[arg(last = true, value_name = "PROGRAM", conflicts_with = "cmd")]
        argv: Vec<String>,
    },
    /// List all sessions
    List {
        #[arg(long, help = "Output as JSON")]
        json: bool,
        #[arg(long, help = "Watch directory updates after printing the initial snapshot")]
        watch: bool,
        #[arg(long, conflicts_with = "watch", help = "Enumerate sessions from every daemon directory under the runtime root")]
        all: bool,
        #[arg(long = "selector", value_name = "TAG", allow_hyphen_values = true, help = "Require an exact opaque tag match; repeatable")]
        selectors: Vec<String>,
    },
    /// Manage the running daemon
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// Show client build information and optionally query the running daemon
    Version {
        #[arg(long, help = "Query the selected daemon without starting it")]
        daemon: bool,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    /// List discoverable daemons (best effort; private state roots may not be found)
    Daemons {
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    /// Add or remove opaque session tags
    Tag {
        #[arg(value_name = "ID")]
        id: String,
        #[arg(value_name = "+TAG|-TAG", required = true, num_args = 1.., allow_hyphen_values = true)]
        mutations: Vec<String>,
    },
    /// Manage a running session's application recognizer
    Recognizer {
        #[command(subcommand)]
        command: RecognizerCommand,
    },
    /// Capture terminal screen content
    #[command(after_long_help = "Returns the current rendered screen from the VT engine.\n\
                           Requires a functional VT engine (not passthrough).\n\
                           \n\
                           For recorded output since a checkpoint, use the transcript command.")]
    Capture { id: String },
    /// Read recorded output since a checkpoint
    #[command(after_long_help = "Returns recorded PTY output after the given offset or named\n\
                           marker. Requires an active recording.\n\
                           \n\
                           Use mark to set a named checkpoint, then transcript --since-marker\n\
                           to read output produced after that point.\n\
                           \n\
                           --raw is accepted but currently produces the same output as non-raw.\n\
                           VT-rendered replay for the non-raw path is planned.\n\
                           \n\
                           When the chosen end bound cannot be reached (e.g. --until-idle with\n\
                           no matching gap, --until-next-marker with no later marker), the slice\n\
                           falls back to end-of-recording and a line of the form\n\
                           `# bounded by EOF (<reason>)` is written to stderr.")]
    Transcript {
        id: String,
        /// Offset in the recording, as mark prints it (0: the start of what is held)
        #[arg(long, conflicts_with = "since_marker")]
        since: Option<u64>,
        /// Named marker to use as the start offset
        #[arg(long, conflicts_with = "since")]
        since_marker: Option<String>,
        /// Offset in the recording at which the slice ends
        #[arg(long, conflicts_with_all = ["until_marker", "until_next_marker", "until_idle"])]
        until: Option<u64>,
        /// Named marker to use as the end offset.
        #[arg(long, conflicts_with_all = ["until", "until_next_marker", "until_idle"])]
        until_marker: Option<String>,
        /// Slice until the chronologically-next named marker after the start.
        #[arg(long, conflicts_with_all = ["until", "until_marker", "until_idle"])]
        until_next_marker: bool,
        /// Slice until the recording is idle for this duration (e.g., 500ms, 2s).
        #[arg(long, value_parser = crate::duration_parser::parse_humantime_or_seconds, conflicts_with_all = ["until", "until_marker", "until_next_marker"])]
        until_idle: Option<std::time::Duration>,
        /// Return raw event data instead of VT-rendered text
        #[arg(long)]
        raw: bool,
    },
    /// Play back a recorded cast file (or slice) at controlled speed.
    #[command(long_about = "\
Play a cast file to stdout at controlled speed. The positional argument is a \
path to a .cast file; alternatively use --session <id> to replay a running \
session's recording. \n\
\n\
Slice bounds (--since, --since-marker, --until, --until-marker, \
--until-next-marker, --until-idle) match the `transcript` command's \
semantics. Marker-based flags require --session because markers are \
resolved through the live daemon socket. \n\
")]
    Replay {
        /// Path to the .cast file. Mutually exclusive with --session.
        #[arg(conflicts_with = "session", required_unless_present = "session")]
        path: Option<std::path::PathBuf>,
        /// Session ID whose recording should be replayed.
        #[arg(long, conflicts_with = "path", required_unless_present = "path")]
        session: Option<String>,

        /// Offset in the recording, as mark prints it (0: the start of what is held)
        #[arg(long, conflicts_with = "since_marker")]
        since: Option<u64>,
        /// Named marker to use as the start offset (requires --session).
        #[arg(long, conflicts_with_all = ["since", "path"])]
        since_marker: Option<String>,

        /// Offset in the recording at which the slice ends
        #[arg(long, conflicts_with_all = ["until_marker", "until_next_marker", "until_idle"])]
        until: Option<u64>,
        /// Named marker to use as the end offset (requires --session).
        #[arg(long, conflicts_with_all = ["until", "until_next_marker", "until_idle", "path"])]
        until_marker: Option<String>,
        /// Slice until the chronologically-next named marker after the start (requires --session).
        #[arg(long, conflicts_with_all = ["until", "until_marker", "until_idle", "path"])]
        until_next_marker: bool,
        /// Slice until the recording is idle for this duration (e.g., 500ms, 2s).
        #[arg(long, value_parser = crate::duration_parser::parse_humantime_or_seconds, conflicts_with_all = ["until", "until_marker", "until_next_marker"])]
        until_idle: Option<std::time::Duration>,

        /// Gap multiplier; >1 faster, <1 slower (default: 1.0).
        #[arg(long, value_parser = crate::replay::parse_speed, default_value = "1.0")]
        speed: f64,
        /// Clamp any inter-event gap to this maximum after speed scaling.
        #[arg(long, value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        max_idle: Option<std::time::Duration>,
    },
    /// Detach from a session
    Detach { id: String },
    /// Terminate a session and wait for it to exit
    #[command(after_long_help = "On Unix, sends TERM to the session tree, then KILL after a two-second grace period.\n\
                           Waits up to about three seconds for session exit; reports an error on timeout.\n\
                           Preserves recorded sessions unless --purge is requested.\n\
                           Use signal to deliver exactly one signal without escalation.")]
    Kill {
        #[arg(value_name = "ID")]
        id: String,
        #[arg(long, help = "Delete any preserved recording for the session")]
        purge: bool,
    },
    /// Send key sequences using tmux-style names
    #[command(
        after_long_help = "Key names: Enter, Escape (Esc), Tab, BSpace, Space,\n           Up, Down, Left, Right, Home, End,\n           PgUp (PageUp), PgDn (PageDown),\n           IC (Insert), DC (Delete),\n           F1-F12, BTab (Shift-Tab)\n\nModifiers:  C-x (Ctrl), M-x (Meta/Alt), S-x (Shift)\n            ^x  (Ctrl, alternative syntax)\n\nExamples:   cleat send-keys myapp Enter\n            cleat send-keys myapp C-c\n            cleat send-keys myapp -l 'literal text'\n            cleat send-keys myapp -H 1b5b41"
    )]
    SendKeys {
        #[arg(value_name = "ID")]
        id: String,
        #[arg(short = 'l', conflicts_with = "hex", help = "Send keys as literal characters")]
        literal: bool,
        #[arg(short = 'H', conflicts_with = "literal", help = "Send keys as hex-encoded bytes")]
        hex: bool,
        #[arg(short = 'N', default_value_t = 1, value_parser = parse_repeat, help = "Repeat the key sequence N times")]
        repeat: usize,
        #[arg(value_name = "KEY", required = true, num_args = 1..)]
        keys: Vec<String>,
        #[arg(long, value_name = "NAME", help = "Set a named marker before sending (requires recording)")]
        mark_before: Option<String>,
    },
    /// Show session state and process info
    #[command(after_long_help = "Returns session metadata: state, terminal dimensions, process info\n\
                           (leader PID, foreground PGID), attachment status, and recording info.\n\
                           \n\
                           NOTE: The cwd field reflects the working directory at launch time.\n\
                           It does not track the shell's current directory after cd commands.")]
    Inspect {
        id: String,
        /// Show rule matches, captures, and provenance.
        #[arg(long)]
        explain: bool,
        #[arg(long, help = "Output as JSON")]
        json: bool,
        #[arg(long, help = "Output the screen region tree as JSON (--json optional; stable selectors v1)")]
        screen: bool,
        #[arg(long, requires = "screen", conflicts_with = "text_only")]
        select: Option<String>,
        #[arg(long, requires = "screen", conflicts_with = "json")]
        text_only: bool,
        #[arg(long, requires = "screen", default_value = "graph", value_parser = ["graph"])]
        producer: String,
    },
    /// Send an OS signal to the session process
    Signal {
        id: String,
        signal: String,
        #[arg(long, default_value = "foreground", help = "Signal target: foreground (default), leader, or tree")]
        target: String,
    },
    /// Enable output recording
    #[command(after_long_help = "Starts recording PTY output to an asciicast v3 .cast file.\n\
                           Recording can also be enabled at launch time with --record.\n\
                           Markers (via the mark command) require an active recording.")]
    Record { id: String },
    /// Show, pause, resume or discard a running session's recording
    Recording {
        #[command(subcommand)]
        command: RecordingCommand,
    },
    /// Set a named marker in the recording
    #[command(after_long_help = "Returns the current offset in the recording. Named markers can be\n\
                           used with transcript --since-marker to get output recorded after\n\
                           that point. Requires an active recording.")]
    Mark {
        id: String,
        /// Optional marker name — stores the current offset with this label
        #[arg(value_name = "NAME")]
        name: Option<String>,
    },
    /// Send text to a session
    #[command(after_long_help = "Sends text as PTY input — the same as typing on a keyboard.\n\
                           By default, Enter is appended (disable with --no-enter).\n\
                           Use --submit for TUI composers: it paste-encodes the\n\
                           text, waits briefly, then sends Enter as a separate key.\n\
                           Use --paste to put text in a TUI composer without submitting\n\
                           it: the text is paste-encoded and no Enter is sent.\n\
                           \n\
                           In interactive shells, the sent text will be echoed back in the\n\
                           terminal output before any command results appear. This means\n\
                           recorded output (transcript, expect) includes both the echoed\n\
                           command and its output.\n\
                           \n\
                           Recommended pattern for capturing command output:\n\
                           \x20 cleat send my-session 'make test' --mark-before m1\n\
                           \x20 cleat expect my-session --since-marker m1 --text 'pattern'\n\
                           \x20 cleat transcript my-session --since-marker m1\n\
                           \n\
                           Manual TUI composer workaround:\n\
                           \x20 cleat send my-session --no-enter '<prompt>'\n\
                           \x20 sleep 2\n\
                           \x20 cleat send-keys my-session Enter")]
    Send {
        /// Acknowledge completed/error status as user input.
        #[arg(long)]
        ack: bool,
        id: String,
        #[arg(value_name = "TEXT", help = "Text to send")]
        text: String,
        #[arg(long, help = "Do not append Enter after the text")]
        no_enter: bool,
        #[arg(long, conflicts_with = "no_enter", help = "Paste-encode text, then send delayed Enter in one daemon transaction")]
        submit: bool,
        #[arg(long, conflicts_with_all = ["no_enter", "submit"], help = "Paste-encode text without sending Enter")]
        paste: bool,
        /// Refuse unless controller input has been quiet for this duration (heuristic; drafts may remain).
        #[arg(long, value_name = "DURATION", value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        controller_idle: Option<Duration>,
        #[arg(long = "if", value_name = "SELECTOR", help = "Refuse unless the screen selector matches atomically before writing")]
        selector: Option<String>,
        #[arg(long, value_name = "NAME", help = "Set a named marker before sending (requires recording)")]
        mark_before: Option<String>,
        #[arg(
            long,
            value_name = "KEY",
            help = "Idempotency key (1-256 bytes): if already accepted for this session, write nothing and print `already <unix-ms>`"
        )]
        key: Option<String>,
    },
    /// Delete an abandoned composer draft, only if it is still exactly the draft read
    #[command(after_long_help = "Read the draft from `inspect --json` (the recognizer's composer value), \
                           then pass it back with --draft. The daemon deletes it only while the \
                           composer still shows exactly that value and controller input has been \
                           quiet for --controller-idle, atomically with the write. Nothing else is \
                           edited and nothing is submitted.\n\n\
                           Exit codes: 0 cleared, 1 refused (retryable: not-matched, role-absent, \
                           controller-active), 2 unsupported or error.")]
    ClearComposer {
        id: String,
        /// The exact composer value that was read and is to be deleted.
        #[arg(long, value_name = "TEXT")]
        draft: String,
        /// Refuse unless controller input has been quiet for this duration.
        #[arg(long, value_name = "DURATION", value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        controller_idle: Duration,
        #[arg(long, value_name = "NAME", help = "Set a named marker before clearing (requires recording)")]
        mark_before: Option<String>,
        /// Keep the draft with the session, in the same step, until restore-composer types it back.
        #[arg(long)]
        set_aside: bool,
    },
    /// Type back the drafts `clear-composer --set-aside` keeps, without submitting them
    #[command(after_long_help = "Types them only into an empty composer, once controller input has been \
                           quiet for --controller-idle, and forgets them in the same step. With \
                           nothing set aside it writes nothing and succeeds. `list --json` and \
                           `inspect --json` report draft_set_aside while any are kept; they go with \
                           the session when its program ends.\n\n\
                           Exit codes: 0 typed back or nothing to do, 1 refused and still set aside \
                           (retryable: not-matched, role-absent, controller-active), 2 unsupported or error.")]
    RestoreComposer {
        id: String,
        /// Refuse unless controller input has been quiet for this duration.
        #[arg(long, value_name = "DURATION", value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        controller_idle: Duration,
    },
    /// Send Ctrl-C to a session
    Interrupt { id: String },
    /// Send Escape to a session
    Escape { id: String },
    /// Wait for a condition before continuing
    #[command(after_long_help = "Conditions (OR semantics — any match wins):\n\
                           \x20 --idle-time N  Wait until no PTY output for N seconds\n\
                           \x20 --text STR     Wait until STR appears on the VT screen\n\
                           \x20 --screen-stable N  Wait until the rendered screen is stable for N (e.g., 500ms, 2s)\n\
                           \n\
                           \x20 --select SEL   Wait until a selector matches the current screen (stable v1)\n\
                           \n\
                           At least one condition is required.\n\
                           \n\
                           NOTE: --text matches against the current VT screen state. If the\n\
                           text is already visible when wait is called, it returns immediately.\n\
                           For edge-triggered text matching on new output, use the expect\n\
                           command with --since-marker.\n\
                           \n\
                           \x20 --state working,blocked  Wait for any matching program status record\n\
                           \n\
                           Exit codes:\n\
                           \x20 0  Condition met (ready)\n\
                           \x20 1  Timeout reached\n\
                           \x20 2  Error or session exited\n\
                           \x20 124  The daemon did not answer (see --deadline)\n\
                           \n\
                           JSON output (--json): {\"status\": \"ready|timeout|session_gone\", \"elapsed_ms\": N}")]
    Wait {
        id: String,
        /// Wait until output settles for this duration (e.g., 500ms, 2s, or plain seconds).
        #[arg(long, value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        idle_time: Option<std::time::Duration>,
        #[arg(long, help = "Wait until this text appears on screen")]
        text: Option<String>,
        #[arg(long, help = "Wait for a screen selector (stable v1); advisory, use an atomic guard before dependent writes")]
        select: Option<String>,
        /// Wait until the rendered screen is stable for this duration (e.g., 500ms, 2s, or plain seconds).
        #[arg(long, value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        screen_stable: Option<std::time::Duration>,
        /// Wait until any record has one of these OSC 7501 states.
        #[arg(long, value_parser = program_state_parser(), value_delimiter = ',')]
        state: Vec<ProgramState>,
        #[arg(long, default_value_t = 30.0, help = "Maximum seconds to wait (default: 30)")]
        timeout: f64,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    /// Wait for text in recorded output since a checkpoint
    #[command(after_long_help = "Edge-triggered text wait: blocks until the given text appears in\n\
                           recorded output after the specified checkpoint. Unlike wait --text,\n\
                           which checks the current VT screen, expect only matches NEW output\n\
                           recorded since the marker.\n\
                           \n\
                           Requires an active recording and --since or --since-marker.\n\
                           \n\
                           WARNING: In interactive shells, recorded output includes the echoed\n\
                           command text. If you send 'make test; echo DONE' and then expect\n\
                           --text DONE, it may match the echoed command line before the actual\n\
                           output appears. To avoid false positives, wait for text that does\n\
                           NOT appear in the command you sent, or use wait --idle-time first\n\
                           to let the command complete.\n\
                           \n\
                           Exit codes:\n\
                           \x20 0  Text found\n\
                           \x20 1  Timeout reached\n\
                           \x20 2  Error or session exited\n\
                           \x20 124  The daemon did not answer (see --deadline)\n\
                           \n\
                           JSON output (--json): {\"status\": \"ready|timeout|session_gone\", \"elapsed_ms\": N}")]
    Expect {
        id: String,
        #[arg(long, required = true, help = "Text pattern to search for in recorded output")]
        text: String,
        /// Offset in the recording to search from (0: the start of what is held)
        #[arg(long, conflicts_with = "since_marker")]
        since: Option<u64>,
        /// Named marker to use as the start offset
        #[arg(long, conflicts_with = "since")]
        since_marker: Option<String>,
        #[arg(long, default_value_t = 30.0, help = "Maximum seconds to wait (default: 30)")]
        timeout: f64,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    /// Move a live session to another daemon without interrupting it (Unix)
    #[command(after_long_help = "The session keeps running: its PTY, child process, and recording move\n\
                           to the target daemon, and its hosting epoch advances by one. Attached\n\
                           viewers are detached, with a message that names the new daemon.\n\
                           \n\
                           If the target does not become ready in time, nothing moves.")]
    Transfer {
        id: String,
        /// Target daemon
        #[arg(long, value_parser = parse_daemon_name)]
        to: String,
        /// Runtime root of the target daemon, when it differs from this one
        #[arg(long, hide = true)]
        to_runtime_root: Option<PathBuf>,
        /// Give up if the target is not ready within this time (default 10s)
        #[arg(long, value_parser = crate::duration_parser::parse_humantime_or_seconds)]
        timeout: Option<std::time::Duration>,
        #[arg(long, help = "Output as JSON")]
        json: bool,
    },
    #[command(hide = true)]
    Serve {
        /// Take over from the process that serves the daemon now
        #[arg(long)]
        replace: bool,
    },
}

/// Uses `command()` instead of `Cli::parse()` so --help renders the workflow
/// snippet alongside BUILD_SUPPORT_MESSAGE (which can't be concatenated at
/// compile time since it's a const &str, not a literal).
pub fn parse() -> Cli {
    let cli = Cli::from_arg_matches(&command().get_matches()).expect("clap arg parsing should not fail after get_matches succeeds");
    cli.validate_daemon_target().unwrap_or_else(|err| err.exit())
}

pub fn command() -> clap::Command {
    let cmd = Cli::command();
    let existing = cmd.get_after_long_help().map(|s| s.to_string()).unwrap_or_default();
    let combined = format!("{existing}\n\n{}", crate::vt::BUILD_SUPPORT_MESSAGE);
    cmd.after_long_help(combined)
}

#[derive(Debug)]
pub enum ExecResult {
    Ok(Option<String>),
    Err(String),
    Exit { code: i32, message: Option<String>, output: Option<String> },
}

impl ExecResult {
    /// Test helper — panics on `Err` or `Exit`. Not intended for production use.
    #[doc(hidden)]
    pub fn expect(self, msg: &str) -> Option<String> {
        match self {
            ExecResult::Ok(v) => v,
            ExecResult::Err(e) => panic!("{msg}: {e}"),
            ExecResult::Exit { code, message, .. } => {
                panic!("{msg}: exit code {code}{}", message.map(|m| format!(": {m}")).unwrap_or_default())
            }
        }
    }

    /// Test helper — panics on `Ok` or `Exit`. Not intended for production use.
    #[doc(hidden)]
    pub fn expect_err(self, msg: &str) -> String {
        match self {
            ExecResult::Err(e) => e,
            ExecResult::Ok(v) => panic!("{msg}: got Ok({v:?})"),
            ExecResult::Exit { code, message, .. } => {
                panic!("{msg}: got Exit {{ code: {code}, message: {message:?} }}")
            }
        }
    }
}

fn check_foreground_nesting(
    root: &std::path::Path,
    daemon: &str,
    id: Option<&str>,
    ambient: Option<&crate::runtime::AmbientSessionCoordinates>,
) -> Result<(), String> {
    let Some(ambient) = ambient else { return Ok(()) };
    let absolute = |path: &std::path::Path| -> Result<PathBuf, String> {
        // Existing roots may have symlink aliases. Resolve those before comparing.
        if let Ok(path) = path.canonicalize() {
            return Ok(path);
        }
        std::path::absolute(path).map_err(|err| format!("resolve runtime root: {err}"))
    };
    let source = format!("{} / {}", ambient.daemon_name(), ambient.session_id());
    if id == Some(ambient.session_id())
        && absolute(&RuntimeLayout::new(absolute(root)?).with_daemon(daemon.to_owned())?.daemon_dir())?
            == absolute(&RuntimeLayout::new(absolute(ambient.runtime_root())?).with_daemon(ambient.daemon_name().to_owned())?.daemon_dir())?
    {
        return Err(format!("cannot attach to {source} from inside itself: this would create an output loop. Detach with Ctrl-] then d, or use a fresh terminal tab."));
    }
    Ok(())
}

fn format_handover(report: &crate::server::HandoverReport) -> String {
    if !report.changed && report.stayed.is_empty() {
        return "nothing to hand over".into();
    }
    let build = |process: &crate::server::HandoverProcess| match &process.build {
        Some(build) => build.to_string(),
        None => "unknown build".into(),
    };
    let detached: usize = report.moved.iter().map(|session| session.dropped_clients.len()).sum();
    let mut output = format!(
        "{}: {} -> {}: {} sessions moved, {} stayed, {detached} viewers detached",
        report.current.name,
        build(&report.old),
        build(&report.current),
        report.moved.len(),
        report.stayed.len(),
    );
    for session in &report.moved {
        output.push_str(&format!("\n{}: moved (hosting epoch {})", session.session_id, session.hosting_epoch));
        for client in &session.dropped_clients {
            output.push_str(&format!("\n  detached: {client}"));
        }
        if let Some(warning) = &session.warning {
            output.push_str(&format!("\n  warning: {warning}"));
        }
    }
    for session in &report.stayed {
        output.push_str(&format!("\n{}: stayed with the earlier process: {}", session.session_id, session.reason));
    }
    if let Some(warning) = &report.warning {
        output.push_str(&format!("\nwarning: {warning}"));
    }
    output
}

fn attach_error_result(error: crate::session::AttachError) -> ExecResult {
    match error {
        crate::session::AttachError::Reconnect(message) => ExecResult::Exit { code: 75, message: Some(message), output: None },
        crate::session::AttachError::Other(message) => ExecResult::Err(message),
    }
}

fn relay_socket(
    socket: &std::path::Path,
    id: &str,
    role: ChannelRole,
    attachment: &AttachmentFlags,
    strict: bool,
    take: bool,
    program_status: crate::attach_status::ProgramStatusMode,
) -> ExecResult {
    (|| {
        crate::socket_client::ensure_supported()?;
        let handlers = crate::platform::terminal::AttachSignalHandlers::install()?;
        let attached = crate::socket_client::attach(socket, id, attachment.clone().resolve(), role, strict, take)?;
        deadline::lift();
        attached.relay_stdio_with_program_status(handlers, program_status)
    })()
    .map_or_else(attach_error_result, |_| ExecResult::Ok(None))
}

/// Execute socket commands before constructing or discovering a local service.
/// `None` means this command uses the ordinary local runtime.
fn execute_socket(cli: &Cli) -> Option<ExecResult> {
    match &cli.command {
        Command::Attach {
            connection: ConnectionOptions { socket: Some(socket), .. },
            id,
            attachment,
            strict,
            take,
            program_status,
            ..
        } => {
            let id = id.as_deref().expect("clap requires an ID with --socket");
            Some(relay_socket(socket, id, ChannelRole::Controller, attachment, *strict, *take, *program_status))
        }
        Command::Watch { connection: ConnectionOptions { socket: Some(socket), .. }, id, attachment, program_status } => {
            Some(relay_socket(socket, id.as_str(), ChannelRole::Watcher, attachment, false, false, *program_status))
        }
        Command::Packets { socket: Some(socket), id, count } => Some(
            (|| {
                crate::session_name::validate_session_name(id)?;
                let (client, directory) = crate::socket_client::connect_packets(socket)?;
                render_packet_summaries(client, directory, id, *count)
                    .map_err(|err| format!("socket packets: {err}; recovery requires a fresh connect"))
            })()
            .map_or_else(ExecResult::Err, |lines| ExecResult::Ok(Some(lines.join("\n")))),
        ),
        Command::Proxy { daemon, runtime_root } => Some(
            (|| {
                let root = runtime_root.clone().or_else(|| cli.runtime_root.clone());
                let layout = match root {
                    Some(root) => RuntimeLayout::new(root),
                    None => RuntimeLayout::discover()?,
                };
                let ambient = std::env::var_os(AMBIENT_DAEMON_ENV)
                    .map(|name| name.into_string().map_err(|_| format!("{AMBIENT_DAEMON_ENV} must be valid UTF-8")))
                    .transpose()?
                    .map(|name| crate::runtime::ambient_daemon_name(Some(name)));
                let layout = match daemon.clone().or_else(|| cli.server.clone()).or(ambient) {
                    Some(name) => layout.with_daemon(name)?,
                    None => layout,
                };
                crate::proxy::run(&layout)
            })()
            .map_or_else(ExecResult::Err, |_| ExecResult::Ok(None)),
        ),
        _ => None,
    }
}

/// Execute a CLI command, discovering local state only if its route needs it.
pub fn execute_discovered(cli: Cli) -> ExecResult {
    let root = cli.runtime_root.clone();
    execute_with_service(cli, || match root {
        Some(root) => Ok(SessionService::new(RuntimeLayout::new(root))),
        None => SessionService::discover(),
    })
}

pub fn execute(cli: Cli, service: &SessionService) -> ExecResult {
    execute_with_service(cli, || Ok(service.clone()))
}

/// `timeout(1)`'s status for a command that ran out of time.
const TIMED_OUT: i32 = 124;

fn execute_with_service(cli: Cli, service: impl FnOnce() -> Result<SessionService, String>) -> ExecResult {
    // The daemon itself runs until it is told to stop.
    if matches!(cli.command, Command::Serve { .. }) {
        return execute_unlimited(cli, service);
    }
    let session = match &cli.command {
        Command::Launch { id, .. } => id.as_deref(),
        command => command.session(),
    };
    let name = format!("cleat {} {}", cli.command.verb(), session.unwrap_or_default());
    // The session may be live behind a daemon that says nothing.
    let status = if matches!(cli.command, Command::Attach { .. } | Command::Watch { .. }) { 75 } else { TIMED_OUT };
    let _limit = deadline::begin(name.trim_end(), cli.deadline.unwrap_or_else(deadline::limit));
    match execute_unlimited(cli, service) {
        ExecResult::Err(message) | ExecResult::Exit { message: Some(message), .. } if deadline::has_expired() => {
            ExecResult::Exit { code: status, message: Some(message), output: None }
        }
        result => result,
    }
}

fn execute_unlimited(cli: Cli, service: impl FnOnce() -> Result<SessionService, String>) -> ExecResult {
    if let Some(result) = execute_socket(&cli) {
        return result;
    }
    let service = match service() {
        Ok(service) => service,
        Err(err) => return ExecResult::Err(err),
    };
    execute_local(cli, &service)
}

fn execute_local(cli: Cli, service: &SessionService) -> ExecResult {
    if cli.has_conflicting_daemon_targets() {
        return ExecResult::Err("--server cannot be used with --from".to_string());
    }
    let source = match &cli.command {
        Command::Launch { from, .. } => from.as_deref(),
        _ => None,
    };
    let holder = service.clone().with_hosting_epoch(cli.hosting_epoch);
    let service = &holder;
    let daemon_target = match resolve_daemon_target(cli.server.as_deref(), source, std::env::var_os(AMBIENT_DAEMON_ENV), service) {
        Ok(daemon_target) => daemon_target,
        Err(err) => return ExecResult::Err(err),
    };
    let service = match service.with_daemon(daemon_target.name().to_string()) {
        Ok(service) => service,
        Err(err) => return ExecResult::Err(err),
    };
    let service = match cli
        .command
        .session()
        .map(|id| {
            if matches!(&cli.command, Command::Attach { connection: ConnectionOptions { no_create: false, .. }, .. }) {
                service.for_attach(id)
            } else {
                service.for_session(id)
            }
        })
        .transpose()
    {
        Ok(Some(target)) => target,
        Ok(None) => service,
        Err(err) => return ExecResult::Err(err),
    };
    let service = &service;
    let foreground = match &cli.command {
        Command::Attach { id, .. } => Some(id.as_deref()),
        Command::Watch { id, .. } => Some(Some(id.as_str())),
        _ => None,
    };
    if let Some(id) = foreground {
        let ambient = match crate::runtime::ambient_session_coordinates() {
            Ok(ambient) => ambient,
            Err(err) => return ExecResult::Err(err),
        };
        if let Err(err) = check_foreground_nesting(service.layout_root(), daemon_target.name(), id, ambient.as_ref()) {
            return ExecResult::Err(err);
        }
    }
    match cli.command {
        Command::Attach {
            id,
            connection: ConnectionOptions { socket: _, no_create },
            vt,
            cwd,
            cmd,
            strict,
            take,
            attachment,
            record,
            program_status,
        } => {
            // Windows can provide basic sessions through ConPTY plus the
            // passthrough engine while Ghostty VT support is still optional.
            #[cfg(not(windows))]
            if !no_create && !crate::vt::functional_vt_available() {
                return ExecResult::Err(crate::vt::nonfunctional_build_error());
            }
            // Install signal handlers before the handshake: the daemon
            // considers us attached (and observers may act on it) the moment
            // the grant lands, which can precede the relay starting.
            let signal_handlers = match crate::platform::terminal::AttachSignalHandlers::install() {
                Ok(handlers) => handlers,
                Err(e) => return ExecResult::Err(e),
            };
            let (_attached, guard) = match service.attach(
                id,
                vt,
                cwd,
                cmd,
                no_create,
                AttachOptions { record: record.enabled(), identity: attachment.resolve(), strict, take },
            ) {
                Ok(v) => v,
                Err(e) => return attach_error_result(e),
            };
            deadline::lift();
            match guard.relay_stdio_with_program_status(signal_handlers, program_status) {
                Ok(()) => ExecResult::Ok(None),
                Err(e) => attach_error_result(e),
            }
        }
        Command::Watch { id, connection: _, attachment, program_status } => {
            let signal_handlers = match crate::platform::terminal::AttachSignalHandlers::install() {
                Ok(handlers) => handlers,
                Err(e) => return ExecResult::Err(e),
            };
            let guard = match service.watch(&id, attachment.resolve()) {
                Ok(v) => v,
                Err(e) => return attach_error_result(e),
            };
            deadline::lift();
            match guard.relay_stdio_with_program_status(signal_handlers, program_status) {
                Ok(()) => ExecResult::Ok(None),
                Err(e) => attach_error_result(e),
            }
        }
        // Relays without a local service; `execute_socket` runs it first.
        Command::Proxy { .. } => unreachable!("proxy is dispatched before local service construction"),
        Command::Packets { id, count, socket: _ } => match run_packets_command(service, &id, count) {
            Ok(lines) if lines.is_empty() => ExecResult::Ok(None),
            Ok(lines) => ExecResult::Ok(Some(lines.join("\n"))),
            Err(err) => ExecResult::Err(err),
        },
        Command::Launch { id, from: _, json, size, vt, cwd, cmd, mut tags, recognizer, environment, env_clear, record, argv } => {
            if let Some(id) = recognizer {
                tags.push(format!("recognizer:{id}"));
            }
            let tags = match normalize_cli_tags(tags) {
                Ok(tags) => tags,
                Err(err) => return ExecResult::Err(err),
            };
            if let Err(error) = crate::recognizer::selected_id(&tags) {
                return ExecResult::Err(error);
            }
            // Windows can provide basic sessions through ConPTY plus the
            // passthrough engine while Ghostty VT support is still optional.
            #[cfg(not(windows))]
            if !crate::vt::functional_vt_available() {
                return ExecResult::Err(crate::vt::nonfunctional_build_error());
            }
            let options = crate::session::SessionStartOptions {
                record: record.enabled(),
                initial_size: size.unwrap_or_default(),
                colors: cleat_protocol::vt::TerminalColors::default(),
                tags,
                environment_policy: if env_clear {
                    crate::runtime::ChildEnvironmentPolicy::Declared
                } else {
                    crate::runtime::ChildEnvironmentPolicy::Inherit
                },
                environment,
                argv: (!argv.is_empty()).then_some(argv),
            };
            let create_result = match &daemon_target {
                DaemonTarget::Running(daemon) => service.create_with_options_in_running_daemon(daemon, id, vt, cwd, cmd, options),
                DaemonTarget::AutoStart(_) => service.create_with_options(id, vt, cwd, cmd, options),
            };
            let created = match create_result {
                Ok(v) => v,
                Err(e) => return ExecResult::Err(e),
            };
            if json {
                match serde_json::to_string(&created) {
                    Ok(s) => ExecResult::Ok(Some(s)),
                    Err(err) => ExecResult::Err(format!("serialize create result: {err}")),
                }
            } else {
                ExecResult::Ok(Some(created.id))
            }
        }
        Command::List { json, watch, all, selectors } => {
            let selectors = match normalize_cli_tags(selectors) {
                Ok(selectors) => selectors,
                Err(err) => return ExecResult::Err(err),
            };
            if watch {
                return match run_list_watch_command(service, &selectors, json) {
                    Ok(()) => ExecResult::Ok(None),
                    Err(err) => ExecResult::Err(err),
                };
            }
            let sessions = match if all { service.list_all_with_selectors(&selectors) } else { service.list_with_selectors(&selectors) } {
                Ok(v) => v,
                Err(e) => return ExecResult::Err(e),
            };
            if json {
                match serde_json::to_string(&sessions) {
                    Ok(s) => ExecResult::Ok(Some(s)),
                    Err(err) => ExecResult::Err(format!("serialize list result: {err}")),
                }
            } else if sessions.is_empty() {
                ExecResult::Ok(None)
            } else {
                ExecResult::Ok(Some(sessions.iter().map(format_session_human).collect::<Vec<_>>().join("\n")))
            }
        }
        Command::Server { command: ServerCommand::Handover { drop_incompatible, json } } => match service.handover(drop_incompatible) {
            Err(err) => ExecResult::Err(err),
            Ok(report) => {
                let output = if json {
                    match serde_json::to_string(&report) {
                        Ok(output) => output,
                        Err(err) => return ExecResult::Err(format!("serialize handover report: {err}")),
                    }
                } else {
                    format_handover(&report)
                };
                if report.stayed.is_empty() {
                    ExecResult::Ok(Some(output))
                } else {
                    ExecResult::Exit { code: 1, message: None, output: Some(output) }
                }
            }
        },
        Command::Version { daemon, json } => {
            let client = crate::build_info::current();
            let daemon_status = if daemon {
                match service.ask_build_status() {
                    Ok(status) => Some(status),
                    Err(err) => return ExecResult::Err(err),
                }
            } else {
                None
            };
            let daemon_build = daemon_status.and_then(|status| status.build);
            let output = if json {
                let mut report = serde_json::json!({ "client": client });
                if daemon {
                    report["daemon"] = serde_json::json!(daemon_build);
                }
                report.to_string()
            } else if daemon {
                format!(
                    "client: {client}\ndaemon: {}",
                    daemon_build.map(|build| build.to_string()).unwrap_or_else(|| "unknown (daemon does not report build metadata)".into())
                )
            } else {
                client.to_string()
            };
            ExecResult::Ok(Some(output))
        }
        Command::Daemons { json } => {
            let daemons = service.discover_daemons();
            // One that was not asked is not known to be dead.
            if let Err(err) = deadline::remaining() {
                return ExecResult::Err(err.to_string());
            }
            if json {
                match serde_json::to_string(&daemons) {
                    Ok(output) => ExecResult::Ok(Some(output)),
                    Err(err) => ExecResult::Err(format!("serialize daemon list: {err}")),
                }
            } else if daemons.is_empty() {
                ExecResult::Ok(None)
            } else {
                ExecResult::Ok(Some(
                    daemons
                        .iter()
                        .map(|daemon| {
                            format!(
                                "{}\t{}\t{}\t{}\t{}",
                                daemon.name,
                                daemon.runtime_root.display(),
                                if daemon.alive { "alive" } else { "dead" },
                                daemon.drain_state,
                                daemon.build.as_ref().map(|b| b.to_string()).unwrap_or_else(|| "unknown build".into())
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                ))
            }
        }
        Command::Tag { id, mutations } => {
            let (add, remove) = match parse_tag_mutations(mutations) {
                Ok(value) => value,
                Err(err) => return ExecResult::Err(err),
            };
            match service.update_tags(&id, add, remove) {
                Ok(tags) if tags.is_empty() => ExecResult::Ok(None),
                Ok(tags) => ExecResult::Ok(Some(tags.join(" "))),
                Err(e) => ExecResult::Err(e),
            }
        }
        Command::Capture { id } => match service.capture(&id) {
            Ok(s) => ExecResult::Ok(Some(s)),
            Err(e) => ExecResult::Err(e),
        },
        Command::Transcript { id, since, since_marker, until, until_marker, until_next_marker, until_idle, raw } => {
            let start = match (since, since_marker) {
                (Some(o), None) => StartBound::Offset(o),
                (None, Some(name)) => StartBound::Marker(name),
                (None, None) => {
                    return ExecResult::Err("transcript requires --since or --since-marker".to_string());
                }
                _ => unreachable!("clap conflicts_with prevents this"),
            };

            let end = match (until, until_marker, until_next_marker, until_idle) {
                (Some(o), None, false, None) => EndBound::Offset(o),
                (None, Some(name), false, None) => EndBound::Marker(name),
                (None, None, true, None) => EndBound::NextMarker,
                (None, None, false, Some(d)) => EndBound::IdleGap(d),
                (None, None, false, None) => EndBound::EndOfRecording,
                _ => unreachable!("clap conflicts_with prevents this"),
            };

            let result = if raw { service.capture_slice_raw(&id, start, end) } else { service.capture_slice_text(&id, start, end) };
            match result {
                Ok((s, outcome)) => {
                    if let Some(reason) = &outcome.end_status {
                        let reason_str = match reason {
                            FallbackReason::NoMarkerAfterStart => "no marker after start".to_string(),
                            FallbackReason::NoIdleGap(d) => format!("no {} idle found", humantime::format_duration(*d)),
                        };
                        eprintln!("# bounded by EOF ({reason_str})");
                    }
                    ExecResult::Ok(Some(s))
                }
                Err(e) => ExecResult::Err(e),
            }
        }
        Command::Replay { path, session, since, since_marker, until, until_marker, until_next_marker, until_idle, speed, max_idle } => {
            let start = match (since, since_marker) {
                (Some(o), None) => crate::server::StartBound::Offset(o),
                (None, Some(name)) => crate::server::StartBound::Marker(name),
                (None, None) => crate::server::StartBound::Offset(0),
                _ => unreachable!("clap conflicts_with prevents this"),
            };

            let end = match (until, until_marker, until_next_marker, until_idle) {
                (Some(o), None, false, None) => crate::server::EndBound::Offset(o),
                (None, Some(name), false, None) => crate::server::EndBound::Marker(name),
                (None, None, true, None) => crate::server::EndBound::NextMarker,
                (None, None, false, Some(d)) => crate::server::EndBound::IdleGap(d),
                (None, None, false, None) => crate::server::EndBound::EndOfRecording,
                _ => unreachable!("clap conflicts_with prevents this"),
            };

            let (cast_path, start_offset, end_offset, end_status) = match (path, session) {
                (Some(p), None) => {
                    if !p.exists() {
                        return ExecResult::Err(format!("replay: no such file: {}", p.display()));
                    }
                    match crate::server::resolve_range_for_path(&p, start, end) {
                        Ok((so, eo, status)) => (p, so, eo, status),
                        Err(e) => return ExecResult::Err(e),
                    }
                }
                (None, Some(id)) => {
                    let cast_path = service.session_dir(&id).join(crate::recording::CAST_FILE_NAME);
                    if !cast_path.exists() {
                        return ExecResult::Err(format!("replay: no recording for session {id}"));
                    }
                    match service.resolve_slice_range(&id, start, end, &cast_path) {
                        Ok((so, eo, status)) => (cast_path, so, eo, status),
                        Err(e) => return ExecResult::Err(e),
                    }
                }
                _ => unreachable!("clap enforces exactly one of path or --session"),
            };

            if let Some(reason) = &end_status {
                let reason_str = match reason {
                    crate::server::FallbackReason::NoMarkerAfterStart => "no marker after start".to_string(),
                    crate::server::FallbackReason::NoIdleGap(d) => {
                        format!("no {} idle found", humantime::format_duration(*d))
                    }
                };
                eprintln!("# bounded by EOF ({reason_str})");
            }

            let opts = crate::replay::ReplayOptions { speed, max_idle };
            let mut stdout = std::io::stdout().lock();
            match crate::replay::run_replay(&cast_path, start_offset, end_offset, &opts, &mut stdout, std::thread::sleep) {
                Ok(()) => ExecResult::Ok(None),
                Err(e) => ExecResult::Err(e),
            }
        }
        Command::Recognizer { command: RecognizerCommand::Set { id, recognizer } } => match service.set_recognizer(&id, &recognizer) {
            Ok(tags) => ExecResult::Ok(Some(tags.join("\n"))),
            Err(e) => ExecResult::Err(e),
        },
        Command::Detach { id } => match service.detach(&id) {
            Ok(()) => ExecResult::Ok(None),
            Err(e) => ExecResult::Err(e),
        },
        Command::Kill { id, purge } => match service.kill_with_purge(&id, purge) {
            Ok(()) => ExecResult::Ok(None),
            Err(e) => ExecResult::Err(e),
        },
        Command::SendKeys { id, literal, hex, repeat, keys, mark_before } => {
            let bytes = match encode_send_keys(&keys, literal, hex, repeat) {
                Ok(v) => v,
                Err(e) => return ExecResult::Err(e),
            };
            if let Some(marker_name) = mark_before {
                match service.send_keys_with_mark(&id, &bytes, &marker_name) {
                    Ok(offset) => ExecResult::Ok(Some(offset.to_string())),
                    Err(e) => ExecResult::Err(e),
                }
            } else {
                match service.send_keys(&id, &bytes) {
                    Ok(()) => ExecResult::Ok(None),
                    Err(e) => ExecResult::Err(e),
                }
            }
        }
        Command::Inspect { id, json, explain, screen, select, text_only, producer } => {
            if screen {
                return match service.screen_query(&id, select.as_deref(), &producer, text_only) {
                    Ok(value) if text_only => ExecResult::Ok(Some(value["text"].as_str().unwrap_or("").to_string())),
                    Ok(value) => ExecResult::Ok(Some(serde_json::to_string_pretty(&value).expect("JSON value"))),
                    Err(err) => ExecResult::Err(err),
                };
            }
            let result = match service.inspect(&id) {
                Ok(v) => v,
                Err(e) => return ExecResult::Err(e),
            };
            if json {
                match serde_json::to_string_pretty(&result) {
                    Ok(s) => ExecResult::Ok(Some(s)),
                    Err(err) => ExecResult::Err(format!("serialize inspect result: {err}")),
                }
            } else {
                let mut output = format_inspect_human(&result);
                if let Some(recognizer) = &result.recognizer {
                    output
                        .push_str(&format!("\nrecognizer={} revision={} error={:?}", recognizer.id, recognizer.revision, recognizer.error));
                    if explain {
                        output.push_str(&format!("\n{:#?}", recognizer.observation.explanations));
                    }
                }
                ExecResult::Ok(Some(output))
            }
        }
        Command::Signal { id, signal, target } => {
            let sig = match parse_signal_name(&signal) {
                Ok(v) => v,
                Err(e) => return ExecResult::Err(e),
            };
            let tgt = match parse_signal_target(&target) {
                Ok(v) => v,
                Err(e) => return ExecResult::Err(e),
            };
            match service.signal(&id, sig, tgt) {
                Ok(()) => ExecResult::Ok(None),
                Err(e) => ExecResult::Err(e),
            }
        }
        Command::Record { id } => match service.record(&id, true) {
            Ok(()) => ExecResult::Ok(None),
            Err(e) => ExecResult::Err(e),
        },
        Command::Recording { command } => {
            let output = match command {
                RecordingCommand::Status { id, json } => service.inspect(&id).and_then(|result| {
                    if json {
                        // An older daemon leaves the state out.
                        let state = Some(result.recording.state());
                        let recording = cleat_protocol::protocol::RecordingInspect { state, ..result.recording };
                        serde_json::to_string_pretty(&recording).map(Some).map_err(|err| format!("serialize recording status: {err}"))
                    } else {
                        Ok(Some(format_recording_status(&result.recording)))
                    }
                }),
                RecordingCommand::Pause { id } => service.record(&id, false).map(|()| None),
                RecordingCommand::Resume { id } => service.record(&id, true).map(|()| None),
                RecordingCommand::Discard { id, restart } => {
                    service.discard_recording(&id, restart).map(|bytes| Some(format!("discarded {bytes} bytes")))
                }
            };
            match output {
                Ok(output) => ExecResult::Ok(output),
                Err(e) => ExecResult::Err(e),
            }
        }
        Command::Mark { id, name } => {
            let offset = match name {
                Some(ref n) => service.named_mark(&id, n),
                None => service.mark(&id),
            };
            match offset {
                Ok(v) => ExecResult::Ok(Some(v.to_string())),
                Err(e) => ExecResult::Err(e),
            }
        }
        Command::Send { id, text, no_enter, submit, paste, controller_idle, selector, mark_before, ack, key } => {
            if key.is_none() && !ack && !submit && !paste && controller_idle.is_none() && selector.is_none() {
                let mut bytes = text.into_bytes();
                if !no_enter {
                    bytes.push(b'\r');
                }
                return match mark_before {
                    Some(name) => match service.send_keys_with_mark(&id, &bytes, &name) {
                        Ok(offset) => ExecResult::Ok(Some(offset.to_string())),
                        Err(error) => ExecResult::Err(error),
                    },
                    None => match service.send_keys(&id, &bytes) {
                        Ok(()) => ExecResult::Ok(None),
                        Err(error) => ExecResult::Err(error),
                    },
                };
            }
            let controller_idle_ms = match controller_idle.map(controller_idle_millis) {
                Some(Err(error)) => return ExecResult::Err(error),
                Some(Ok(ms)) => Some(ms),
                None => None,
            };
            let guarded = selector.is_some();
            match service.send_transaction(
                &id,
                &http_uds::InputRequest::Send {
                    text,
                    submit,
                    no_enter: no_enter || paste,
                    paste,
                    controller_idle_ms,
                    selector,
                    marker_name: mark_before,
                    acknowledge: ack,
                    key,
                },
            ) {
                Ok(outcome) => match outcome.already_submitted_at {
                    Some(at) => ExecResult::Ok(Some(format!("already {at}"))),
                    None => ExecResult::Ok(outcome.marker_offset.map(|offset| offset.to_string())),
                },
                Err(error) if guarded => {
                    ExecResult::Exit { code: if error.status == 409 { 1 } else { 2 }, message: Some(error.to_string()), output: None }
                }
                Err(error) => ExecResult::Err(error.to_string()),
            }
        }
        Command::ClearComposer { id, draft, controller_idle, mark_before, set_aside } => {
            composer_transaction(service, &id, controller_idle, |controller_idle_ms| match set_aside {
                true => http_uds::InputRequest::SetDraftAside { draft, controller_idle_ms, marker_name: mark_before },
                false => http_uds::InputRequest::GuardedClear { draft, controller_idle_ms, marker_name: mark_before },
            })
        }
        Command::RestoreComposer { id, controller_idle } => composer_transaction(service, &id, controller_idle, |controller_idle_ms| {
            http_uds::InputRequest::RestoreDrafts { controller_idle_ms }
        }),
        Command::Interrupt { id } => match service.send_keys(&id, &[0x03]) {
            Ok(()) => ExecResult::Ok(None),
            Err(e) => ExecResult::Err(e),
        },
        Command::Escape { id } => match service.send_keys(&id, &[0x1b]) {
            Ok(()) => ExecResult::Ok(None),
            Err(e) => ExecResult::Err(e),
        },
        Command::Wait { id, idle_time, text, select, screen_stable, state, timeout, json } => {
            execute_wait(service, id, WaitOptions { idle_time, text, select, screen_stable, states: state, timeout, json })
        }
        Command::Expect { id, text, since, since_marker, timeout, json } => {
            execute_expect(service, id, text, since, since_marker, timeout, json)
        }
        #[cfg(unix)]
        Command::Transfer { id, to, to_runtime_root, timeout, json } => {
            let root = to_runtime_root.unwrap_or_else(|| service.layout_root().to_path_buf());
            let target = match crate::server::SessionService::new(crate::runtime::RuntimeLayout::new(root)).with_daemon(to) {
                Ok(target) => target,
                Err(err) => return ExecResult::Err(err),
            };
            match service.transfer(&id, &target, timeout) {
                Ok(result) if json => match serde_json::to_string_pretty(&result) {
                    Ok(json) => ExecResult::Ok(Some(json)),
                    Err(err) => ExecResult::Err(format!("serialize transfer result: {err}")),
                },
                Ok(result) => {
                    let mut message =
                        format!("transferred {} to {} (hosting epoch {})", result.session_id, result.address, result.hosting_epoch);
                    if let Some(warning) = &result.warning {
                        message.push_str(&format!("\nwarning: {warning}"));
                    }
                    if !result.dropped_clients.is_empty() {
                        message.push_str(&format!("\ndetached viewers: {}", result.dropped_clients.join(", ")));
                    }
                    ExecResult::Ok(Some(message))
                }
                Err(err) => ExecResult::Err(err),
            }
        }
        #[cfg(not(unix))]
        Command::Transfer { .. } => ExecResult::Err("session transfer is only supported on Unix".to_string()),
        Command::Serve { replace } => match service.serve(replace) {
            Ok(()) => ExecResult::Ok(None),
            Err(e) => ExecResult::Err(e),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonTarget {
    AutoStart(String),
    Running(DaemonInstance),
}

impl DaemonTarget {
    pub fn name(&self) -> &str {
        match self {
            Self::AutoStart(name) => name,
            Self::Running(daemon) => daemon.name(),
        }
    }
}

pub fn resolve_daemon_target(
    explicit: Option<&str>,
    source: Option<&str>,
    ambient: Option<std::ffi::OsString>,
    service: &SessionService,
) -> Result<DaemonTarget, String> {
    if let Some(explicit) = explicit {
        crate::runtime::validate_daemon_name(explicit)?;
        return Ok(DaemonTarget::AutoStart(explicit.to_string()));
    }

    if let Some(source) = source {
        return service.daemon_owning_session(source).map(DaemonTarget::Running);
    }

    let daemon_name = match ambient {
        Some(ambient) => Some(ambient.into_string().map_err(|_| format!("{AMBIENT_DAEMON_ENV} must be valid UTF-8"))?),
        None => None,
    };
    let daemon_name = crate::runtime::ambient_daemon_name(daemon_name);
    validate_runtime_name(&daemon_name)?;
    Ok(DaemonTarget::AutoStart(daemon_name))
}

struct WaitOptions {
    select: Option<String>,
    idle_time: Option<std::time::Duration>,
    text: Option<String>,
    screen_stable: Option<std::time::Duration>,
    states: Vec<ProgramState>,
    timeout: f64,
    json: bool,
}

fn composer_transaction(
    service: &SessionService,
    id: &str,
    controller_idle: Duration,
    request: impl FnOnce(u64) -> http_uds::InputRequest,
) -> ExecResult {
    let controller_idle_ms = match controller_idle_millis(controller_idle) {
        Ok(ms) => ms,
        Err(error) => return ExecResult::Err(error),
    };
    match service.send_transaction(id, &request(controller_idle_ms)) {
        Ok(outcome) => ExecResult::Ok(outcome.marker_offset.map(|offset| offset.to_string())),
        Err(error) => ExecResult::Exit { code: if error.status == 409 { 1 } else { 2 }, message: Some(error.to_string()), output: None },
    }
}

/// Durations round up to whole milliseconds so a guard is never shorter than requested.
fn controller_idle_millis(duration: Duration) -> Result<u64, String> {
    u64::try_from(duration.as_millis() + u128::from(!duration.subsec_nanos().is_multiple_of(1_000_000)))
        .map_err(|_| "controller idle duration is too large".to_string())
}

fn execute_wait(service: &SessionService, id: String, options: WaitOptions) -> ExecResult {
    let WaitOptions { idle_time, text, select, screen_stable, states, timeout, json } = options;
    if select.is_none() && idle_time.is_none() && text.is_none() && screen_stable.is_none() && states.is_empty() {
        return ExecResult::Exit {
            code: 2,
            message: Some("wait requires at least one of --idle-time, --text, --screen-stable, --select, or --state".to_string()),
            output: None,
        };
    }

    if !timeout.is_finite() || !(0.0..=86_400.0).contains(&timeout) {
        return ExecResult::Exit { code: 2, message: Some(format!("invalid timeout: {timeout} (max 86400)")), output: None };
    }

    let mut conditions = Vec::new();
    if !states.is_empty() {
        conditions.push(WaitCondition::ProgramState { states });
    }
    if let Some(dur) = idle_time {
        let secs = dur.as_secs_f64();
        if !(0.0..=86_400.0).contains(&secs) {
            return ExecResult::Exit { code: 2, message: Some(format!("invalid idle-time: {secs} (max 86400)")), output: None };
        }
        conditions.push(WaitCondition::OutputIdle { quiet_ms: (secs * 1000.0) as u64 });
    }
    if let Some(pattern) = text {
        conditions.push(WaitCondition::TextMatch { text: pattern });
    }
    if let Some(dur) = screen_stable {
        let secs = dur.as_secs_f64();
        if !(0.0..=86_400.0).contains(&secs) {
            return ExecResult::Exit { code: 2, message: Some(format!("invalid screen-stable: {secs} (max 86400)")), output: None };
        }
        conditions.push(WaitCondition::ScreenStable { stable_ms: (secs * 1000.0) as u64 });
    }
    if let Some(select) = select {
        conditions.push(WaitCondition::Select { select });
    }
    let timeout_ms = (timeout * 1000.0) as u64;

    let (status, elapsed_ms, condition) = match service.wait_with_condition(&id, conditions, timeout_ms) {
        Ok(v) => v,
        Err(e) => {
            return ExecResult::Exit { code: 2, message: Some(e), output: None };
        }
    };

    match status {
        WaitStatus::Ready => {
            if json {
                ExecResult::Ok(Some(serde_json::json!({"status":"ready","elapsed_ms":elapsed_ms,"condition":condition}).to_string()))
            } else {
                ExecResult::Ok(None)
            }
        }
        WaitStatus::Timeout => {
            if json {
                ExecResult::Exit { code: 1, message: None, output: Some(format!(r#"{{"status":"timeout","elapsed_ms":{elapsed_ms}}}"#)) }
            } else {
                ExecResult::Exit { code: 1, message: Some("wait timed out".to_string()), output: None }
            }
        }
        WaitStatus::SessionGone => {
            if json {
                ExecResult::Exit {
                    code: 2,
                    message: None,
                    output: Some(format!(r#"{{"status":"session_gone","elapsed_ms":{elapsed_ms}}}"#)),
                }
            } else {
                ExecResult::Exit { code: 2, message: Some("session exited while waiting".to_string()), output: None }
            }
        }
    }
}

fn execute_expect(
    service: &SessionService,
    id: String,
    text: String,
    since: Option<u64>,
    since_marker: Option<String>,
    timeout: f64,
    json: bool,
) -> ExecResult {
    let offset = match (since, &since_marker) {
        (Some(o), _) => o,
        (_, Some(name)) => match service.resolve_marker(&id, name) {
            Ok(o) => o,
            Err(e) => return ExecResult::Exit { code: 2, message: Some(e), output: None },
        },
        _ => {
            return ExecResult::Exit { code: 2, message: Some("expect requires --since or --since-marker".to_string()), output: None };
        }
    };

    if !timeout.is_finite() || !(0.0..=86_400.0).contains(&timeout) {
        return ExecResult::Exit { code: 2, message: Some(format!("invalid timeout: {timeout} (max 86400)")), output: None };
    }
    let timeout_ms = (timeout * 1000.0) as u64;

    let (status, elapsed_ms) = match service.expect(&id, &text, offset, timeout_ms) {
        Ok(v) => v,
        Err(e) => return ExecResult::Exit { code: 2, message: Some(e), output: None },
    };

    match status {
        WaitStatus::Ready => {
            if json {
                ExecResult::Ok(Some(format!(r#"{{"status":"ready","elapsed_ms":{elapsed_ms}}}"#)))
            } else {
                ExecResult::Ok(None)
            }
        }
        WaitStatus::Timeout => {
            if json {
                ExecResult::Exit { code: 1, message: None, output: Some(format!(r#"{{"status":"timeout","elapsed_ms":{elapsed_ms}}}"#)) }
            } else {
                ExecResult::Exit { code: 1, message: Some("expect timed out".to_string()), output: None }
            }
        }
        WaitStatus::SessionGone => {
            if json {
                ExecResult::Exit {
                    code: 2,
                    message: None,
                    output: Some(format!(r#"{{"status":"session_gone","elapsed_ms":{elapsed_ms}}}"#)),
                }
            } else {
                ExecResult::Exit { code: 2, message: Some("session exited while waiting".to_string()), output: None }
            }
        }
    }
}

fn format_session_human(session: &cleat_protocol::protocol::SessionInfo) -> String {
    if let Some(ref err) = session.error {
        return format!("{}\t<inspect failed: {}>", session.id, err);
    }
    let mut fields =
        vec![session.id.clone(), format_session_status(&session.status).to_string(), crate::vt::vt_engine_label(session.vt_engine)];
    if let Some(cwd) = &session.cwd {
        fields.push(cwd.display().to_string());
    } else if let Some(cmd) = &session.cmd {
        fields.push(cmd.clone());
    } else if let Some(argv) = &session.argv {
        fields.push(argv.join(" "));
    }
    if !session.tags.is_empty() {
        fields.push(format!("tags={}", session.tags.join(",")));
    }
    if let Some(controller) = &session.controller {
        fields.push(format!("controller={} ({})", controller.name, controller.kind.as_str()));
    }
    // A degraded ConPTY is never silent, even in the compact listing.
    if let Some(conpty) = session.conpty.as_ref().filter(|conpty| !conpty.graphics_passthrough) {
        fields.push(format!("conpty={} (graphics degraded)", conpty.kind.as_str()));
    }
    fields.join("\t")
}

fn format_session_status(status: &cleat_protocol::protocol::SessionStatus) -> &'static str {
    match status {
        cleat_protocol::protocol::SessionStatus::Attached => "attached",
        cleat_protocol::protocol::SessionStatus::Detached => "detached",
    }
}

fn normalize_cli_tags(mut tags: Vec<String>) -> Result<Vec<String>, String> {
    if let Some(tag) = tags.iter().find(|tag| tag.is_empty()) {
        return Err(format!("tag must not be empty: {tag:?}"));
    }
    crate::runtime::normalize_tags(&mut tags);
    Ok(tags)
}

fn parse_tag_mutations(mutations: Vec<String>) -> Result<(Vec<String>, Vec<String>), String> {
    let mut add = Vec::new();
    let mut remove = Vec::new();
    for mutation in mutations {
        let (is_add, tag) = if let Some(tag) = mutation.strip_prefix('+') {
            (true, tag)
        } else if let Some(tag) = mutation.strip_prefix('-') {
            (false, tag)
        } else {
            return Err(format!("tag mutation must start with + or -: {mutation}"));
        };
        if tag.is_empty() {
            return Err("tag mutation must include a tag after + or -".to_string());
        }
        if is_add {
            remove.retain(|existing| existing != tag);
            if !add.iter().any(|existing| existing == tag) {
                add.push(tag.to_string());
            }
        } else {
            add.retain(|existing| existing != tag);
            if !remove.iter().any(|existing| existing == tag) {
                remove.push(tag.to_string());
            }
        }
    }
    crate::runtime::normalize_tags(&mut add);
    crate::runtime::normalize_tags(&mut remove);
    Ok((add, remove))
}

fn run_list_watch_command(service: &SessionService, selectors: &[String], json: bool) -> Result<(), String> {
    use std::io::Write;

    let (mut client, snapshot) = service.connect_directory(selectors)?;
    deadline::lift();
    let mut stdout = std::io::stdout().lock();
    if json {
        writeln!(
            stdout,
            "{}",
            serde_json::to_string(&serde_json::json!({"kind": "snapshot", "sessions": snapshot.sessions}))
                .map_err(|err| format!("serialize directory snapshot: {err}"))?
        )
        .map_err(|err| format!("write directory snapshot: {err}"))?;
    } else {
        writeln!(stdout, "{}", format_directory_snapshot(&snapshot)).map_err(|err| format!("write directory snapshot: {err}"))?;
    }
    stdout.flush().map_err(|err| format!("flush directory snapshot: {err}"))?;

    loop {
        let delta = client.read_directory_delta().map_err(|err| format!("read directory delta: {err}"))?;
        if json {
            writeln!(
                stdout,
                "{}",
                serde_json::to_string(&serde_json::json!({"kind": "delta", "delta": delta}))
                    .map_err(|err| format!("serialize directory delta: {err}"))?
            )
            .map_err(|err| format!("write directory delta: {err}"))?;
        } else {
            writeln!(stdout, "{}", format_directory_delta(&delta)).map_err(|err| format!("write directory delta: {err}"))?;
        }
        stdout.flush().map_err(|err| format!("flush directory delta: {err}"))?;
    }
}

fn format_directory_snapshot(snapshot: &cleat_protocol::packet::DirectorySnapshot) -> String {
    if snapshot.sessions.is_empty() {
        "snapshot\tempty".to_string()
    } else {
        snapshot.sessions.iter().map(|entry| format!("snapshot\t{}", format_directory_entry(entry))).collect::<Vec<_>>().join("\n")
    }
}

fn format_directory_delta(delta: &cleat_protocol::packet::DirectoryDelta) -> String {
    let mut lines = Vec::new();
    lines.extend(delta.upserted.iter().map(|entry| format!("upsert\t{}", format_directory_entry(entry))));
    lines.extend(delta.removed_session_ids.iter().map(|id| format!("remove\t{id}")));
    if lines.is_empty() {
        "delta\tempty".to_string()
    } else {
        lines.join("\n")
    }
}

fn format_directory_entry(entry: &cleat_protocol::packet::DirectoryEntry) -> String {
    let mut fields = vec![
        entry.session_id.clone(),
        entry.state.clone(),
        format!("{}x{}", entry.cols, entry.rows),
        format!("controllers={}", entry.controller_count),
        format!("watchers={}", entry.watcher_count),
        format!("recreatable={}", if entry.recreatable { "yes" } else { "no" }),
    ];
    if let Some(controller) = &entry.controller {
        fields.push(format!("controller={} ({})", controller.name, controller.kind.as_str()));
    }
    if !entry.tags.is_empty() {
        fields.push(format!("tags={}", entry.tags.join(",")));
    }
    fields.join("\t")
}

fn run_packets_command(service: &SessionService, id: &str, count: usize) -> Result<Vec<String>, String> {
    let (client, directory) = service.connect_packets(id)?;
    render_packet_summaries(client, directory, id, count)
}

fn render_packet_summaries(
    client: cleat_protocol::packet::PacketClient<crate::platform::ipc::SessionStream>,
    directory: cleat_protocol::packet::DirectorySnapshot,
    id: &str,
    count: usize,
) -> Result<Vec<String>, String> {
    if !directory.sessions.iter().any(|entry| entry.session_id == id) {
        return Err(format!("session {id} was not present in packet directory"));
    }
    let mut client = client.map_stream(deadline::Bounded);
    const DEBUG_CHANNEL: u32 = 1;
    // read-only probe: never steals input/resize authority from a real client
    client
        .open_channel(DEBUG_CHANNEL, id, cleat_protocol::packet::ChannelRole::Watcher)
        .map_err(|err| format!("open packet channel: {err}"))?;

    let mut lines = Vec::with_capacity(count);
    let mut previous_modes = None;
    for _ in 0..count {
        let packet = client.read_render(DEBUG_CHANNEL).map_err(|err| format!("read packet render: {err}"))?;
        // The first says that it is connected; the next come when the screen changes.
        deadline::lift();
        let update = packet.update;
        lines.push(format_packet_summary(&update, previous_modes));
        previous_modes = Some(update.terminal_modes);
        client.ack(DEBUG_CHANNEL, update.render_generation).map_err(|err| format!("ack packet render: {err}"))?;
    }
    Ok(lines)
}

fn format_packet_summary(
    update: &cleat_protocol::provider::TerminalRenderUpdate,
    previous_modes: Option<cleat_protocol::vt::TerminalModeState>,
) -> String {
    let full_replace_ops =
        update.ops.iter().filter(|op| op.kind == cleat_protocol::provider::TerminalRenderUpdateOpKind::FullVisibleReplace).count();
    let row_replace_ops =
        update.ops.iter().filter(|op| op.kind == cleat_protocol::provider::TerminalRenderUpdateOpKind::RowReplace).count();
    let scroll_copy_ops =
        update.ops.iter().filter(|op| op.kind == cleat_protocol::provider::TerminalRenderUpdateOpKind::ScrollCopy).count();
    let changed_rows: u16 = update.ops.iter().map(|op| op.row_count).sum();
    format!(
        "gen={} ops={} full={} rows={} scroll={} changed_rows={} mode_changes={} images={}/{}",
        update.render_generation,
        update.ops.len(),
        full_replace_ops,
        row_replace_ops,
        scroll_copy_ops,
        changed_rows,
        format_mode_changes(previous_modes, update.terminal_modes),
        update.image_resources.len(),
        update.image_placements.len()
    )
}

fn format_mode_changes(previous: Option<cleat_protocol::vt::TerminalModeState>, current: cleat_protocol::vt::TerminalModeState) -> String {
    let Some(previous) = previous else {
        return "initial".to_string();
    };
    let mut changes = Vec::new();
    if previous.active_alternate_screen != current.active_alternate_screen {
        changes.push(format!("alt_screen={}", current.active_alternate_screen));
    }
    if previous.application_cursor_keys != current.application_cursor_keys {
        changes.push(format!("app_cursor={}", current.application_cursor_keys));
    }
    if previous.alternate_scroll != current.alternate_scroll {
        changes.push(format!("alt_scroll={}", current.alternate_scroll));
    }
    if previous.mouse_tracking != current.mouse_tracking {
        changes.push(format!("mouse_tracking={}", current.mouse_tracking));
    }
    if previous.mouse_tracking_mode != current.mouse_tracking_mode {
        changes.push(format!("mouse_mode={:?}", current.mouse_tracking_mode));
    }
    if previous.mouse_report_format != current.mouse_report_format {
        changes.push(format!("mouse_format={:?}", current.mouse_report_format));
    }
    if previous.mouse_sgr != current.mouse_sgr {
        changes.push(format!("mouse_sgr={}", current.mouse_sgr));
    }
    if previous.mouse_sgr_pixels != current.mouse_sgr_pixels {
        changes.push(format!("mouse_sgr_pixels={}", current.mouse_sgr_pixels));
    }
    if changes.is_empty() {
        "none".to_string()
    } else {
        changes.join(",")
    }
}

fn format_inspect_human(result: &cleat_protocol::protocol::InspectResult) -> String {
    use comfy_table::{presets::NOTHING, Table};

    let mut table = Table::new();
    table.load_preset(NOTHING);

    table.add_row(vec!["session", &result.session.id]);
    table.add_row(vec!["hosting_epoch", &result.hosting_epoch.to_string()]);
    table.add_row(vec!["state", &result.session.state]);
    table.add_row(vec!["vt_engine", &format!("{} ({})", result.session.vt_engine, result.session.vt_engine_status)]);
    table.add_row(vec!["functional_vt", if result.session.functional_vt_available { "yes" } else { "no" }]);
    if let Some(conpty) = &result.session.conpty {
        table.add_row(vec!["conpty", &conpty.summary()]);
    }
    if !result.session.tags.is_empty() {
        table.add_row(vec!["tags", &result.session.tags.join(", ")]);
    }
    table.add_row(vec!["terminal", &format!("{}x{}", result.terminal.cols, result.terminal.rows)]);
    table.add_row(vec!["leader_pid", &result.process.leader_pid.to_string()]);
    if let Some(fg) = result.process.foreground_pgid {
        table.add_row(vec!["fg_pgid", &fg.to_string()]);
    }
    if let Some(ref cwd) = result.process.leader_cwd {
        table.add_row(vec!["leader_cwd", &cwd.display().to_string()]);
    }
    if let Some(ref cwd) = result.process.foreground_cwd {
        table.add_row(vec!["fg_cwd", &cwd.display().to_string()]);
    }
    if !result.attachments.is_empty() {
        let attachments = result
            .attachments
            .iter()
            .map(|attachment| {
                let denial = attachment.denial_reason.map(|reason| format!(", denied: held_by={}", reason.held_by.as_str()));
                format!(
                    "{}: {} ({}){}",
                    attachment.role,
                    attachment.identity.name,
                    attachment.identity.kind.as_str(),
                    denial.unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        table.add_row(vec!["attachments", &attachments]);
    }
    table.add_row(vec!["recording", result.recording.state().as_str()]);
    if !result.recording.markers.is_empty() {
        table.add_row(vec!["markers", &format_markers(&result.recording)]);
    }

    table.to_string()
}

fn format_markers(recording: &cleat_protocol::protocol::RecordingInspect) -> String {
    recording.markers.iter().map(|(name, offset)| format!("{name}={offset}")).collect::<Vec<_>>().join(", ")
}

fn format_recording_status(recording: &cleat_protocol::protocol::RecordingInspect) -> String {
    let mut lines = vec![format!("state={}", recording.state().as_str()), format!("bytes={}", recording.bytes_written)];
    if recording.starts_at > 0 {
        lines.push(format!("starts_at={} (earlier history was discarded)", recording.starts_at));
    }
    if !recording.markers.is_empty() {
        lines.push(format!("markers: {}", format_markers(recording)));
    }
    lines.join("\n")
}

fn parse_signal_name(name: &str) -> Result<i32, String> {
    let normalized = name.to_uppercase();
    let normalized = normalized.trim_start_matches("SIG");
    crate::platform::signals::signal_number(normalized)
}

fn parse_signal_target(target: &str) -> Result<crate::protocol::SignalTarget, String> {
    match target {
        "foreground" => Ok(crate::protocol::SignalTarget::Foreground),
        "leader" => Ok(crate::protocol::SignalTarget::Leader),
        "tree" => Ok(crate::protocol::SignalTarget::Tree),
        other => Err(format!("unknown signal target: {other}")),
    }
}

fn parse_environment(value: &str) -> Result<(String, String), String> {
    let (name, value) = value.split_once('=').ok_or_else(|| "environment must use NAME=VALUE".to_string())?;
    let environment = (name.to_string(), value.to_string());
    crate::runtime::validate_environment(std::slice::from_ref(&environment))?;
    Ok(environment)
}

fn parse_attachment_kind(value: &str) -> Result<AttachmentKind, String> {
    match value {
        "principal" => Ok(AttachmentKind::Principal),
        "supervisor" => Ok(AttachmentKind::Supervisor),
        "tool" => Ok(AttachmentKind::Tool),
        other => Err(format!("unknown attachment kind {other:?}; expected principal, supervisor, or tool")),
    }
}

fn parse_terminal_size(value: &str) -> Result<TerminalSize, String> {
    let (cols, rows) =
        value.split_once('x').or_else(|| value.split_once('X')).ok_or_else(|| "size must be formatted as COLSxROWS".to_string())?;
    let cols = cols.parse::<u16>().map_err(|_| "columns must be a positive integer up to 65535".to_string())?;
    let rows = rows.parse::<u16>().map_err(|_| "rows must be a positive integer up to 65535".to_string())?;
    if cols == 0 || rows == 0 {
        return Err("size dimensions must be greater than zero".to_string());
    }
    Ok(TerminalSize { cols, rows })
}

fn parse_session_name(value: &str) -> Result<String, String> {
    crate::session_name::validate_session_name(value)?;
    Ok(value.to_string())
}

fn parse_positive_usize(value: &str) -> Result<usize, String> {
    let count = value.parse::<usize>().map_err(|err| err.to_string())?;
    if count == 0 {
        Err("count must be at least 1".to_string())
    } else {
        Ok(count)
    }
}

fn parse_repeat(value: &str) -> Result<usize, String> {
    let repeat = value.parse::<usize>().map_err(|err| err.to_string())?;
    if repeat == 0 {
        Err("repeat count must be at least 1".to_string())
    } else {
        Ok(repeat)
    }
}

fn vt_engine_parser() -> impl TypedValueParser<Value = VtEngineKind> {
    named_values([VtEngineKind::Passthrough, VtEngineKind::Ghostty], VtEngineKind::as_str)
}

fn program_state_parser() -> impl TypedValueParser<Value = ProgramState> {
    named_values(
        [ProgramState::Idle, ProgramState::Working, ProgramState::Done, ProgramState::Blocked, ProgramState::Error],
        ProgramState::as_str,
    )
}

fn named_values<T: Copy + Send + Sync + 'static, const N: usize>(
    values: [T; N],
    name: fn(T) -> &'static str,
) -> impl TypedValueParser<Value = T> {
    PossibleValuesParser::new(values.map(name))
        .map(move |given| values.into_iter().find(|value| name(*value) == given).expect("clap accepts only the listed names"))
}

fn parse_daemon_name(value: &str) -> Result<String, String> {
    crate::runtime::validate_daemon_name(value)?;
    Ok(value.to_string())
}

#[cfg(test)]
mod nesting_tests {
    use super::check_foreground_nesting;
    use crate::runtime::RuntimeLayout;

    #[test]
    fn self_attachment_uses_the_complete_session_address() {
        let root = std::env::temp_dir().join("cleat-nesting-test");
        let source = RuntimeLayout::new(root.clone()).with_daemon("work".into()).unwrap().session_coordinates("alpha").unwrap();
        let check = |root: &std::path::Path, daemon, id| check_foreground_nesting(root, daemon, id, Some(&source));
        assert!(check(&root, "work", Some("alpha")).unwrap_err().contains("output loop"));
        assert!(check(&root, "work", Some("beta")).is_ok());
        assert!(check(&root, "other", Some("alpha")).is_ok());
        assert!(check(&root.join("other"), "work", Some("alpha")).is_ok());
        assert!(check(&root, "work", None).is_ok());
        assert!(check_foreground_nesting(&root, "work", Some("alpha"), None).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn runtime_root_alias_does_not_bypass_self_attachment_check() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let alias = temp.path().join("alias");
        std::fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let source = RuntimeLayout::new(root).session_coordinates("alpha").unwrap();
        assert!(check_foreground_nesting(&alias, "default", Some("alpha"), Some(&source)).is_err());
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    // On platforms without Unix sockets both verbs must reject the endpoint
    // before constructing local state or attempting another transport.
    #[cfg(not(unix))]
    #[test]
    fn socket_commands_report_unsupported_platform() {
        for verb in ["attach", "packets"] {
            let cli = Cli::try_parse_from(["cleat", verb, "--socket", "unused.sock", "session"]).unwrap();
            let result = execute_with_service(cli, || panic!("unsupported endpoint requested local state"));
            assert!(matches!(result, ExecResult::Err(error) if error.contains("unsupported on this platform")));
        }
    }

    // Glue: every entry point uses this route. A socket command must never
    // invoke the factory that discovers or constructs the local service.
    #[test]
    fn socket_route_never_constructs_local_service() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("absent.sock");
        let cli = Cli::try_parse_from(["cleat", "packets", "--socket", socket.to_str().unwrap(), "session"]).unwrap();
        let result = execute_with_service(cli, || panic!("socket mode requested a local service"));
        assert!(matches!(result, ExecResult::Err(_)));
    }
}
