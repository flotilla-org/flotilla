use std::path::PathBuf;

use clap::{Parser, Subcommand};
use porthole::{
    client::DaemonClient,
    commands::{
        agents as agents_cmd, attention, click as click_cmd, close as close_cmd, content_rect as content_rect_cmd, displays,
        focus as focus_cmd, install as install_cmd, interrupt as interrupt_cmd, key as key_cmd, kwin as kwin_cmd, launch as launch_cmd,
        launch::LaunchArgs, place as place_cmd, record as record_cmd, replace as replace_cmd, screenshot::ScreenshotArgs,
        scroll as scroll_cmd, send as send_cmd, send_keys as send_keys_cmd, status as status_cmd, text as text_cmd, wait as wait_cmd,
    },
    runtime::socket_path,
};
use porthole_core::{
    display::Rect,
    input::{ClickButton, CoordUnits, Modifier, PressAction},
    placement::{Anchor, DisplayTarget, PlacementSpec},
    wait::WaitCondition,
};
use porthole_protocol::launches::WireConfidence;

#[derive(Parser)]
#[command(version, about = "porthole — OS-level presentation substrate")]
struct Cli {
    /// Agent bearer token for protected routes.
    ///
    /// Prefer PORTHOLE_AGENT_TOKEN to avoid exposing the token in process
    /// listings or shell history.
    #[arg(long, global = true)]
    agent_token: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print daemon info and loaded adapters.
    Info,
    /// Print daemon status, socket path, version, and tracked surface count.
    Status,
    /// Guided setup: walk through each ungranted permission, prompt the OS,
    /// wait for the user to grant, restart the daemon, and verify. Permissions
    /// are processed one at a time because TCC coalesces simultaneous prompt
    /// requests and AX/SR trust state is cached per process — the daemon must
    /// restart between grants to see fresh state.
    Onboard {
        /// Skip the per-permission Enter wait + auto-restart. Fire all prompts
        /// and exit with code 3; caller handles restart and re-verification.
        #[arg(long)]
        no_wait: bool,
        /// Seconds to wait for the daemon to come back up after each restart.
        #[arg(long, default_value_t = 10)]
        restart_timeout: u64,
    },
    /// Manage agent identities, tokens, permission requests, and grants.
    Agents {
        #[command(subcommand)]
        command: agents_cmd::AgentsCommand,
    },
    /// KDE Plasma / KWin setup and diagnostics.
    Kwin {
        #[command(subcommand)]
        command: kwin_cmd::KwinCommand,
    },
    /// Install Porthole.app to /Applications and symlink the CLI into
    /// ~/.local/bin. Open the app once afterwards: the helper registers the
    /// background daemon with launchd (SMAppService) so it starts at login.
    /// Run from inside the bundle (`./target/<profile>/Porthole.app/Contents/MacOS/porthole install`).
    Install {
        /// Install per-user (~/Applications) instead of system-wide (/Applications).
        #[arg(long)]
        user: bool,
        /// Overwrite an existing installation.
        #[arg(long)]
        force: bool,
        /// Skip the ~/.local/bin/porthole symlink.
        #[arg(long)]
        no_symlink: bool,
    },
    /// Reverse of `install`. Removes the ~/.local/bin/porthole symlink and (by
    /// default) the bundle; removing the bundle also removes the launchd
    /// registration. TCC grants persist; clear with `tccutil reset` if needed.
    Uninstall {
        /// The installation to remove was per-user.
        #[arg(long)]
        user: bool,
        /// Don't remove the bundle itself; only undo the symlink.
        #[arg(long)]
        keep_bundle: bool,
    },
    /// Launch a process or an artifact.
    Launch {
        /// "process" or "artifact". Default "process".
        #[arg(long, value_enum, default_value_t = LaunchKindArg::Process)]
        kind: LaunchKindArg,
        /// For process launches: an app bundle path (.app) or executable path. For artifact launches: a file path.
        #[arg(long = "app")]
        app: String,
        /// Process: extra args (repeatable).
        #[arg(long = "arg", value_name = "ARG")]
        args: Vec<String>,
        /// Process: KEY=VALUE env vars.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// Process: working directory.
        #[arg(long)]
        cwd: Option<String>,
        /// Session tag.
        #[arg(long)]
        session: Option<String>,
        /// Launch timeout in milliseconds.
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
        /// Minimum required correlation confidence.
        #[arg(long, value_enum, default_value_t = ConfidenceArg::Strong)]
        require_confidence: ConfidenceArg,
        /// Fail if a preexisting surface is returned instead of a fresh one.
        #[arg(long)]
        require_fresh_surface: bool,
        /// Apply placement even if launch returns a preexisting surface.
        #[arg(long)]
        force_place: bool,
        /// Placement: which display ("focused", "primary", or a display ID).
        #[arg(long, value_parser = parse_display_target)]
        on_display: Option<DisplayTarget>,
        /// Placement: x position (display-local logical points).
        #[arg(long)]
        geom_x: Option<f64>,
        /// Placement: y position.
        #[arg(long)]
        geom_y: Option<f64>,
        /// Placement: width.
        #[arg(long)]
        geom_w: Option<f64>,
        /// Placement: height.
        #[arg(long)]
        geom_h: Option<f64>,
        /// Placement: anchor strategy when no explicit geometry.
        #[arg(long, value_enum)]
        anchor: Option<AnchorArg>,
        /// Auto-dismiss delay in milliseconds.
        #[arg(long)]
        auto_dismiss_ms: Option<u64>,
        /// Print response as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Replace a tracked surface — close the old, launch the new in its slot.
    Replace {
        /// Surface to replace.
        surface_id: String,
        /// "process" or "artifact". Default "process".
        #[arg(long, value_enum, default_value_t = LaunchKindArg::Process)]
        kind: LaunchKindArg,
        /// For process launches: an app bundle path (.app) or executable path. For artifact launches: a file path.
        #[arg(long = "app")]
        app: String,
        /// Process: extra args (repeatable).
        #[arg(long = "arg", value_name = "ARG")]
        args: Vec<String>,
        /// Process: KEY=VALUE env vars.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// Process: working directory.
        #[arg(long)]
        cwd: Option<String>,
        /// Session tag.
        #[arg(long)]
        session: Option<String>,
        /// Launch timeout in milliseconds.
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
        /// Minimum required correlation confidence.
        #[arg(long, value_enum, default_value_t = ConfidenceArg::Strong)]
        require_confidence: ConfidenceArg,
        /// Fail if a preexisting surface is returned instead of a fresh one.
        #[arg(long)]
        require_fresh_surface: bool,
        /// Apply placement even if launch returns a preexisting surface.
        #[arg(long)]
        force_place: bool,
        /// Placement: which display ("focused", "primary", or a display ID).
        #[arg(long, value_parser = parse_display_target, conflicts_with = "inherit_placement")]
        on_display: Option<DisplayTarget>,
        /// Placement: x position (display-local logical points).
        #[arg(long)]
        geom_x: Option<f64>,
        /// Placement: y position.
        #[arg(long)]
        geom_y: Option<f64>,
        /// Placement: width.
        #[arg(long)]
        geom_w: Option<f64>,
        /// Placement: height.
        #[arg(long)]
        geom_h: Option<f64>,
        /// Placement: anchor strategy when no explicit geometry.
        #[arg(long, value_enum, conflicts_with = "inherit_placement")]
        anchor: Option<AnchorArg>,
        /// Auto-dismiss delay in milliseconds.
        #[arg(long)]
        auto_dismiss_ms: Option<u64>,
        /// Omit placement block entirely — inherit geometry from the old surface.
        #[arg(long, conflicts_with_all = ["on_display", "geom_x", "anchor"])]
        inherit_placement: bool,
        /// Print response as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Screenshot a surface.
    Screenshot {
        /// Surface id returned by `launch`.
        surface_id: String,
        /// Output path (PNG).
        #[arg(long)]
        out: PathBuf,
        /// Session tag.
        #[arg(long)]
        session: Option<String>,
    },
    /// Send key events to a surface.
    Key {
        surface_id: String,
        #[arg(long)]
        key: String,
        #[arg(long = "mod", value_enum)]
        modifiers: Vec<ModifierArg>,
        #[arg(long)]
        session: Option<String>,
    },
    /// Type literal text into a surface.
    Text {
        surface_id: String,
        text: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// Send a tmux-style key sequence: text fragments, named keys, and
    /// modifier-prefixed keys all in one call.
    /// Examples:
    ///   porthole send-keys SID Enter
    ///   porthole send-keys SID C-c
    ///   porthole send-keys SID 'echo hi' Enter
    ///   porthole send-keys SID Cmd-Tab
    /// Modifiers: C-x (Ctrl), M-x (Alt/Meta), S-x (Shift), Cmd-x (⌘), ^x
    /// (Ctrl alt syntax). Named keys: Enter, Esc, Tab, BSpace, Space,
    /// Up/Down/Left/Right, Home, End, PgUp, PgDn, DC, F1..F12, plus DOM
    /// passthrough (KeyA..KeyZ, Digit0..Digit9, ArrowUp, etc.).
    SendKeys {
        surface_id: String,
        #[arg(value_name = "TOKEN", required = true, num_args = 1..)]
        tokens: Vec<String>,
        /// Treat all tokens as literal text — skip the parser entirely.
        #[arg(short = 'l', long)]
        literal: bool,
        /// Repeat the whole sequence N times.
        #[arg(short = 'N', long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        repeat: u32,
        /// Pause N ms between each dispatched token. Helps when synthesised
        /// CGEvents arrive faster than the focused app drains them.
        #[arg(long, default_value_t = 10)]
        delay_ms: u64,
        #[arg(long)]
        session: Option<String>,
    },
    /// Convenience: type the text, then press Enter (unless --no-enter).
    /// Equivalent to `send-keys SID 'text' Enter`. The most common
    /// terminal-automation primitive.
    Send {
        surface_id: String,
        text: String,
        #[arg(long)]
        no_enter: bool,
        #[arg(long)]
        session: Option<String>,
    },
    /// Convenience: send Ctrl+C to the surface. Equivalent to
    /// `send-keys SID C-c`.
    Interrupt {
        surface_id: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// Click at window-local coordinates.
    Click {
        surface_id: String,
        #[arg(long)]
        x: f64,
        #[arg(long)]
        y: f64,
        #[arg(long, value_enum, default_value_t = ButtonArg::Left)]
        button: ButtonArg,
        #[arg(long, default_value_t = 1)]
        count: u8,
        #[arg(long = "mod", value_enum)]
        modifiers: Vec<ModifierArg>,
        /// Coordinate units for x/y. Default `logical` (Cocoa points).
        /// `physical` divides x/y by the surface's display scale before
        /// applying — useful with terminal pixel reports or `screenshot`
        /// output dimensions.
        #[arg(long, value_enum, default_value_t = UnitsArg::Logical)]
        units: UnitsArg,
        #[arg(long)]
        session: Option<String>,
    },
    /// Scroll at window-local coordinates.
    Scroll {
        surface_id: String,
        #[arg(long)]
        x: f64,
        #[arg(long)]
        y: f64,
        #[arg(long, default_value_t = 0.0)]
        delta_x: f64,
        #[arg(long, default_value_t = 0.0)]
        delta_y: f64,
        /// Coordinate units for x/y. Default `logical` (Cocoa points).
        /// `physical` divides x/y by the surface's display scale. Note
        /// that `delta_x`/`delta_y` are wheel-line counts, not pixels, so
        /// they are never scaled.
        #[arg(long, value_enum, default_value_t = UnitsArg::Logical)]
        units: UnitsArg,
        #[arg(long)]
        session: Option<String>,
    },
    /// Wait for a condition on a surface.
    Wait {
        surface_id: String,
        #[arg(long, value_enum)]
        condition: ConditionArg,
        #[arg(long)]
        pattern: Option<String>,
        /// What to wait for with `--condition element`, such as "static_text[name='Saved']".
        #[arg(long, required_if_eq("condition", "element"))]
        selector: Option<String>,
        #[arg(long, default_value_t = 1500)]
        window_ms: u64,
        #[arg(long, default_value_t = 1.0)]
        threshold_pct: f64,
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
        #[arg(long)]
        session: Option<String>,
    },
    /// Close a surface.
    Close {
        surface_id: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// Focus a surface.
    Focus {
        surface_id: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// In-place resize/move a surface. Surface identity is preserved — the
    /// inner process keeps running, unlike `replace`. With only x/y/w/h,
    /// coordinates are global screen points; with --on-display or --anchor,
    /// geometry is display-local placement.
    Place {
        surface_id: String,
        #[arg(long)]
        x: Option<f64>,
        #[arg(long)]
        y: Option<f64>,
        #[arg(long)]
        w: Option<f64>,
        #[arg(long)]
        h: Option<f64>,
        /// Placement display ("focused", "primary", or a display ID).
        #[arg(long, value_parser = parse_display_target)]
        on_display: Option<DisplayTarget>,
        /// Placement anchor: selects target display and default sizing when no geometry is given.
        #[arg(long, value_enum)]
        anchor: Option<AnchorArg>,
        /// Coordinate units for x/y/w/h. Default `logical` (Cocoa points).
        /// `physical` is only valid for global rect mode.
        #[arg(long, value_enum, default_value_t = UnitsArg::Logical)]
        units: UnitsArg,
        #[arg(long)]
        session: Option<String>,
    },
    /// Print the inner content rect of a surface (window-local coords).
    /// `units` defaults to `logical` (Cocoa points); pass `--units physical`
    /// for Retina pixels.
    ContentRect {
        surface_id: String,
        #[arg(long, value_enum, default_value_t = UnitsArg::Logical)]
        units: UnitsArg,
    },
    /// Pointer primitives: `move`, and `down`/`up` to hold a button, so a
    /// drag is `down`, `move`s, then `up`.
    Pointer {
        #[command(subcommand)]
        command: PointerCommand,
    },
    /// Serve the daemon's verbs to an agent as MCP tools over stdio, as the agent whose token is
    /// given.
    Mcp,
    /// Print focus / cursor / recently active.
    Attention,
    /// Print monitor list.
    Displays,
    /// Create or inspect capture sessions.
    CaptureSession {
        #[command(subcommand)]
        command: CaptureSessionCommand,
    },
    /// Publications: capture sessions and republished streams, and the exports
    /// that bridge them to another host.
    Publications {
        #[command(subcommand)]
        command: PublicationsCommand,
    },
    /// Record a bounded video clip.
    Record {
        #[command(subcommand)]
        command: RecordCommand,
    },
    /// Search for candidate windows.
    Search {
        #[arg(long)]
        app_name: Option<String>,
        #[arg(long)]
        title_pattern: Option<String>,
        #[arg(long = "pid")]
        pids: Vec<u32>,
        #[arg(long = "macos-cg-window-id")]
        macos_cg_window_ids: Vec<u32>,
        #[arg(long)]
        frontmost: bool,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Track a candidate ref, minting a surface handle.
    Track {
        #[arg(value_name = "REF")]
        ref_: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Search + pick-if-unique + track. Exits non-zero on 0 or >1 matches.
    Attach {
        #[arg(long)]
        app_name: Option<String>,
        #[arg(long)]
        title_pattern: Option<String>,
        #[arg(long = "pid")]
        pids: Vec<u32>,
        #[arg(long = "containing-pid")]
        containing_pids: Vec<u32>,
        #[arg(long = "macos-cg-window-id")]
        macos_cg_window_ids: Vec<u32>,
        #[arg(long)]
        frontmost: bool,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum ConfidenceArg {
    Strong,
    Plausible,
    Weak,
}

impl From<ConfidenceArg> for WireConfidence {
    fn from(c: ConfidenceArg) -> Self {
        match c {
            ConfidenceArg::Strong => WireConfidence::Strong,
            ConfidenceArg::Plausible => WireConfidence::Plausible,
            ConfidenceArg::Weak => WireConfidence::Weak,
        }
    }
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum LaunchKindArg {
    Process,
    Artifact,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum AnchorArg {
    FocusedDisplay,
    Cursor,
}

impl From<AnchorArg> for Anchor {
    fn from(a: AnchorArg) -> Self {
        match a {
            AnchorArg::FocusedDisplay => Anchor::FocusedDisplay,
            AnchorArg::Cursor => Anchor::Cursor,
        }
    }
}

/// Validates that geometry flags are either all provided or all absent.
/// A partial set (e.g. three of four flags) produces a clear error rather than
/// silently discarding the partial input.
fn require_full_geometry(x: Option<f64>, y: Option<f64>, w: Option<f64>, h: Option<f64>, flags: &str) -> Result<Option<Rect>, String> {
    match (x, y, w, h) {
        (None, None, None, None) => Ok(None),
        (Some(x), Some(y), Some(w), Some(h)) => Ok(Some(Rect { x, y, w, h })),
        _ => Err(format!("partial geometry: must specify all of {flags} together")),
    }
}

fn parse_display_target(s: &str) -> Result<DisplayTarget, String> {
    Ok(match s {
        "focused" => DisplayTarget::Focused,
        "primary" => DisplayTarget::Primary,
        _ => DisplayTarget::Id(porthole_core::display::DisplayId::new(s)),
    })
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum ModifierArg {
    Cmd,
    Ctrl,
    Alt,
    Shift,
}

impl From<ModifierArg> for Modifier {
    fn from(m: ModifierArg) -> Self {
        match m {
            ModifierArg::Cmd => Modifier::Cmd,
            ModifierArg::Ctrl => Modifier::Ctrl,
            ModifierArg::Alt => Modifier::Alt,
            ModifierArg::Shift => Modifier::Shift,
        }
    }
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum ButtonArg {
    Left,
    Right,
    Middle,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, Default)]
enum UnitsArg {
    /// Logical points (Cocoa native) — the default, matches pre-flag behaviour.
    #[default]
    Logical,
    /// Physical pixels — daemon divides by the surface's display scale before
    /// applying. Useful when sourcing coordinates from terminal `CSI 16t/14t`
    /// reports or porthole's own `screenshot` output dimensions.
    Physical,
}

impl From<UnitsArg> for CoordUnits {
    fn from(u: UnitsArg) -> Self {
        match u {
            UnitsArg::Logical => CoordUnits::Logical,
            UnitsArg::Physical => CoordUnits::Physical,
        }
    }
}

#[derive(Subcommand)]
enum PointerCommand {
    /// Move the pointer to a window-local (x, y) without pressing any button.
    /// For driving terminal mouse-reporting protocols (`DECSET ?1003 + ?1006
    /// + ?1016`) that emit on motion alone.
    Move {
        surface_id: String,
        #[arg(long)]
        x: f64,
        #[arg(long)]
        y: f64,
        /// Coordinate units for x/y. Default `logical` (Cocoa points).
        #[arg(long, value_enum, default_value_t = UnitsArg::Logical)]
        units: UnitsArg,
        #[arg(long)]
        session: Option<String>,
    },
    /// Press and hold a button at a window-local (x, y), with any `--mod`
    /// keys held until its `up`. Moves while it is held drag.
    Down(PointerButtonArgs),
    /// Release a held button at a window-local (x, y).
    Up(PointerButtonArgs),
}

#[derive(clap::Args)]
struct PointerButtonArgs {
    surface_id: String,
    #[arg(long)]
    x: f64,
    #[arg(long)]
    y: f64,
    #[arg(long, value_enum, default_value_t = ButtonArg::Left)]
    button: ButtonArg,
    #[arg(long = "mod", value_enum)]
    modifiers: Vec<ModifierArg>,
    /// Coordinate units for x/y. Default `logical` (Cocoa points).
    #[arg(long, value_enum, default_value_t = UnitsArg::Logical)]
    units: UnitsArg,
    #[arg(long)]
    session: Option<String>,
}

impl PointerButtonArgs {
    fn into_args(self, action: PressAction) -> porthole::commands::pointer::ButtonArgs {
        porthole::commands::pointer::ButtonArgs {
            surface_id: self.surface_id,
            x: self.x,
            y: self.y,
            button: self.button.into(),
            action,
            modifiers: self.modifiers.into_iter().map(Modifier::from).collect(),
            units: self.units.into(),
            session: self.session,
        }
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ChromaArg {
    Require444,
    Prefer444,
    Any,
}

impl From<ChromaArg> for porthole_protocol::publications::ChromaPolicy {
    fn from(value: ChromaArg) -> Self {
        match value {
            ChromaArg::Require444 => Self::Require444,
            ChromaArg::Prefer444 => Self::Prefer444,
            ChromaArg::Any => Self::Any,
        }
    }
}

#[derive(Subcommand)]
enum PublicationsCommand {
    /// List publications known to the daemon.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Spawn the producer-side bridge half for a native capture session.
    Export {
        publication_id: String,
        #[arg(long, value_enum, default_value = "prefer444")]
        chroma: ChromaArg,
        #[arg(long)]
        bitrate_bps: Option<u32>,
        /// Carry an input channel back to the surface (needs Drive on it).
        #[arg(long)]
        input: bool,
        /// Run the bridge in a separate worker process instead of the daemon.
        #[arg(long)]
        worker: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show an export's status.
    ExportStatus {
        publication_id: String,
        export_id: String,
        #[arg(long)]
        json: bool,
    },
    /// End an export.
    ExportClose { publication_id: String, export_id: String },
    /// Run the consumer-side half for a forwarded export and publish it locally.
    Republish {
        #[arg(long)]
        media: String,
        #[arg(long)]
        control: String,
        #[arg(long)]
        link_token: String,
        /// Source identity carried over from the export (host:surface).
        #[arg(long, default_value = "remote")]
        source: String,
        /// Publication identity carried over from the export (host:session).
        #[arg(long, default_value = "remote")]
        publication: String,
        #[arg(long, value_enum, default_value = "prefer444")]
        chroma: ChromaArg,
        /// Also serve the republication over a CPU socket that offers its video
        /// track (katzensteg's `jackstay-source`, the SDL viewer's `--source-socket`).
        #[arg(long)]
        cpu: bool,
        /// Also accept input controllers and relay them to the producer.
        #[arg(long)]
        input: bool,
        /// Run the bridge in a separate worker process instead of the daemon.
        #[arg(long)]
        worker: bool,
        #[arg(long)]
        json: bool,
    },
    /// End a republication.
    Close { publication_id: String },
    /// The whole sequence over SSH: track a surface on HOST, capture it
    /// natively, export it, forward the export here and republish it.
    Attach {
        #[arg(long)]
        host: String,
        /// The remote daemon's runtime directory, when it is not the default
        /// under the remote per-user temp dir.
        #[arg(long)]
        remote_runtime_dir: Option<String>,
        /// Agent bearer token valid on the remote daemon. Falls back to
        /// PORTHOLE_REMOTE_AGENT_TOKEN so the token stays out of process listings.
        #[arg(long)]
        remote_agent_token: Option<String>,
        #[arg(long)]
        app_name: Option<String>,
        #[arg(long)]
        title_pattern: Option<String>,
        #[arg(long, value_enum, default_value = "prefer444")]
        chroma: ChromaArg,
        #[arg(long)]
        bitrate_bps: Option<u32>,
        /// Also serve the republication over a generic CPU setup socket.
        #[arg(long)]
        cpu: bool,
        /// Carry an input channel back to the surface (needs Drive on the
        /// remote surface); a controller drives it through the local socket.
        #[arg(long)]
        input: bool,
        /// Run the bridge in a separate worker process instead of the daemon.
        #[arg(long)]
        worker: bool,
        /// Keep the SSH forwards up until interrupted, then tear everything down.
        #[arg(long)]
        hold: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum CaptureBorderArg {
    Show,
    PreferHidden,
    RequireHidden,
}

fn parse_dimensions(value: &str) -> Result<(u32, u32), porthole::client::ClientError> {
    value
        .split_once(['x', 'X'])
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)))
        .ok_or_else(|| porthole::client::ClientError::Local(format!("expected WIDTHxHEIGHT, got {value:?}")))
}

#[derive(Subcommand)]
enum CaptureSessionCommand {
    /// Create a synthetic daemon-backed capture session and print its descriptor.
    Synthetic {
        /// Print response as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create a live capture session for an existing tracked surface.
    Surface {
        surface_id: String,
        /// Use the platform native handle path instead of the CPU-shm fd-socket
        /// path: IOSurface/Metal over XPC on macOS, dmabuf/PipeWire over UDS
        /// on Linux, Windows.Graphics.Capture into D3D11 over a Local Endpoint
        /// named pipe on Windows.
        #[arg(long)]
        native: bool,
        /// Leave the pointer out of captured frames (Windows native only).
        #[arg(long)]
        no_cursor: bool,
        /// Capture border policy (Windows native only).
        #[arg(long, value_enum)]
        border: Option<CaptureBorderArg>,
        /// Deliver frames at most this often, in milliseconds (Windows native only).
        #[arg(long)]
        min_update_interval_ms: Option<u32>,
        /// Scale down to fit WIDTHxHEIGHT, keeping aspect (Windows native only).
        #[arg(long, value_name = "WIDTHxHEIGHT", conflicts_with = "output_fixed")]
        output_fit: Option<String>,
        /// Publish exactly WIDTHxHEIGHT, letterboxed (Windows native only).
        #[arg(long, value_name = "WIDTHxHEIGHT")]
        output_fixed: Option<String>,
        /// Print response as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a capture session's status.
    Status {
        session_id: String,
        /// Print response as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Request fixed output dimensions in pixels (when supported by the backend).
    Configure {
        session_id: String,
        #[arg(long)]
        width: u32,
        #[arg(long)]
        height: u32,
        #[arg(long)]
        json: bool,
    },
    /// Close a capture session and stop its producer.
    Close { session_id: String },
}

#[derive(Subcommand)]
enum RecordCommand {
    /// Record a live capture session for an existing tracked surface.
    Surface {
        surface_id: String,
        /// Recording duration, for example 250ms or 5s.
        #[arg(long, value_parser = record_cmd::parse_record_duration)]
        duration: std::time::Duration,
        /// Output QuickTime movie path.
        #[arg(long)]
        output: PathBuf,
        /// Continue after ordered cursor lapping and report the skipped count.
        #[arg(long)]
        best_effort: bool,
        /// Print response as JSON.
        #[arg(long)]
        json: bool,
    },
}

impl From<ButtonArg> for ClickButton {
    fn from(b: ButtonArg) -> Self {
        match b {
            ButtonArg::Left => ClickButton::Left,
            ButtonArg::Right => ClickButton::Right,
            ButtonArg::Middle => ClickButton::Middle,
        }
    }
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum ConditionArg {
    Stable,
    Dirty,
    Exists,
    Gone,
    TitleMatches,
    Element,
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    std::thread::Builder::new()
        .name("porthole-main".to_string())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime should initialize")
                .block_on(async_main())
        })
        .expect("porthole main thread should spawn")
        .join()
        .expect("porthole main thread should not panic")
}

#[cfg(not(windows))]
#[tokio::main]
async fn main() -> std::process::ExitCode {
    async_main().await
}

async fn async_main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let control_socket_path = socket_path();
    let mut client = DaemonClient::new(&control_socket_path);
    let agent_token = cli
        .agent_token
        .or_else(|| std::env::var("PORTHOLE_AGENT_TOKEN").ok())
        .filter(|token| !token.is_empty());
    if let Some(agent_token) = agent_token {
        client = client.with_bearer_token(agent_token);
    }
    let result = match cli.command {
        Command::Info => porthole::commands::info::run(&client).await,
        Command::Status => match status_cmd::run(&client, &control_socket_path).await {
            status_cmd::StatusOutcome::Up => Ok(()),
            status_cmd::StatusOutcome::Down => return std::process::ExitCode::from(1),
        },
        Command::Install { user, force, no_symlink } => {
            install_cmd::install(install_cmd::InstallOptions {
                prefix: if user {
                    install_cmd::InstallPrefix::User
                } else {
                    install_cmd::InstallPrefix::System
                },
                force,
                skip_symlink: no_symlink,
            })
            .await
        }
        Command::Uninstall { user, keep_bundle } => {
            install_cmd::uninstall(install_cmd::UninstallOptions {
                prefix: if user {
                    install_cmd::InstallPrefix::User
                } else {
                    install_cmd::InstallPrefix::System
                },
                keep_bundle,
            })
            .await
        }
        Command::Onboard { no_wait, restart_timeout } => {
            let onboard_client = porthole::commands::onboard::InteractiveOnboardClient {
                client: &client,
                restart_timeout_seconds: restart_timeout,
            };
            match porthole::commands::onboard::run(&onboard_client, porthole::commands::onboard::OnboardOptions { no_wait }).await {
                Ok(result) => std::process::exit(result.exit_code),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Command::Agents { command } => agents_cmd::run(&mut client, command).await,
        Command::Kwin { command } => kwin_cmd::run(command),
        Command::Launch {
            kind,
            app,
            args,
            env,
            cwd,
            session,
            timeout_ms,
            require_confidence,
            require_fresh_surface,
            force_place,
            on_display,
            geom_x,
            geom_y,
            geom_w,
            geom_h,
            anchor,
            auto_dismiss_ms,
            json,
        } => {
            let kind_arg = match kind {
                LaunchKindArg::Process => {
                    let parsed_env: Vec<(String, String)> = env
                        .into_iter()
                        .filter_map(|s| s.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
                        .collect();
                    launch_cmd::LaunchKindArg::Process {
                        app,
                        args,
                        env: parsed_env,
                        cwd,
                    }
                }
                LaunchKindArg::Artifact => launch_cmd::LaunchKindArg::Artifact {
                    path: std::path::PathBuf::from(app),
                },
            };

            let geometry = match require_full_geometry(geom_x, geom_y, geom_w, geom_h, "--geom-x, --geom-y, --geom-w, --geom-h") {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("error: {e}");
                    return std::process::ExitCode::FAILURE;
                }
            };
            let placement = if on_display.is_some() || geometry.is_some() || anchor.is_some() {
                Some(PlacementSpec {
                    on_display,
                    geometry,
                    anchor: anchor.map(Anchor::from),
                })
            } else {
                None
            };

            launch_cmd::run(
                &client,
                LaunchArgs {
                    kind: kind_arg,
                    session,
                    timeout_ms,
                    require_confidence: require_confidence.into(),
                    require_fresh_surface,
                    force_place,
                    placement,
                    auto_dismiss_after_ms: auto_dismiss_ms,
                    json,
                },
            )
            .await
        }
        Command::Replace {
            surface_id,
            kind,
            app,
            args,
            env,
            cwd,
            session,
            timeout_ms,
            require_confidence,
            require_fresh_surface,
            force_place,
            on_display,
            geom_x,
            geom_y,
            geom_w,
            geom_h,
            anchor,
            auto_dismiss_ms,
            inherit_placement,
            json,
        } => {
            let wire_kind = match kind {
                LaunchKindArg::Process => {
                    let parsed_env: std::collections::BTreeMap<String, String> = env
                        .into_iter()
                        .filter_map(|s| s.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
                        .collect();
                    porthole_protocol::launches::LaunchKind::Process(porthole_protocol::launches::ProcessLaunch {
                        app,
                        args,
                        cwd,
                        env: parsed_env,
                    })
                }
                LaunchKindArg::Artifact => {
                    porthole_protocol::launches::LaunchKind::Artifact(porthole_protocol::launches::ArtifactLaunch { path: app })
                }
            };

            let geometry = match require_full_geometry(geom_x, geom_y, geom_w, geom_h, "--geom-x, --geom-y, --geom-w, --geom-h") {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("error: {e}");
                    return std::process::ExitCode::FAILURE;
                }
            };
            let placement = if inherit_placement {
                // Explicit inheritance: send placement: null so the daemon
                // inherits geometry from the old surface.
                None
            } else if on_display.is_some() || geometry.is_some() || anchor.is_some() {
                Some(PlacementSpec {
                    on_display,
                    geometry,
                    anchor: anchor.map(Anchor::from),
                })
            } else {
                // No flags and no --inherit-placement: OS default (empty placement block).
                Some(PlacementSpec::default())
            };

            let req = porthole_protocol::launches::LaunchRequest {
                kind: wire_kind,
                session,
                require_confidence: require_confidence.into(),
                timeout_ms,
                placement,
                auto_dismiss_after_ms: auto_dismiss_ms,
                require_fresh_surface,
                force_place,
            };
            replace_cmd::run(&client, surface_id, req, json).await
        }
        Command::Screenshot { surface_id, out, session } => {
            porthole::commands::screenshot::run(
                &client,
                ScreenshotArgs {
                    surface_id,
                    output: out,
                    session,
                },
            )
            .await
        }
        Command::Key {
            surface_id,
            key,
            modifiers,
            session,
        } => {
            let args = key_cmd::KeyArgs {
                surface_id,
                key,
                modifiers: modifiers.into_iter().map(Modifier::from).collect(),
                session,
            };
            key_cmd::run(&client, args).await
        }
        Command::Text { surface_id, text, session } => text_cmd::run(&client, text_cmd::TextArgs { surface_id, text, session }).await,
        Command::SendKeys {
            surface_id,
            tokens,
            literal,
            repeat,
            delay_ms,
            session,
        } => {
            send_keys_cmd::run(
                &client,
                send_keys_cmd::SendKeysArgs {
                    surface_id,
                    tokens,
                    literal,
                    repeat,
                    inter_event_delay_ms: delay_ms,
                    session,
                },
            )
            .await
        }
        Command::Send {
            surface_id,
            text,
            no_enter,
            session,
        } => {
            send_cmd::run(
                &client,
                send_cmd::SendArgs {
                    surface_id,
                    text,
                    no_enter,
                    session,
                },
            )
            .await
        }
        Command::Interrupt { surface_id, session } => interrupt_cmd::run(&client, surface_id, session).await,
        Command::Click {
            surface_id,
            x,
            y,
            button,
            count,
            modifiers,
            units,
            session,
        } => {
            click_cmd::run(
                &client,
                click_cmd::ClickArgs {
                    surface_id,
                    x,
                    y,
                    button: button.into(),
                    count,
                    modifiers: modifiers.into_iter().map(Modifier::from).collect(),
                    units: units.into(),
                    session,
                },
            )
            .await
        }
        Command::Scroll {
            surface_id,
            x,
            y,
            delta_x,
            delta_y,
            units,
            session,
        } => {
            scroll_cmd::run(
                &client,
                scroll_cmd::ScrollArgs {
                    surface_id,
                    x,
                    y,
                    delta_x,
                    delta_y,
                    units: units.into(),
                    session,
                },
            )
            .await
        }
        Command::Wait {
            surface_id,
            condition,
            pattern,
            selector,
            window_ms,
            threshold_pct,
            timeout_ms,
            session,
        } => {
            let cond = match condition {
                ConditionArg::Stable => WaitCondition::Stable { window_ms, threshold_pct },
                ConditionArg::Dirty => WaitCondition::Dirty { threshold_pct },
                ConditionArg::Exists => WaitCondition::Exists,
                ConditionArg::Gone => WaitCondition::Gone,
                ConditionArg::TitleMatches => WaitCondition::TitleMatches {
                    pattern: pattern.unwrap_or_default(),
                },
                ConditionArg::Element => WaitCondition::Element {
                    selector: selector.unwrap_or_default(),
                },
            };
            wait_cmd::run(
                &client,
                wait_cmd::WaitArgs {
                    surface_id,
                    condition: cond,
                    timeout_ms,
                    session,
                },
            )
            .await
        }
        Command::Close { surface_id, session } => close_cmd::run(&client, surface_id, session).await,
        Command::Focus { surface_id, session } => focus_cmd::run(&client, surface_id, session).await,
        Command::Place {
            surface_id,
            x,
            y,
            w,
            h,
            on_display,
            anchor,
            units,
            session,
        } => {
            let geometry = match require_full_geometry(x, y, w, h, "--x, --y, --w, --h") {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("error: {e}");
                    return std::process::ExitCode::FAILURE;
                }
            };
            if on_display.is_some() || anchor.is_some() {
                if matches!(units, UnitsArg::Physical) {
                    eprintln!("error: --units physical is only valid for global rect placement");
                    return std::process::ExitCode::FAILURE;
                }
                place_cmd::run_placement(
                    &client,
                    surface_id,
                    PlacementSpec {
                        on_display,
                        geometry,
                        anchor: anchor.map(Anchor::from),
                    },
                    session,
                )
                .await
            } else {
                let Some(rect) = geometry else {
                    eprintln!("error: place requires either x/y/w/h or --on-display/--anchor placement");
                    return std::process::ExitCode::FAILURE;
                };
                place_cmd::run_rect(&client, surface_id, rect, units.into(), session).await
            }
        }
        Command::ContentRect { surface_id, units } => content_rect_cmd::run(&client, surface_id, units.into()).await,
        Command::Pointer { command } => match command {
            PointerCommand::Move {
                surface_id,
                x,
                y,
                units,
                session,
            } => porthole::commands::pointer::run_move(&client, surface_id, x, y, units.into(), session).await,
            PointerCommand::Down(args) => porthole::commands::pointer::run_button(&client, args.into_args(PressAction::Down)).await,
            PointerCommand::Up(args) => porthole::commands::pointer::run_button(&client, args.into_args(PressAction::Up)).await,
        },
        Command::Mcp => porthole::commands::mcp::run(&client).await,
        Command::Attention => attention::run(&client).await,
        Command::Displays => displays::run(&client).await,
        Command::CaptureSession { command } => match command {
            CaptureSessionCommand::Synthetic { json } => {
                let control_socket_path = socket_path();
                porthole::commands::capture_session::synthetic(
                    &client,
                    porthole::commands::capture_session::CaptureSessionArgs {
                        control_socket_path: &control_socket_path,
                        json,
                    },
                )
                .await
            }
            CaptureSessionCommand::Surface {
                surface_id,
                native,
                no_cursor,
                border,
                min_update_interval_ms,
                output_fit,
                output_fixed,
                json,
            } => {
                use porthole_protocol::capture_sessions::{CaptureBorderPolicy, CaptureOutputPolicy, CaptureSessionRequest};
                let output = match (output_fit, output_fixed) {
                    (Some(fit), _) => parse_dimensions(&fit).map(|(width, height)| Some(CaptureOutputPolicy::Fit { width, height })),
                    (None, Some(fixed)) => {
                        parse_dimensions(&fixed).map(|(width, height)| Some(CaptureOutputPolicy::Fixed { width, height }))
                    }
                    (None, None) => Ok(None),
                };
                let control_socket_path = socket_path();
                match output {
                    Ok(output) => {
                        let policy = CaptureSessionRequest {
                            cursor: no_cursor.then_some(false),
                            border: border.map(|border| match border {
                                CaptureBorderArg::Show => CaptureBorderPolicy::Show,
                                CaptureBorderArg::PreferHidden => CaptureBorderPolicy::PreferHidden,
                                CaptureBorderArg::RequireHidden => CaptureBorderPolicy::RequireHidden,
                            }),
                            min_update_interval_ms,
                            output,
                        };
                        porthole::commands::capture_session::surface(
                            &client,
                            &surface_id,
                            native,
                            &policy,
                            porthole::commands::capture_session::CaptureSessionArgs {
                                control_socket_path: &control_socket_path,
                                json,
                            },
                        )
                        .await
                    }
                    Err(error) => Err(error),
                }
            }
            CaptureSessionCommand::Configure {
                session_id,
                width,
                height,
                json,
            } => porthole::commands::capture_session::configure(&client, &session_id, width, height, json).await,
            CaptureSessionCommand::Status { session_id, json } => {
                porthole::commands::capture_session::status(&client, &session_id, json).await
            }
            CaptureSessionCommand::Close { session_id } => porthole::commands::capture_session::close(&client, &session_id).await,
        },
        Command::Publications { command } => {
            use porthole::commands::publications as pubs;
            match command {
                PublicationsCommand::List { json } => pubs::list(&client, json).await,
                PublicationsCommand::Export {
                    publication_id,
                    chroma,
                    bitrate_bps,
                    input,
                    worker,
                    json,
                } => pubs::export(&client, &publication_id, chroma.into(), bitrate_bps, input, worker, json).await,
                PublicationsCommand::ExportStatus {
                    publication_id,
                    export_id,
                    json,
                } => pubs::export_status(&client, &publication_id, &export_id, json).await,
                PublicationsCommand::ExportClose { publication_id, export_id } => {
                    pubs::export_close(&client, &publication_id, &export_id).await
                }
                PublicationsCommand::Republish {
                    media,
                    control,
                    link_token,
                    source,
                    publication,
                    chroma,
                    cpu,
                    input,
                    worker,
                    json,
                } => pubs::republish(
                    &client,
                    &porthole_protocol::publications::RepublishRequest {
                        media_socket: media,
                        control_socket: control,
                        link_token,
                        identities: porthole_protocol::publications::Identities { source, publication },
                        chroma: chroma.into(),
                        cpu,
                        input,
                        execution: if worker {
                            porthole_protocol::publications::BridgeExecution::Worker
                        } else {
                            Default::default()
                        },
                    },
                    json,
                )
                .await
                .map(|_| ()),
                PublicationsCommand::Close { publication_id } => pubs::close_republication(&client, &publication_id).await,
                PublicationsCommand::Attach {
                    host,
                    remote_runtime_dir,
                    remote_agent_token,
                    app_name,
                    title_pattern,
                    chroma,
                    bitrate_bps,
                    cpu,
                    input,
                    worker,
                    hold,
                    json,
                } => {
                    pubs::attach(
                        &client,
                        pubs::AttachArgs {
                            host,
                            remote_runtime_dir,
                            remote_agent_token,
                            app_name,
                            title_pattern,
                            chroma: chroma.into(),
                            bitrate_bps,
                            cpu,
                            input,
                            worker,
                            json,
                            hold,
                        },
                    )
                    .await
                }
            }
        }
        Command::Record { command } => match command {
            RecordCommand::Surface {
                surface_id,
                duration,
                output,
                best_effort,
                json,
            } => {
                record_cmd::run(
                    &mut client,
                    record_cmd::RecordArgs {
                        surface_id,
                        duration,
                        output,
                        best_effort,
                        json,
                    },
                )
                .await
            }
        },
        Command::Search {
            app_name,
            title_pattern,
            pids,
            macos_cg_window_ids,
            frontmost,
            session,
            json,
        } => {
            use porthole::commands::search as search_cmd;
            search_cmd::run(
                &client,
                search_cmd::SearchArgs {
                    app_name,
                    title_pattern,
                    pids,
                    macos_cg_window_ids,
                    frontmost: if frontmost { Some(true) } else { None },
                    session,
                    json,
                },
            )
            .await
        }
        Command::Track { ref_, session, json } => {
            use porthole::commands::track as track_cmd;
            track_cmd::run(&client, track_cmd::TrackArgs { ref_, session, json }).await
        }
        Command::Attach {
            app_name,
            title_pattern,
            pids,
            containing_pids,
            macos_cg_window_ids,
            frontmost,
            session,
            json,
        } => {
            use porthole::commands::attach as attach_cmd;
            attach_cmd::run(
                &client,
                attach_cmd::AttachArgs {
                    app_name,
                    title_pattern,
                    pids,
                    containing_pids,
                    macos_cg_window_ids,
                    frontmost: if frontmost { Some(true) } else { None },
                    session,
                    json,
                },
            )
            .await
        }
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{Cli, Command, require_full_geometry};

    #[test]
    fn global_agent_token_can_be_passed_before_drive_command() {
        let cli = Cli::try_parse_from(["porthole", "--agent-token", "pta_agent.secret", "text", "surf_1", "hi"]).unwrap();

        assert_eq!(cli.agent_token.as_deref(), Some("pta_agent.secret"));
        assert!(matches!(cli.command, Command::Text { .. }));
    }

    #[test]
    fn place_anchor_can_omit_explicit_geometry() {
        let cli = Cli::try_parse_from(["porthole", "place", "surf_1", "--anchor", "focused-display"]).unwrap();

        match cli.command {
            Command::Place { x, y, w, h, anchor, .. } => {
                assert!(x.is_none());
                assert!(y.is_none());
                assert!(w.is_none());
                assert!(h.is_none());
                assert!(matches!(anchor, Some(super::AnchorArg::FocusedDisplay)));
            }
            _ => panic!("expected place command"),
        }
    }

    #[test]
    fn launch_force_place_flag_parses() {
        let cli = Cli::try_parse_from(["porthole", "launch", "--app", "TextEdit.app", "--force-place"]).unwrap();

        match cli.command {
            Command::Launch { force_place, .. } => assert!(force_place),
            _ => panic!("expected launch command"),
        }
    }

    #[test]
    fn replace_force_place_flag_parses() {
        let cli = Cli::try_parse_from(["porthole", "replace", "surf_1", "--app", "TextEdit.app", "--force-place"]).unwrap();

        match cli.command {
            Command::Replace { force_place, .. } => assert!(force_place),
            _ => panic!("expected replace command"),
        }
    }

    #[test]
    fn place_partial_geometry_error_names_place_flags() {
        let err = require_full_geometry(Some(10.0), Some(20.0), Some(800.0), None, "--x, --y, --w, --h").unwrap_err();

        assert_eq!(err, "partial geometry: must specify all of --x, --y, --w, --h together");
    }

    #[test]
    fn kwin_install_script_command_parses() {
        let cli = Cli::try_parse_from(["porthole", "kwin", "install-script"]).unwrap();

        match cli.command {
            Command::Kwin { command } => assert!(matches!(command, super::kwin_cmd::KwinCommand::InstallScript)),
            _ => panic!("expected kwin command"),
        }
    }
}
