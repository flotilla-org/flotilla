use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use clap::{CommandFactory, FromArgMatches, Parser};
use color_eyre::Result;
use flotilla_client::{
    endpoint::{client_socket_path, daemon_endpoint_from, socket_path_from, DaemonEndpoint},
    fleets::{self, environment_names_a_daemon},
};
use flotilla_paths::path_policy::{daemon_socket_path, PathPolicy};
use rigging_process::{EnvVars, ProcessEnvVars};

use crate::frontend::table::asks_for_help;

/// Flotilla: development workspaces, fleet operations and vessel tools
#[derive(Parser)]
#[command(name = "flotilla", version)]
pub struct Cli {
    /// Git repo roots (repeatable; auto-detected from cwd if omitted)
    #[arg(long)]
    pub repo_root: Vec<PathBuf>,

    /// Daemon identity root (config and state use ROOT/config and ROOT/state)
    #[arg(long, conflicts_with_all = ["config_dir", "state_dir"])]
    pub root: Option<PathBuf>,

    /// Config directory (goes with --state-dir: together they name one daemon)
    #[arg(long, conflicts_with = "root")]
    pub config_dir: Option<PathBuf>,

    /// State directory (goes with --config-dir: together they name one daemon)
    #[arg(long, conflicts_with = "root")]
    pub state_dir: Option<PathBuf>,

    /// Socket path (default: ${config_dir}/run/flotilla.sock)
    #[arg(long)]
    pub socket: Option<PathBuf>,

    /// Use a fleet's daemon: a home's front door through this machine's Tender,
    /// tender/<fingerprint>:flotilla/http/<fleet>/<home>, or a daemon on another
    /// host, ssh://[user@]host[:port][/path/to/flotilla] (default: $FLOTILLA_DAEMON).
    /// Hooks and daemon lifecycle commands still act on this host.
    #[arg(long, conflicts_with = "socket")]
    pub daemon: Option<String>,

    /// Act on this fleet, one of those `flotilla fleet list` shows (default: the one `flotilla fleet
    /// use` set, else the only one)
    #[arg(long, global = true, value_name = "NAME")]
    pub fleet: Option<String>,

    /// The daemon [`Cli::find_fleet`] found.
    #[arg(skip)]
    pub found: Option<DaemonEndpoint>,

    /// Theme name (catppuccin-mocha, classic)
    #[arg(long)]
    pub theme: Option<String>,

    /// Output as JSON instead of human-readable text
    #[arg(long, global = true)]
    pub json: bool,

    /// Repository context (project member alias or forge slug; inferred inside an observed checkout)
    #[arg(long)]
    pub repo: Option<String>,

    #[command(subcommand)]
    pub command: Option<SubCommand>,
}

// Variants with arguments take an `Args` struct rather than inline fields, so
// clap builds each variant's arguments in its own call. Inline fields share
// one frame per enum, which overflowed Windows' 1 MiB main thread in
// unoptimised builds (#2588).
// Parsed once per process, so the size gap between `Domain` and the other
// variants costs nothing; boxing would only add derefs to every match.
#[allow(clippy::large_enum_variant)]
#[derive(clap::Subcommand)]
pub enum SubCommand {
    /// Run the daemon server
    Daemon(DaemonArgs),
    /// Open the TUI scoped to one View (e.g. `flotilla view convoys/flotilla`).
    ///
    /// Scoped mode shows exactly that View: no tab bar, and the persisted
    /// open-view set is untouched. This is the deep-link entry Presentation
    /// Manager recipes embed (ADR 0013).
    View(ViewArgs),
    /// The dashboard, as `flotilla` with no subcommand: the command its flotilla-tui sibling
    /// serves, which a release checks with `flotilla tui --version` (#4263).
    #[command(hide = true, disable_help_flag = true)]
    Tui(TuiArgs),
    /// Print repo list and state
    Status,
    /// Stream daemon events to stdout
    Watch,
    /// Block until this agent session has a message, print it, and exit
    ///
    /// For an agent that flotilla did not start, whose harness can run a command in the background:
    /// it is woken when its crew asks something or ends, or someone writes to it. Prints what the
    /// `session_wait` tool answers. Name what you have read with `--received`; a message not named
    /// comes again. Exits 0 with news, 3 with none within `--timeout`, and 1 or 2 when it fails.
    ///
    /// With `--for` it waits for a condition instead, and exits 1 at its `--timeout`. That form is
    /// going; plain `flotilla wait` stays.
    Wait(WaitArgs),
    /// Read structured daemon logs from this host or another
    Logs(LogsArgs),
    /// Rank a running daemon's operations by what they have allocated since it started
    Allocations(AllocationsArgs),
    /// List what each part of a running daemon holds in memory, largest first
    Memory,
    /// Show fleet-wide host health without collapsing independent observations
    Fleet {
        #[command(subcommand)]
        command: Option<FleetSubCommand>,
    },
    /// List convoy vessels and crew sessions
    Ls(LsArgs),
    /// Attach to a running convoy crew session
    Attach(AttachArgs),
    /// Receive agent hook events (called by agent hook systems)
    Hook(HookArgs),
    /// Install or uninstall agent hook configuration
    Hooks {
        #[command(subcommand)]
        command: HooksSubCommand,
    },
    /// Invoke a native verb on this host's daemon (`flotilla verb run convoy.start --subject project:P --brief ...`), or list them
    Verb {
        #[command(subcommand)]
        command: VerbSubCommand,
    },
    /// Browser access to the daemon's loopback HTTP listener
    Web {
        #[command(subcommand)]
        command: WebSubCommand,
    },
    /// Show a described table through binnacle: printed when piped, inline in a terminal
    ///
    /// Runs the flotilla-table binary beside this one; `flotilla table --help` shows its flags.
    /// With no name, lists the tables the daemon describes.
    #[command(disable_help_flag = true)]
    Table(TableArgs),
    /// Serve flotilla's verbs as MCP tools over stdio, for an agent harness to launch
    ///
    /// Runs the flotilla-mcp binary beside this one; `flotilla mcp --help` shows its flags. Each
    /// tool call runs its verb as the agent that launched it.
    #[command(disable_help_flag = true)]
    Mcp(McpArgs),
    /// Who you are, the devices you use, and the people of your fleets
    ///
    /// Runs the flotilla-people binary beside this one; `flotilla people --help` shows its commands.
    #[command(disable_help_flag = true)]
    People(PeopleArgs),
    /// Validate resource documents and stored records
    Resource {
        #[command(subcommand)]
        command: ResourceSubCommand,
    },
    /// Apply manifest documents, and inspect and settle the records they declare
    Manifest {
        #[command(subcommand)]
        command: ManifestSubCommand,
    },
    /// Reset one record's backoff and reconcile it now, at its home
    ///
    /// To wake the reconciliation of a dependency no refusal names, touch an annotation on its
    /// document with `flotilla manifest apply`.
    Reconcile(ReconcileArgs),
    /// Store and retrieve crew artifacts
    Artifact {
        #[command(subcommand)]
        command: ArtifactSubCommand,
    },
    /// Read this host's stored records and their history as JSON, whether or not its daemon runs
    Store(StoreArgs),
    /// Read ended engine resources archived to the object store
    Archive {
        #[command(subcommand)]
        command: ArchiveSubCommand,
    },
    /// List and read the session logs shipped to the fleet's stores (a crew: its own convoy's)
    SessionLog {
        #[command(subcommand)]
        command: SessionLogSubCommand,
    },
    // --- Domain nouns (generated by flotilla-commands) ---
    #[command(flatten)]
    Domain(DomainCommand),

    /// Bridge stdio to this host's daemon socket (hidden; run over SSH by `--daemon ssh://...`)
    #[command(hide = true)]
    DaemonBridge,
    /// Generate completions (hidden, called by shell scripts)
    #[command(hide = true)]
    Complete(CompleteArgs),
    /// Output shell completion setup scripts
    Completions(CompletionsArgs),
}

#[derive(clap::Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: Option<DaemonSubCommand>,
    /// Idle timeout in seconds (0 = no timeout)
    #[arg(long, default_value = "300")]
    pub timeout: u64,
    /// Loopback HTTP listen address (host:port), overriding daemon.toml's `[http] listen`
    #[arg(long)]
    pub http_listen: Option<String>,
}

#[derive(clap::Args)]
pub struct ViewArgs {
    /// View address: `overview`, `repo/<authority>/<path>`, `convoys/<namespace>`, ...
    /// A `flotilla://` prefix is accepted.
    pub address: String,
}

#[derive(clap::Args)]
pub struct WaitArgs {
    /// Messages you have read, by the `message` addresses an earlier wait printed
    #[arg(long, value_name = "MESSAGE", num_args = 1.., conflicts_with = "leaves")]
    pub received: Vec<String>,
    /// Wait for a condition leaf instead; repeat to wait for any leaf (OR). This form is going
    #[arg(long = "for")]
    pub leaves: Vec<flotilla_protocol::Leaf>,
    /// With `--for`: resource namespace [default: flotilla]
    #[arg(long)]
    pub namespace: Option<String>,
    /// With `--for`: require claim evidence observed at or after this RFC3339 instant
    ///
    /// Observation and claim leaves remain Unknown until their evidence
    /// is at least this fresh.
    #[arg(long)]
    pub fresher_than: Option<chrono::DateTime<chrono::Utc>>,
    /// Maximum seconds to block; without it, as long as it takes
    #[arg(long)]
    pub timeout: Option<u64>,
}

#[derive(clap::Args)]
pub struct LogsArgs {
    /// Peer host name; omit to read this host
    #[arg(long)]
    pub host: Option<String>,
    /// Only show records this old or newer (for example `2h` or `30m`)
    #[arg(long, value_parser = parse_log_duration)]
    pub since: Option<Duration>,
    /// Minimum level: trace, debug, info, warn, or error
    #[arg(long, value_parser = ["trace", "debug", "info", "warn", "error"])]
    pub level: Option<String>,
    /// Exact tracing module target and its children
    #[arg(long)]
    pub target: Option<String>,
}

#[derive(clap::Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct AllocationsArgs {
    #[command(subcommand)]
    pub command: Option<AllocationsSubCommand>,
    /// Show this many operations, and the rest summed in one row
    #[arg(long, default_value_t = 40)]
    pub top: usize,
}

#[derive(clap::Subcommand)]
pub enum AllocationsSubCommand {
    /// Record which code allocates, until `flotilla allocations stop`
    Start {
        /// Take a stack about once in this many bytes a thread allocates
        #[arg(long, value_name = "BYTES", default_value_t = 512 * 1024)]
        every: u64,
    },
    /// End the recording, and write what was allocated and what of it is still held as a pprof file
    Stop {
        #[arg(long, short, value_name = "FILE", default_value = "allocations.pb.gz")]
        output: PathBuf,
        /// The flotillad of the daemon's build that has its symbols; the daemon's own program, which
        /// names functions and no lines, unless given
        #[arg(long, value_name = "FLOTILLAD")]
        symbols: Option<PathBuf>,
    },
    /// List a recording's stacks, each cut down to flotilla's own functions, largest first
    Show {
        /// What `flotilla allocations stop` wrote
        #[arg(value_name = "FILE", default_value = "allocations.pb.gz")]
        file: PathBuf,
        /// All that was allocated, rather than what was still held at the end
        #[arg(long)]
        allocated: bool,
        /// List this many stacks, and the rest summed in one line
        #[arg(long, default_value_t = 40)]
        top: usize,
    },
}

#[derive(clap::Args)]
pub struct LsArgs {
    /// Show only one project's convoys
    #[arg(long, conflicts_with = "all")]
    pub project: Option<String>,
    /// Show the whole fleet, including inside a crew
    #[arg(long, conflicts_with = "project")]
    pub all: bool,
}

/// `flotilla table`'s arguments, handed to the flotilla-table sibling as they are (#4249). Its
/// flags (binnacle's) live there, so this crate stays free of binnacle and ratatui.
#[derive(clap::Args, Debug, Default, PartialEq, Eq)]
pub struct TableArgs {
    /// A table name (omit to list the tables), then flotilla-table's flags: --view, --where,
    /// --format, --columns, --sort, --namespace and the rest
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<std::ffi::OsString>,
}

/// `flotilla people`'s arguments, handed to the flotilla-people sibling as they are (#5370): Muster
/// and the file its records are in stay out of this binary.
#[derive(clap::Args, Debug, Default, PartialEq, Eq)]
pub struct PeopleArgs {
    /// A command: list, me, begin, device, start, offer, add, remove, rename, settle, move or sync
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<std::ffi::OsString>,
}

/// `flotilla resource validate`'s arguments, handed to flotillad as they are: only the daemon's
/// binary reads its stores.
#[derive(clap::Args, Debug, Default, PartialEq, Eq)]
pub struct ValidateArgs {
    /// `flotillad validate`'s arguments: a path, --from-daemon or --from-store, and the rest
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<std::ffi::OsString>,
}

/// `flotilla store`'s arguments, handed to flotillad as they are: only the daemon's binary reads its
/// store.
#[derive(clap::Args, Debug, Default, PartialEq, Eq)]
#[command(disable_help_flag = true)]
pub struct StoreArgs {
    /// show [<kind>/<name>], or log <kind>/<name>
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<std::ffi::OsString>,
}

/// `flotilla mcp`'s arguments, handed to the flotilla-mcp sibling as they are (#4201). Its flags
/// live there, so this crate carries no MCP code.
#[derive(clap::Args, Debug, Default, PartialEq, Eq)]
pub struct McpArgs {
    /// flotilla-mcp's flags: --context and the rest
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<std::ffi::OsString>,
}

/// `flotilla tui`'s arguments, handed to the flotilla-tui sibling, which reads only `--version`.
#[derive(clap::Args, Debug, Default, PartialEq, Eq)]
pub struct TuiArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<std::ffi::OsString>,
}

#[derive(clap::Args)]
pub struct AttachArgs {
    /// Watch read-only: no input and no say in the terminal size
    #[arg(long, conflicts_with_all = ["strict", "take"])]
    pub watch: bool,
    /// Refuse when another attachment holds the controller seat
    #[arg(long, conflicts_with_all = ["watch", "take"])]
    pub strict: bool,
    /// Take control and demote every other driver to watcher
    #[arg(long, conflicts_with_all = ["watch", "strict"])]
    pub take: bool,
    /// When the session ends, select again by the reference and view what it selects, waiting
    /// while it selects nothing
    #[arg(long)]
    pub follow: bool,
    /// A session, role, convoy, vessel or project address; a terminal or agent session name; or
    /// a convoy name, convoy/role, convoy/vessel/role, role@project or role
    pub reference: String,
}

#[derive(clap::Args)]
pub struct HookArgs {
    /// Agent harness name (e.g. claude-code, codex, gemini)
    pub harness: String,
    /// Event type (e.g. session-start, stop, notification)
    pub event_type: String,
}

#[derive(clap::Args)]
pub struct CompleteArgs {
    /// The input line to complete
    pub line: String,
    /// Cursor position within the line
    #[arg(default_value = "0")]
    pub cursor_pos: usize,
}

#[derive(clap::Args)]
pub struct CompletionsArgs {
    /// Shell type
    #[arg(value_enum)]
    pub shell: CompletionShell,
}

/// Domain nouns, flattened into `SubCommand`. Keeping them in their own enum
/// lets clap build them in a separate call, which keeps unoptimised stack
/// frames small (#2588).
#[derive(clap::Subcommand)]
pub enum DomainCommand {
    /// Manage repositories
    Repo(flotilla_commands::commands::repo::RepoNoun),
    /// Manage environments
    Environment(flotilla_commands::commands::environment::EnvironmentNoun),
    /// Manage checkouts
    Checkout(flotilla_commands::commands::checkout::CheckoutNoun),
    /// Manage convoys
    Convoy(flotilla_commands::commands::convoy::ConvoyNoun),
    /// Communicate with crew members
    Crew(Box<flotilla_commands::commands::crew::CrewNoun>),
    /// Inspect live message relationships
    Message(MessageNoun),
    /// Code review (alias on CrNoun itself, not duplicated here)
    Cr(flotilla_commands::commands::cr::CrNoun),
    /// Issues
    Issue(flotilla_commands::commands::issue::IssueNoun),
    /// Cloud agents
    Agent(flotilla_commands::commands::agent::AgentNoun),
    /// Manage and route to hosts
    Host(flotilla_commands::commands::host::HostNounPartial),
    /// Inspect fulfilment kinds and live facts
    Fulfilment(flotilla_commands::commands::fulfilment::FulfilmentNoun),
    /// Manage workflow templates
    WorkflowTemplate(flotilla_commands::commands::workflow_template::WorkflowTemplateNoun),
    /// Manage projects
    Project(flotilla_commands::commands::project::ProjectNoun),
    /// Build and probe composed crew images
    Image(flotilla_commands::commands::image::ImageNoun),
}

#[derive(clap::Args)]
pub struct MessageNoun {
    #[command(subcommand)]
    pub verb: MessageVerb,
}

#[derive(clap::Subcommand)]
pub enum MessageVerb {
    /// Show your own address, supervision chain and reachable crews
    Contacts {
        #[arg(long)]
        crew_id: Option<String>,
        #[arg(long)]
        namespace: Option<String>,
        #[arg(long)]
        convoy: Option<String>,
        #[arg(long)]
        vessel: Option<String>,
        #[arg(long)]
        role: Option<String>,
        /// Resolve a convoy title to addresses, nearest first: convoys you started, your own
        /// convoy, your project, then the fleet. Several matches at one level are all listed
        #[arg(long)]
        title: Option<String>,
    },
    /// List the messages waiting for you in your role inboxes; listing takes none of them
    Inbox {
        #[arg(long)]
        namespace: Option<String>,
    },
    /// Acknowledge a message waiting for you: your receipt
    Acknowledge {
        /// The message, as `message inbox` names it
        message: String,
        #[arg(long)]
        namespace: Option<String>,
    },
    /// Answer a message waiting for you: your receipt, then your reply to its sender
    Answer {
        /// The message, as `message inbox` names it
        message: String,
        /// The reply
        body: String,
        #[arg(long)]
        namespace: Option<String>,
    },
}

impl MessageNoun {
    pub fn resolve(self) -> std::result::Result<flotilla_commands::Resolved, String> {
        use flotilla_protocol::CommandAction;
        let action = match self.verb {
            MessageVerb::Contacts { crew_id, namespace, convoy, vessel, role, title } => {
                let context = flotilla_protocol::CrewCommandContext {
                    crew_id: crew_id.or_else(|| std::env::var("FLOTILLA_CREW_ID").ok()),
                    namespace,
                    convoy,
                    vessel_ref: vessel,
                    role,
                };
                CommandAction::QueryMessageContacts { context, title }
            }
            MessageVerb::Inbox { namespace } => CommandAction::PersonInbox { namespace },
            MessageVerb::Acknowledge { message, namespace } => CommandAction::PersonAcknowledge { namespace, message },
            MessageVerb::Answer { message, body, namespace } => CommandAction::PersonAnswer { namespace, message, body },
        };
        Ok(flotilla_commands::Resolved::Ready(flotilla_protocol::Command::builder().action(action).build()))
    }
}

impl DomainCommand {
    pub fn resolve(self) -> Result<flotilla_commands::Resolved> {
        match self {
            DomainCommand::Repo(noun) => noun.resolve(),
            DomainCommand::Environment(noun) => noun.resolve(),
            DomainCommand::Checkout(noun) => noun.resolve(),
            DomainCommand::Convoy(noun) => noun.resolve(),
            DomainCommand::Message(noun) => noun.resolve(),
            DomainCommand::Crew(noun) => noun.resolve_with_crew_id(std::env::var("FLOTILLA_CREW_ID").ok()),
            DomainCommand::Cr(noun) => noun.resolve(),
            DomainCommand::Issue(noun) => noun.resolve(),
            DomainCommand::Agent(noun) => noun.resolve(),
            DomainCommand::Host(partial) => partial.refine().and_then(|noun| noun.resolve()),
            DomainCommand::Fulfilment(noun) => noun.resolve(),
            DomainCommand::WorkflowTemplate(noun) => noun.resolve(),
            DomainCommand::Project(noun) => noun.resolve(),
            DomainCommand::Image(noun) => noun.resolve(),
        }
        .map_err(|e| color_eyre::eyre::eyre!(e))
    }
}

#[derive(clap::Subcommand)]
pub enum ArtifactSubCommand {
    /// Store a crew artifact from a file the daemon can read
    #[command(
        long_about = "Store a crew artifact from a file path. The daemon reads the file; pass a path, not inline content.\n\nKinds: explainer (change explanation), decision-ledger (choices and alternatives), review-round (one review verdict), brief (handoff context), review-bundle (durable review evidence), recording, test-report, raw-test-output (bulky, short-retention evidence).\n\nPrefer Markdown for prose; self-contained HTML is also supported. --about names the exact subject, such as a commit or review round. --summary records small scalar facts for workflow conditions; keep detailed prose in the file."
    )]
    Put {
        #[arg(long)]
        kind: String,
        #[arg(long)]
        about: Option<String>,
        #[arg(long = "summary", value_parser = parse_artifact_summary)]
        summary: Vec<(String, serde_json::Value)>,
        file: PathBuf,
    },
    /// Print an artifact's body, or write it to a file
    Get {
        reference: String,
        /// Write the body to this file, and print the file's path and the artifact's address instead
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
    List {
        /// Only this convoy's, named as `convoy explain` takes it
        #[arg(long, value_parser = flotilla_client::address_context::convoy_reference)]
        convoy: Option<String>,
        /// A crew's project, whose artifacts it lists
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        about: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum ArchiveSubCommand {
    /// Fetch one archived resource's bundle by name and show its end state and history
    Show {
        /// The kind's name (for example Message or Convoy) or its stored code
        kind: String,
        name: String,
        /// The resource's home host; the daemon's own by default
        #[arg(long)]
        home: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum SessionLogSubCommand {
    /// List the threads whose logs are shipped: thread, seat, generations, first and last shipped, open or closed
    List {
        /// Only the threads of this convoy's sessions (a crew's own convoy, inside a crew)
        #[arg(long)]
        convoy: Option<String>,
    },
    /// Print a thread's shipped transcript, a page at a time; the next page's cursor goes to stderr
    Read {
        /// The thread, as `list` names it: `<harness>:<thread>`
        thread: String,
        /// Start at this cursor, `<generation>.<seq>` or `<generation>@<byte>`, as the last read named it
        #[arg(long)]
        from: Option<String>,
    },
}

fn parse_artifact_summary(value: &str) -> Result<(String, serde_json::Value), String> {
    let (key, value) = value.split_once('=').ok_or_else(|| "summary must be key=value".to_string())?;
    if key.is_empty() {
        return Err("summary key must be nonempty".into());
    }
    let parsed = serde_json::from_str(value).unwrap_or_else(|_| serde_json::Value::String(value.to_string()));
    if !parsed.is_string() && !parsed.is_number() && !parsed.is_boolean() {
        return Err("summary value must be a string, number, or boolean".into());
    }
    Ok((key.to_string(), parsed))
}

#[derive(clap::Subcommand)]
pub enum DaemonSubCommand {
    /// Gracefully stop the running daemon
    Stop,
    /// Toggle the fleet launchd agent for local daemon development
    DevMode {
        #[command(subcommand)]
        command: DevModeSubCommand,
    },
}

#[derive(clap::Subcommand)]
pub enum DevModeSubCommand {
    /// Disable and stop the fleet agent so a dev-built daemon may spawn
    Enable,
    /// Re-enable and start the fleet agent
    Disable,
}

#[derive(Clone, clap::ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}

#[derive(clap::Subcommand)]
pub enum HooksSubCommand {
    /// Install hooks for an agent harness
    Install {
        /// Agent harness (e.g. claude-code)
        harness: String,
        /// Install to user settings (~/.claude/settings.json)
        #[arg(long)]
        user: bool,
        /// Install to project settings (.claude/settings.json, committed)
        #[arg(long)]
        project: bool,
        /// Install to local project settings (.claude/settings.local.json, gitignored)
        #[arg(long)]
        local: bool,
        /// Show plugin marketplace install instructions instead
        #[arg(long)]
        plugin: bool,
    },
    /// Remove hooks for an agent harness
    Uninstall {
        /// Agent harness (e.g. claude-code)
        harness: String,
        /// Remove from user settings
        #[arg(long)]
        user: bool,
        /// Remove from project settings
        #[arg(long)]
        project: bool,
        /// Remove from local project settings
        #[arg(long)]
        local: bool,
    },
}

#[derive(clap::Subcommand)]
pub enum ManifestSubCommand {
    /// List document states for all roots or one root
    Status {
        root: Option<String>,
        #[arg(long, default_value = "flotilla")]
        namespace: String,
        #[arg(long)]
        host: Option<String>,
    },
    /// Create or update the record a manifest document declares
    Apply(ManifestApplyArgs),
    /// Make the manifest overwrite a drifted live spec
    Sync(ManifestRecordArgs),
    /// Write the live spec back to its manifest
    Adopt(ManifestRecordArgs),
    /// Explain the charter source and applied revision that authored a record
    Explain(ManifestRecordArgs),
    /// Delete exactly one record at its home, bypassing lifecycle gates
    Delete(ManifestRecordArgs),
}

#[derive(clap::Args)]
pub struct ManifestApplyArgs {
    /// Manifest document path (JSON or YAML)
    #[arg(short, long)]
    pub file: PathBuf,
    /// Default namespace when metadata.namespace is omitted
    #[arg(long, default_value = "flotilla")]
    pub namespace: String,
    /// Run the command at another host
    #[arg(long)]
    pub host: Option<String>,
}

/// One record, by its kind and name.
#[derive(clap::Args)]
pub struct ManifestRecordArgs {
    /// Kind or plural name, e.g. projects or WorkflowTemplate
    pub kind: String,
    /// Exact record name
    pub name: String,
    #[arg(long, default_value = "flotilla")]
    pub namespace: String,
    /// Run the command at another host
    #[arg(long)]
    pub host: Option<String>,
}

#[derive(clap::Args)]
pub struct ReconcileArgs {
    /// Clone, Convoy, CredentialDelivery, ManifestRoot or Repository
    pub kind: String,
    /// Exact name
    pub name: String,
    #[arg(long, default_value = "flotilla")]
    pub namespace: String,
}

#[derive(clap::Subcommand)]
pub enum VerbSubCommand {
    /// Run a verb on its subjects through the daemon's verb route; prints each subject's outcome
    Run {
        /// The verb, `<kind>.<verb>` (the `verbs` table lists them)
        verb: String,
        /// A subject's address (repeatable), e.g. `project:flotilla`
        #[arg(long = "subject", required = true)]
        subjects: Vec<String>,
        /// The invocation id; a fresh one without it. A repeat with the same id is the same invocation
        #[arg(long)]
        invocation: Option<String>,
        /// The verb's parameters, each `--name value` or `--name=value`; each value is sent as the type the verb
        /// declares (`verb list --json` shows it)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, value_name = "--PARAM VALUE")]
        params: Vec<String>,
    },
    /// List the verbs the daemon serves, with their parameters and what a crew may reach with each
    List,
}

#[derive(clap::Subcommand)]
pub enum WebSubCommand {
    /// Print a one-time browser login URL for the daemon's HTTP listener
    ///
    /// The code is minted over this host's daemon socket, works once and expires within
    /// minutes. The daemon needs an HTTP listener (`[http] listen` or `--http-listen`).
    Login,
}

#[derive(clap::Subcommand)]
pub enum ResourceSubCommand {
    /// Validate resource documents, or a daemon's stored records, against the schema of the
    /// flotillad beside this binary, which runs it (`flotillad validate`)
    #[command(disable_help_flag = true)]
    Validate(ValidateArgs),
    /// Any other name, with its arguments: refused, naming what replaced it (`retired`)
    #[command(external_subcommand)]
    Retired(Vec<OsString>),
}

#[derive(clap::Subcommand)]
pub enum FleetSubCommand {
    /// Confirm this wire generation's daemon responds with a local fleet row (never starts a daemon);
    /// exits 3 when it does and only this host's charter is refused
    Check,
    /// Show hosts grouped by wire generation (never starts a daemon)
    Spread,
    /// List the fleets this machine can use, the default marked
    List,
    /// Set the fleet commands act on by default
    Use {
        /// A fleet's name as `flotilla fleet list` shows it
        name: String,
    },
    /// Show each old name that is still read, who still needs it, and which can go now
    OldNames,
    /// Show this host's most recent fleet-install roll records (never starts a daemon)
    Status,
    /// Prune local generations (caller must hold the fleet installer lock)
    Prune {
        #[arg(long)]
        fleet_root: PathBuf,
        #[arg(long, default_value = "3", allow_hyphen_values = true)]
        keep_others: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Run this generation's post-install cleat turnover after health confirmation
    PostInstall {
        #[arg(long)]
        cleat_bin: PathBuf,
        #[arg(long)]
        generation: String,
        #[arg(long)]
        diagnostics_dir: PathBuf,
    },
    /// Remove every record this host's store holds of a home whose front door is gone; the daemon
    /// reads without them once restarted
    ForgetHome {
        /// The home's node id, as `resource.home` names it in every table's rows (`flotilla table host`)
        home: String,
    },
}

impl SubCommand {
    /// Whether the command acts on a fleet, and so on the daemon [`Cli::find_fleet`] finds. The
    /// others act on this host, need no daemon, or (the dashboard) find the fleet in their own
    /// process.
    pub fn acts_on_a_fleet(&self) -> bool {
        match self {
            Self::Fleet { command } => matches!(command, None | Some(FleetSubCommand::OldNames)),
            Self::Resource { .. } | Self::Store(_) => false,
            Self::Table(args) => !asks_for_help(&args.args),
            Self::Mcp(args) => !asks_for_help(&args.args),
            Self::Daemon(_)
            | Self::DaemonBridge
            | Self::Hook(_)
            | Self::Hooks { .. }
            | Self::Web { .. }
            | Self::Completions(_)
            | Self::People(_)
            | Self::View(_)
            | Self::Tui(_) => false,
            _ => true,
        }
    }

    /// Takes `--fleet` from the arguments `flotilla table` and `flotilla mcp` pass on: the sibling
    /// is told the daemon, not the fleet.
    pub fn take_fleet(&mut self) -> Option<String> {
        let args = match self {
            Self::Table(TableArgs { args }) | Self::Mcp(McpArgs { args }) => args,
            _ => return None,
        };
        let at = args.iter().position(|arg| arg == "--fleet" || arg.to_string_lossy().starts_with("--fleet="))?;
        let flag = args.remove(at);
        match flag.to_string_lossy().strip_prefix("--fleet=") {
            Some(fleet) => Some(fleet.to_owned()),
            None => (at < args.len()).then(|| args.remove(at).to_string_lossy().into_owned()),
        }
    }
}

impl Cli {
    pub fn try_parse_with_version(version: &'static str, long_version: &'static str) -> Result<Self, clap::Error> {
        let matches = Self::command().version(version).long_version(long_version).try_get_matches()?;
        Self::from_arg_matches(&matches)
    }

    pub fn client_paths(&self) -> Result<CliPaths, String> {
        let policy = PathPolicy::from_process_env();
        let environment_socket = std::env::var_os("FLOTILLA_DAEMON_SOCKET");
        let (config_dir, state_dir) = client_dirs_from(
            self.root.as_deref(),
            self.config_dir.as_deref(),
            self.state_dir.as_deref(),
            policy.config_dir.as_path(),
            policy.state_dir.as_path(),
            environment_socket.as_deref(),
        )?;
        let socket_path = socket_path_from(self.socket.as_deref(), &config_dir, environment_socket.as_deref());
        Ok(CliPaths { config_dir, state_dir, socket_path })
    }

    pub fn daemon_paths(&self) -> Result<CliPaths, String> {
        let policy = PathPolicy::from_process_env();
        daemon_paths_from(
            self.root.as_deref(),
            self.config_dir.as_deref(),
            self.state_dir.as_deref(),
            self.socket.as_deref(),
            policy.config_dir.as_path(),
            policy.state_dir.as_path(),
        )
    }

    pub fn socket_path(&self) -> PathBuf {
        // Socket-only commands may select a socket through --config-dir without
        // resolving the daemon's paired state directory.
        client_socket_path(self.socket.as_deref(), self.explicit_config_dir().as_deref())
    }

    fn explicit_config_dir(&self) -> Option<PathBuf> {
        self.root.as_deref().map(|root| root.join("config")).or_else(|| self.config_dir.clone())
    }

    /// The daemon this command talks to: the one named to it, else this host's own.
    pub fn daemon_endpoint(&self) -> Result<DaemonEndpoint, String> {
        self.daemon_endpoint_in(&ProcessEnvVars)
    }

    /// [`Cli::daemon_endpoint`] in the environment `env`.
    pub fn daemon_endpoint_in(&self, env: &dyn EnvVars) -> Result<DaemonEndpoint, String> {
        if let Some(found) = &self.found {
            return Ok(found.clone());
        }
        let config_dir = self.explicit_config_dir().unwrap_or_else(|| PathPolicy::from_process_env().config_dir.into_path_buf());
        daemon_endpoint_from(self.daemon.as_deref(), self.socket.as_deref(), &config_dir, env)
    }

    /// Finds the fleet this command acts on, unless a daemon is named to it, for
    /// [`Cli::daemon_endpoint`] to answer. The fleet's label, when this machine can use several.
    pub async fn find_fleet(&mut self) -> Result<Option<String>, String> {
        let env = &ProcessEnvVars;
        // Each of these flags names one daemon.
        let named = if self.daemon.is_some() || self.socket.is_some() || self.explicit_config_dir().is_some() || self.state_dir.is_some() {
            "a flag of this command"
        } else if environment_names_a_daemon(env) {
            "the environment (FLOTILLA_DAEMON, or a crew's own)"
        } else {
            ""
        };
        match &self.fleet {
            _ if named.is_empty() => {}
            None => return Ok(None),
            Some(fleet) => return Err(format!("--fleet {fleet} chooses nothing here: {named} already names a daemon. Drop one of them")),
        }
        let config_dir = PathPolicy::from_process_env().config_dir.into_path_buf();
        let found = fleets::find(self.fleet.as_deref(), &config_dir, env).await?;
        self.found = Some(found.endpoint);
        Ok(found.among_several)
    }

    /// Refuse another daemon named to a command that manages this host's.
    pub fn require_local_daemon(&self, command: &str) -> Result<()> {
        match self.daemon_endpoint().map_err(|error| color_eyre::eyre::eyre!(error))? {
            DaemonEndpoint::Local(_) => Ok(()),
            named => Err(color_eyre::eyre::eyre!(
                "`{command}` manages this host's daemon and cannot target {named}; drop --daemon or unset FLOTILLA_DAEMON"
            )),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CliPaths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub socket_path: PathBuf,
}

fn client_dirs_from(
    explicit_root: Option<&Path>,
    explicit_config_dir: Option<&Path>,
    explicit_state_dir: Option<&Path>,
    default_config_dir: &Path,
    default_state_dir: &Path,
    environment_socket: Option<&std::ffi::OsStr>,
) -> Result<(PathBuf, PathBuf), String> {
    if explicit_root.is_none() && explicit_config_dir.is_none() && explicit_state_dir.is_none() {
        if let Some(dirs) = environment_socket.map(Path::new).and_then(flotilla_paths::path_policy::scoped_daemon_dirs) {
            return Ok(dirs);
        }
    }
    daemon_dirs_from(explicit_root, explicit_config_dir, explicit_state_dir, default_config_dir, default_state_dir)
}

fn daemon_dirs_from(
    explicit_root: Option<&Path>,
    explicit_config_dir: Option<&Path>,
    explicit_state_dir: Option<&Path>,
    default_config_dir: &Path,
    default_state_dir: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    if let Some(root) = explicit_root {
        return Ok((root.join("config"), root.join("state")));
    }
    match (explicit_config_dir, explicit_state_dir) {
        (Some(config_dir), Some(state_dir)) => Ok((config_dir.to_path_buf(), state_dir.to_path_buf())),
        (None, None) => Ok((default_config_dir.to_path_buf(), default_state_dir.to_path_buf())),
        _ => Err("--config-dir and --state-dir name one daemon, so they must be supplied together; use --root to select both".to_string()),
    }
}

fn daemon_paths_from(
    explicit_root: Option<&Path>,
    explicit_config_dir: Option<&Path>,
    explicit_state_dir: Option<&Path>,
    explicit_socket: Option<&Path>,
    default_config_dir: &Path,
    default_state_dir: &Path,
) -> Result<CliPaths, String> {
    let (config_dir, state_dir) =
        daemon_dirs_from(explicit_root, explicit_config_dir, explicit_state_dir, default_config_dir, default_state_dir)?;
    let socket_path = explicit_socket.map(PathBuf::from).unwrap_or_else(|| daemon_socket_path(&config_dir));
    Ok(CliPaths { config_dir, state_dir, socket_path })
}

fn parse_log_duration(value: &str) -> Result<Duration, String> {
    humantime::parse_duration(value).map_err(|error| error.to_string())
}

pub fn attach_mode(watch: bool, strict: bool, take: bool) -> flotilla_protocol::commands::AttachMode {
    match (watch, strict, take) {
        (true, false, false) => flotilla_protocol::commands::AttachMode::Watch,
        (false, true, false) => flotilla_protocol::commands::AttachMode::Strict,
        (false, false, true) => flotilla_protocol::commands::AttachMode::Take,
        (false, false, false) => flotilla_protocol::commands::AttachMode::Shared,
        _ => unreachable!("clap rejects conflicting attach seat options"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::{CommandFactory, Parser};

    use std::path::{Path, PathBuf};
    // daemons, using the resolved session/host rather than the daemon-local plan.
    // The documented one-way rollback recovery command must remain parseable.
    #[test]
    fn workflow_retirement_restoration_command_parses() {
        let parsed = Cli::try_parse_from(["flotilla", "manifest", "apply", "--file", "/path/to/restore-0.json"])
            .expect("documented restoration command");
        assert!(matches!(parsed.command, Some(SubCommand::Manifest {
            command: ManifestSubCommand::Apply(ManifestApplyArgs { file, .. })
        }) if file == Path::new("/path/to/restore-0.json")));
    }

    #[test]
    fn daemon_endpoint_conflicts_with_socket_and_bridge_is_hidden() {
        assert!(Cli::try_parse_from(["flotilla", "--daemon", "ssh://udder", "--socket", "/tmp/x.sock", "status"]).is_err());
        let bridge = Cli::try_parse_from(["flotilla", "--socket", "/tmp/x.sock", "daemon-bridge"]).expect("bridge parses");
        assert!(matches!(bridge.command, Some(SubCommand::DaemonBridge)));
        let help = Cli::command().render_help().to_string();
        assert!(!help.contains("daemon-bridge"), "daemon-bridge is internal: {help}");
    }

    // `--fleet` chooses the daemon wherever it is written, and never reaches a sibling, which knows
    // no such flag; what the sibling is given otherwise is untouched.
    #[test]
    fn a_siblings_arguments_give_up_only_the_fleet() {
        for (args, fleet) in [
            (&["convoys", "--fleet", "lab", "--view", "wide"][..], Some("lab")),
            (&["convoys", "--view", "wide", "--fleet=lab@kiwi"], Some("lab@kiwi")),
            (&["convoys", "--view", "wide"], None),
        ] {
            let cli = Cli::try_parse_from([&["flotilla", "table"], args].concat()).expect("parse");
            let mut command = cli.command.expect("a command");
            assert_eq!(command.take_fleet().as_deref(), fleet, "{args:?}");
            let SubCommand::Table(table) = command else { panic!("not the table command") };
            assert_eq!(table.args, ["convoys", "--view", "wide"], "{args:?}");
        }
        let cli = Cli::try_parse_from(["flotilla", "convoy", "list", "--fleet", "lab"]).expect("after the command");
        assert_eq!(cli.fleet.as_deref(), Some("lab"));
    }

    // Lifecycle commands manage this host's daemon; a remote endpoint is refused,
    // never silently ignored.
    #[test]
    fn local_daemon_commands_refuse_a_remote_endpoint() {
        let cli = Cli::try_parse_from(["flotilla", "--daemon", "ssh://udder", "daemon", "stop"]).expect("parse");
        let error = cli.require_local_daemon("daemon stop").expect_err("remote endpoint refused").to_string();
        assert!(error.contains("this host's daemon") && error.contains("ssh://udder"), "{error}");
    }

    /// Windows gives the main thread 1 MiB of stack. Unoptimised clap-derive
    /// builders need frames that grow with the command tree, and the nested
    /// noun/verb derives add up along the deepest path (#2588). Parsing that
    /// path needed about 520 KiB when this budget was set. An overflow aborts the
    /// test binary with "thread 'cli-parse-stack-budget' has overflowed its
    /// stack": split large variants into `Args` structs rather than raising this.
    /// Frame sizes differ by platform and toolchain, so this is a portable
    /// growth tripwire; the Windows CI job running the binary is the
    /// authoritative check.
    #[test]
    fn cli_parse_fits_within_windows_main_thread_stack_budget() {
        const BUDGET: usize = 768 * 1024;
        std::thread::Builder::new()
            .name("cli-parse-stack-budget".into())
            .stack_size(BUDGET)
            .spawn(|| {
                for args in [
                    &["flotilla", "--version"][..],
                    &["flotilla", "status"][..],
                    &["flotilla", "convoy", "start", "--project", "p", "--name", "n", "--input", "k=v"][..],
                ] {
                    let _ = Cli::try_parse_from(args);
                }
            })
            .expect("spawn stack-budget thread")
            .join()
            .expect("CLI parsing completes within the stack budget");
    }

    #[test]
    fn wait_cli_accepts_an_or_set_and_timeout() {
        let cli = Cli::try_parse_from([
            "flotilla",
            "wait",
            "--for",
            "convoy/demo .status.phase == Landed",
            "--for",
            "work/demo/implement .latest-claim.disposition == changes-pushed",
            "--timeout",
            "30",
        ])
        .expect("parse wait command");
        let Some(SubCommand::Wait(WaitArgs { leaves, timeout, .. })) = cli.command else { panic!("expected wait command") };
        assert_eq!(leaves.len(), 2);
        assert_eq!(timeout, Some(30));
    }

    #[test]
    fn cli_parses_remote_filtered_logs() {
        let cli = Cli::try_parse_from([
            "flotilla",
            "logs",
            "--host",
            "feta",
            "--since",
            "2h",
            "--level",
            "warn",
            "--target",
            "flotilla_daemon::server",
        ])
        .expect("logs cli should parse");

        assert!(matches!(
            cli.command,
            Some(SubCommand::Logs(LogsArgs {
                host: Some(host),
                since: Some(since),
                level: Some(level),
                target: Some(target),
            })) if host == "feta"
                && since == std::time::Duration::from_secs(7200)
                && level == "warn"
                && target == "flotilla_daemon::server"
        ));
    }

    #[test]
    fn cli_parses_ls_subcommand() {
        let cli = Cli::try_parse_from(["flotilla", "ls"]).expect("ls cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Ls(LsArgs { project: None, all: false }))));
        let scoped = Cli::try_parse_from(["flotilla", "ls", "--project", "island"]).expect("scoped ls should parse");
        assert!(matches!(scoped.command, Some(SubCommand::Ls(LsArgs { project: Some(project), all: false })) if project == "island"));
        let all = Cli::try_parse_from(["flotilla", "ls", "--all"]).expect("fleet ls should parse");
        assert!(matches!(all.command, Some(SubCommand::Ls(LsArgs { project: None, all: true }))));
        assert!(Cli::try_parse_from(["flotilla", "ls", "--all", "--project", "island"]).is_err());
    }

    #[test]
    fn cli_parses_manifest_status() {
        let cli = Cli::try_parse_from(["flotilla", "manifest", "status", "manifest-123"]).expect("manifest status should parse");
        assert!(matches!(cli.command, Some(SubCommand::Manifest {
            command: super::ManifestSubCommand::Status { root: Some(root), namespace, host: None }
        }) if root == "manifest-123" && namespace == "flotilla"));
    }

    // Glue: each record command takes a kind and a name, in the default namespace at this host
    // unless told otherwise; `reconcile` takes no host, since the record's home decides where it runs.
    #[test]
    fn cli_parses_record_commands() {
        let record = |verb: &str, rest: &[&str]| {
            let cli = Cli::try_parse_from([&["flotilla", "manifest", verb, "projects", "cleat"], rest].concat()).expect(verb);
            let Some(SubCommand::Manifest { command }) = cli.command else { panic!("{verb} is a manifest command") };
            let (named, args) = match command {
                ManifestSubCommand::Sync(args) => ("sync", args),
                ManifestSubCommand::Adopt(args) => ("adopt", args),
                ManifestSubCommand::Explain(args) => ("explain", args),
                ManifestSubCommand::Delete(args) => ("delete", args),
                ManifestSubCommand::Status { .. } | ManifestSubCommand::Apply(_) => panic!("{verb} names a record"),
            };
            assert_eq!((named, args.kind.as_str(), args.name.as_str()), (verb, "projects", "cleat"));
            (args.namespace, args.host)
        };
        for verb in ["sync", "adopt", "explain", "delete"] {
            assert_eq!(record(verb, &[]), ("flotilla".into(), None));
            assert_eq!(record(verb, &["--namespace", "ops", "--host", "feta"]), ("ops".into(), Some("feta".into())));
        }
        let reconcile = ["flotilla", "reconcile", "Convoy", "quartermaster"];
        let cli = Cli::try_parse_from(reconcile).expect("reconcile");
        assert!(matches!(cli.command, Some(SubCommand::Reconcile(ReconcileArgs { kind, name, namespace }))
            if kind == "Convoy" && name == "quartermaster" && namespace == "flotilla"));
        assert!(Cli::try_parse_from([&reconcile[..], &["--host", "feta"]].concat()).is_err());
    }

    #[test]
    fn cli_parses_attach_subcommand() {
        let cli = Cli::try_parse_from(["flotilla", "attach", "convoy-a/implement/coder"]).expect("attach cli should parse");
        assert!(matches!(
            cli.command,
            Some(SubCommand::Attach(AttachArgs { reference, watch: false, strict: false, take: false, follow: false }))
                if reference == "convoy-a/implement/coder"
        ));
        assert_eq!(attach_mode(false, false, false), flotilla_protocol::commands::AttachMode::Shared);
    }

    #[test]
    fn cli_parses_controller_seat_flags() {
        let strict =
            Cli::try_parse_from(["flotilla", "attach", "--strict", "convoy-a/implement/coder"]).expect("strict attach cli should parse");
        assert!(matches!(
            strict.command,
            Some(SubCommand::Attach(AttachArgs { reference, watch: false, strict: true, take: false, follow: false }))
                if reference == "convoy-a/implement/coder"
        ));
        let take = Cli::try_parse_from(["flotilla", "attach", "--take", "convoy-a/implement/coder"]).expect("take attach cli should parse");
        assert!(matches!(
            take.command,
            Some(SubCommand::Attach(AttachArgs { reference, watch: false, strict: false, take: true, follow: false }))
                if reference == "convoy-a/implement/coder"
        ));
        let watch =
            Cli::try_parse_from(["flotilla", "attach", "--watch", "convoy-a/implement/coder"]).expect("watch attach cli should parse");
        assert!(matches!(
            watch.command,
            Some(SubCommand::Attach(AttachArgs { reference, watch: true, strict: false, take: false, follow: false }))
                if reference == "convoy-a/implement/coder"
        ));
        assert_eq!(attach_mode(true, false, false), flotilla_protocol::commands::AttachMode::Watch);
        assert!(Cli::try_parse_from(["flotilla", "attach", "--strict", "--take", "convoy-a/implement/coder"]).is_err());
        assert!(Cli::try_parse_from(["flotilla", "attach", "--watch", "--take", "convoy-a/implement/coder"]).is_err());
    }

    #[test]
    fn contained_cli_socket_environment_takes_precedence() {
        assert_eq!(
            socket_path_from(
                Some(Path::new("/explicit/flotilla.sock")),
                Path::new("/config"),
                Some(std::ffi::OsStr::new("/run/flotilla.sock")),
            ),
            PathBuf::from("/run/flotilla.sock"),
        );
    }

    #[test]
    fn default_socket_uses_a_dedicated_runtime_directory() {
        assert_eq!(socket_path_from(None, Path::new("/config"), None), PathBuf::from("/config/run/flotilla.sock"));
    }

    #[test]
    fn daemon_paths_use_only_explicit_values_and_policy_defaults() {
        assert_eq!(
            daemon_paths_from(
                None,
                None,
                None,
                Some(Path::new("/explicit/flotilla.sock")),
                Path::new("/default/config"),
                Path::new("/default/state"),
            )
            .expect("policy defaults form a complete identity"),
            CliPaths {
                config_dir: PathBuf::from("/default/config"),
                state_dir: PathBuf::from("/default/state"),
                socket_path: PathBuf::from("/explicit/flotilla.sock"),
            },
        );
    }

    #[test]
    fn ambient_scoped_socket_supplies_client_config_and_state_dirs() {
        assert_eq!(
            client_dirs_from(
                None,
                None,
                None,
                Path::new("/home/test/.config/flotilla"),
                Path::new("/home/test/.local/state/flotilla"),
                Some(std::ffi::OsStr::new("/work/live-session/config/run/flotilla.sock")),
            )
            .expect("ambient scoped socket forms a complete identity"),
            (PathBuf::from("/work/live-session/config"), PathBuf::from("/work/live-session/state")),
        );
    }

    #[test]
    fn explicit_config_is_not_replaced_by_a_conflicting_scoped_socket() {
        assert_eq!(
            client_dirs_from(
                None,
                Some(Path::new("/work/root-b/config")),
                Some(Path::new("/work/root-b/state")),
                Path::new("/home/test/.config/flotilla"),
                Path::new("/home/test/.local/state/flotilla"),
                Some(std::ffi::OsStr::new("/work/root-a/config/run/flotilla.sock")),
            )
            .expect("paired category overrides form a complete identity"),
            (PathBuf::from("/work/root-b/config"), PathBuf::from("/work/root-b/state")),
        );
    }

    #[test]
    fn config_and_state_overrides_go_together() {
        let config_only =
            Cli::try_parse_from(["flotilla", "--config-dir", "/work/a/config"]).expect("socket-only commands may parse a config override");
        let state_only =
            Cli::try_parse_from(["flotilla", "--state-dir", "/work/a/state"]).expect("socket-only commands may parse a state override");
        let config_error = config_only.client_paths().expect_err("config-only identity must be rejected");
        let state_error = state_only.client_paths().expect_err("state-only identity must be rejected");
        assert!(config_error.contains("must be supplied together"), "unexpected error: {config_error}");
        assert!(state_error.contains("must be supplied together"), "unexpected error: {state_error}");
        assert!(Cli::try_parse_from(["flotilla", "--config-dir", "/work/a/config", "--state-dir", "/work/a/state", "status",])
            .expect("paired overrides should parse")
            .client_paths()
            .is_ok());
    }

    #[test]
    fn web_login_is_a_nested_web_command() {
        let cli = Cli::try_parse_from(["flotilla", "web", "login"]).expect("web login should parse");
        assert!(matches!(cli.command, Some(SubCommand::Web { command: WebSubCommand::Login })));
    }

    #[test]
    fn daemon_stop_is_a_nested_daemon_command() {
        let cli = Cli::try_parse_from(["flotilla", "daemon", "stop"]).expect("daemon stop should parse");
        assert!(matches!(cli.command, Some(SubCommand::Daemon(DaemonArgs { command: Some(DaemonSubCommand::Stop), .. }))));

        let foreground = Cli::try_parse_from(["flotilla", "daemon", "--timeout", "0"]).expect("foreground daemon should still parse");
        assert!(matches!(foreground.command, Some(SubCommand::Daemon(DaemonArgs { command: None, timeout: 0, http_listen: None }))));

        let listening =
            Cli::try_parse_from(["flotilla", "daemon", "--http-listen", "127.0.0.1:7878"]).expect("daemon --http-listen should parse");
        assert!(matches!(
            listening.command,
            Some(SubCommand::Daemon(DaemonArgs { command: None, http_listen: Some(ref address), .. })) if address == "127.0.0.1:7878"
        ));

        let dev_mode = Cli::try_parse_from(["flotilla", "daemon", "dev-mode", "enable"]).expect("daemon dev-mode enable should parse");
        assert!(matches!(
            dev_mode.command,
            Some(SubCommand::Daemon(DaemonArgs { command: Some(DaemonSubCommand::DevMode { command: DevModeSubCommand::Enable }), .. }))
        ));

        let fleet_mode = Cli::try_parse_from(["flotilla", "daemon", "dev-mode", "disable"]).expect("daemon dev-mode disable should parse");
        assert!(matches!(
            fleet_mode.command,
            Some(SubCommand::Daemon(DaemonArgs { command: Some(DaemonSubCommand::DevMode { command: DevModeSubCommand::Disable }), .. }))
        ));
    }

    #[test]
    fn custom_roots_select_distinct_daemon_stores_and_lifecycle_locks() {
        let paths_a =
            daemon_paths_from(Some(Path::new("/work/a")), None, None, None, Path::new("/default/config"), Path::new("/default/state"))
                .expect("root A forms a complete identity");
        let paths_b =
            daemon_paths_from(Some(Path::new("/work/b")), None, None, None, Path::new("/default/config"), Path::new("/default/state"))
                .expect("root B forms a complete identity");

        assert_eq!(paths_a.config_dir, Path::new("/work/a/config"));
        assert_eq!(paths_a.state_dir, Path::new("/work/a/state"));
        assert_eq!(paths_a.socket_path, Path::new("/work/a/config/run/flotilla.sock"));
        assert_ne!(paths_a.state_dir.join("resources.sqlite"), paths_b.state_dir.join("resources.sqlite"));
        assert_ne!(
            paths_a.state_dir.join(flotilla_daemon_api::DAEMON_LIFECYCLE_LOCK_FILE),
            paths_b.state_dir.join(flotilla_daemon_api::DAEMON_LIFECYCLE_LOCK_FILE),
        );
    }

    #[test]
    fn root_selector_conflicts_with_category_overrides() {
        assert!(Cli::try_parse_from([
            "flotilla",
            "--root",
            "/work/a",
            "--config-dir",
            "/work/b/config",
            "--state-dir",
            "/work/b/state",
            "status",
        ])
        .is_err());
    }

    #[test]
    fn cli_parses_repo_noun() {
        let cli = Cli::try_parse_from(["flotilla", "repo", "owner/repo"]).expect("repo cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Repo(_)))));
    }

    #[test]
    fn cli_parses_bare_list_nouns_with_json_output() {
        for noun in ["repo", "checkout", "cr", "issue", "agent"] {
            let cli = Cli::try_parse_from(["flotilla", noun, "--json"]).expect("bare noun should parse");
            assert!(cli.json, "{noun} must keep the global JSON flag");
            assert!(cli.command.is_some());
        }
    }

    #[test]
    fn cli_parses_checkout_noun() {
        let cli = Cli::try_parse_from(["flotilla", "checkout", "my-feature", "remove"]).expect("checkout cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Checkout(_)))));
    }

    #[test]
    fn cli_parses_convoy_noun() {
        let cli =
            Cli::try_parse_from(["flotilla", "convoy", "convoy-a", "work", "implement", "complete"]).expect("convoy cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Convoy(_)))));
    }

    #[test]
    fn cli_parses_crew_list_and_handoff_grammar() {
        let list = Cli::try_parse_from(["flotilla", "crew", "list"]).expect("crew list should parse");
        assert!(matches!(list.command, Some(SubCommand::Domain(DomainCommand::Crew(_)))));

        let handoff = Cli::try_parse_from(["flotilla", "crew", "reviewer", "handoff", "--message", "Review commit abc123"])
            .expect("crew handoff should parse");
        assert!(matches!(handoff.command, Some(SubCommand::Domain(DomainCommand::Crew(_)))));

        let marked = Cli::try_parse_from(["flotilla", "crew", "@list", "handoff", "--message", "Review commit abc123"])
            .expect("marked crew role should parse");
        assert!(matches!(marked.command, Some(SubCommand::Domain(DomainCommand::Crew(_)))));

        let literal = Cli::try_parse_from(["flotilla", "crew", "--subject", "@reviewer", "handoff", "--message", "Review commit abc123"])
            .expect("literal crew role should parse");
        assert!(matches!(literal.command, Some(SubCommand::Domain(DomainCommand::Crew(_)))));
    }

    #[test]
    fn artifact_cli_parses_typed_summary_without_a_producer_option() {
        let cli = Cli::try_parse_from([
            "flotilla",
            "artifact",
            "put",
            "--kind",
            "review-round",
            "--about",
            "head-1",
            "--summary",
            "approved=true",
            "round.md",
        ])
        .expect("artifact put parses");
        assert!(matches!(
            cli.command,
            Some(SubCommand::Artifact { command: ArtifactSubCommand::Put { summary, .. } })
                if summary == vec![("approved".to_string(), serde_json::json!(true))]
        ));
        let ledger = Cli::try_parse_from(["flotilla", "artifact", "put", "--kind", "decision-ledger", "ledger.md"])
            .expect("ledger put parses without an explicit subject");
        assert!(matches!(ledger.command, Some(SubCommand::Artifact { command: ArtifactSubCommand::Put { about: None, .. } })));
        assert!(Cli::try_parse_from([
            "flotilla",
            "artifact",
            "put",
            "--kind",
            "brief",
            "--about",
            "convoy",
            "--producer",
            "reviewer",
            "brief.md"
        ])
        .is_err());
    }

    // Help content must match the preserved snapshot with either LF or Windows-checkout CRLF endings.
    #[test]
    fn artifact_put_help_snapshot() {
        let help = Cli::try_parse_from(["flotilla", "artifact", "put", "--help"]).err().expect("help exits parsing").to_string();
        let normalized = help.lines().map(str::trim_end).collect::<Vec<_>>().join("\n") + "\n";
        assert_eq!(normalized, include_str!("snapshots/artifact_put_help.txt").replace("\r\n", "\n"));
    }

    #[test]
    fn cli_parses_cr_noun() {
        let cli = Cli::try_parse_from(["flotilla", "cr", "42", "open"]).expect("cr cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Cr(_)))));
    }

    #[test]
    fn cli_parses_pr_alias() {
        let cli = Cli::try_parse_from(["flotilla", "pr", "42", "open"]).expect("pr alias should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Cr(_)))));
    }

    #[test]
    fn cli_parses_issue_noun() {
        let cli = Cli::try_parse_from(["flotilla", "issue", "1", "open"]).expect("issue cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Issue(_)))));
    }

    // Retired personal-workspace surfaces must be rejected.
    #[test]
    fn cli_rejects_retired_workspace_surfaces() {
        for args in [
            vec!["flotilla", "workspace"],
            vec!["flotilla", "workspace", "ws", "select"],
            vec!["flotilla", "repo", "repo", "prepare-terminal", "/tmp/wt"],
            vec!["flotilla", "agent", "agent", "teleport"],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    // `--convoy` takes a convoy as `convoy explain` does, an address among its forms (#5864).
    #[test]
    fn artifact_list_takes_a_convoy_as_explain_does() {
        let listed = |convoy: &str| {
            let cli = Cli::try_parse_from(["flotilla", "artifact", "list", "--convoy", convoy]).ok()?;
            let Some(SubCommand::Artifact { command: ArtifactSubCommand::List { convoy, .. } }) = cli.command else { panic!("a listing") };
            convoy
        };
        assert_eq!(listed("draws@flotilla").as_deref(), Some("draws@flotilla"));
        assert_eq!(listed("project:flotilla/convoy:draws").as_deref(), Some("draws@flotilla"));
        assert_eq!(listed("project:flotilla"), None, "a project is no convoy");
    }

    #[test]
    fn cli_parses_agent_noun() {
        let cli = Cli::try_parse_from(["flotilla", "agent", "claude-1", "archive"]).expect("agent cli should parse");
        let Some(SubCommand::Domain(DomainCommand::Agent(noun))) = cli.command else { panic!("expected agent command") };
        assert!(matches!(noun.verb, Some(flotilla_commands::commands::agent::AgentVerb::Archive)));
    }

    #[test]
    fn cli_parses_workflow_template_noun() {
        let cli = Cli::try_parse_from(["flotilla", "workflow-template", "scratch", "apply", "--file", "/tmp/x.yaml"])
            .expect("workflow-template cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::WorkflowTemplate(_)))));
    }

    #[test]
    fn cli_parses_project_noun() {
        let cli = Cli::try_parse_from(["flotilla", "project", "add", "https://example.com/repo.git", "--name", "my-project"])
            .expect("project cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Project(_)))));
    }

    #[test]
    fn cli_parses_convoy_create() {
        let cli = Cli::try_parse_from([
            "flotilla",
            "convoy",
            "my-convoy",
            "create",
            "--template",
            "scratch",
            "--project",
            "flotilla",
            "--input",
            "topic=hi",
        ])
        .expect("convoy create cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Convoy(_)))));
    }

    #[test]
    fn cli_parses_host_noun() {
        let cli = Cli::try_parse_from(["flotilla", "host", "list"]).expect("host list should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Host(_)))));
    }

    #[test]
    fn cli_parses_fleet_status() {
        let cli = Cli::try_parse_from(["flotilla", "fleet", "status"]).expect("fleet status should parse");
        assert!(matches!(cli.command, Some(SubCommand::Fleet { command: Some(super::FleetSubCommand::Status) })));
    }

    #[test]
    fn cli_parses_fleet_health_dashboard() {
        let cli = Cli::try_parse_from(["flotilla", "fleet"]).expect("fleet should parse");
        assert!(matches!(cli.command, Some(SubCommand::Fleet { command: None })));
    }

    // Glue: the standalone local pruning command accepts installer arguments,
    // including a negative K so the pruning module emits its recovery error.
    #[test]
    fn cli_parses_generation_pruning() {
        let cli = Cli::try_parse_from(["flotilla", "fleet", "prune", "--fleet-root", "/fleet", "--keep-others", "-1", "--dry-run"])
            .expect("prune parses");
        assert!(
            matches!(cli.command, Some(SubCommand::Fleet { command: Some(super::FleetSubCommand::Prune { fleet_root, keep_others, dry_run: true }) }) if fleet_root == Path::new("/fleet") && keep_others == "-1")
        );
    }

    #[test]
    fn cli_parses_incoming_generation_post_install() {
        // Incoming CLI owns this step; the preceding generation need not parse it.
        let cli = Cli::try_parse_from([
            "flotilla",
            "--json",
            "fleet",
            "post-install",
            "--cleat-bin",
            "/incoming/bin/cleat",
            "--generation",
            "new-gen",
            "--diagnostics-dir",
            "/fleet/diagnostics",
        ])
        .expect("post-install parses");
        assert!(matches!(cli.command, Some(SubCommand::Fleet { command: Some(super::FleetSubCommand::PostInstall { .. }) })));
    }

    #[test]
    fn cli_parses_environment_noun() {
        let cli = Cli::try_parse_from(["flotilla", "environment", "host:alpha", "refresh"]).expect("environment cli should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Environment(_)))));
    }

    #[test]
    fn cli_parses_env_alias() {
        let cli = Cli::try_parse_from(["flotilla", "env", "prov:builder-1", "refresh"]).expect("env alias should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Environment(_)))));
    }

    #[test]
    fn cli_parses_host_status_with_json() {
        let cli = Cli::try_parse_from(["flotilla", "host", "alpha", "status", "--json"]).expect("host status json should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Host(_)))));
        assert!(cli.json);
    }

    #[test]
    fn cli_global_json_before_subcommand() {
        let cli = Cli::try_parse_from(["flotilla", "--json", "status"]).expect("json before subcommand should parse");
        assert!(matches!(cli.command, Some(SubCommand::Status)));
        assert!(cli.json);
    }

    #[test]
    fn cli_repo_context_flag() {
        let cli = Cli::try_parse_from(["flotilla", "--repo", "owner/repo", "checkout", "create", "--branch", "feat-x"])
            .expect("repo context should parse");
        assert!(matches!(cli.command, Some(SubCommand::Domain(DomainCommand::Checkout(_)))));
        assert_eq!(cli.repo.as_deref(), Some("owner/repo"));
    }

    #[test]
    fn cli_no_subcommand_is_none() {
        let cli = Cli::try_parse_from(["flotilla"]).expect("bare cli should parse");
        assert!(cli.command.is_none());
    }
}
