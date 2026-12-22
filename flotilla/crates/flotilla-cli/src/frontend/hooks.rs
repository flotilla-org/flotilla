use std::path::PathBuf;

use color_eyre::Result;
use flotilla_agent as agents;
use flotilla_protocol::AgentHookEvent;

use crate::cli::args::{Cli, CompletionShell, HooksSubCommand};

pub async fn run_hook(cli: &Cli, harness: &str, event_type: &str, argument_payload: Option<&str>) -> Result<()> {
    use std::io::Read;

    // 1. Read the native payload: Codex notify passes it as an argument, every other hook on stdin.
    let mut payload = Vec::new();
    if harness == "codex" && event_type == "notify" {
        payload = argument_payload.ok_or_else(|| color_eyre::eyre::eyre!("Codex notify requires a JSON argument"))?.as_bytes().to_vec();
    } else {
        std::io::stdin().read_to_end(&mut payload).map_err(|e| color_eyre::eyre::eyre!("failed to read stdin: {e}"))?;
    }

    // 2. The managed terminal names the agent, so a Claude Code session's command hooks
    // (SessionStart) and HTTP hooks update one attachable.
    let terminal = std::env::var("FLOTILLA_NAMESPACE")
        .ok()
        .filter(|value| !value.is_empty())
        .zip(std::env::var("FLOTILLA_TERMINAL_SESSION").ok().filter(|value| !value.is_empty()))
        .map(|(namespace, session_name)| flotilla_protocol::AgentHookTerminalRef { namespace, session_name });
    let explicit_id = std::env::var("FLOTILLA_ATTACHABLE_ID").ok();

    // 3. Parse and build the event.
    let mut event = agents::hook_event(harness, event_type, &payload, terminal, explicit_id.as_deref())
        .map_err(|e| color_eyre::eyre::eyre!("hook event: {e}"))?;
    // A Codex turn's end carries the usage windows its session log last reported (#5045), read
    // here, inside the session's own place, from the log the hook names.
    if harness == "codex" && event_type == "stop" {
        if let Some(path) = event.transcript_path.as_deref() {
            event.usage = agents::usage::codex_session_log_usage(&session_log_tail(std::path::Path::new(path)));
        }
    }

    // 4. Send to daemon via socket. The daemon owns agent state as a single
    // actor — no file-level races between concurrent hook processes.
    send_hook_event(&cli.socket_path(), event).await
}

/// The end of a session log, where its latest token count is: at most
/// [`SESSION_LOG_TAIL_BYTES`], or nothing when it cannot be read.
fn session_log_tail(path: &std::path::Path) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let length = file.metadata().map(|metadata| metadata.len()).unwrap_or_default();
    if file.seek(SeekFrom::Start(length.saturating_sub(SESSION_LOG_TAIL_BYTES))).is_err() {
        return Vec::new();
    }
    let mut tail = Vec::new();
    match file.read_to_end(&mut tail) {
        Ok(_) => tail,
        Err(_) => Vec::new(),
    }
}

/// How much of a session log's end a turn's hook reads for its last token count.
const SESSION_LOG_TAIL_BYTES: u64 = 256 * 1024;

/// One-shot client: connect to daemon, send an AgentHook request, read one response, exit.
async fn send_hook_event(socket_path: &std::path::Path, event: AgentHookEvent) -> Result<()> {
    let daemon = flotilla_client::SocketDaemon::connect(socket_path)
        .await
        .map_err(|error| color_eyre::eyre::eyre!("failed to connect to daemon at {}: {error}", socket_path.display()))?;
    daemon.send_agent_hook(event).await.map_err(|error| color_eyre::eyre::eyre!("daemon error: {error}"))
}

pub async fn run_hooks_command(command: &HooksSubCommand) -> Result<()> {
    match command {
        HooksSubCommand::Install { harness, user, project, local, plugin } => {
            if harness == "codex" {
                if *plugin || *project || *local {
                    return Err(color_eyre::eyre::eyre!("Codex hooks can only be installed in user config"));
                }
                let path = codex_config_path();
                install_codex_hook(&path)?;
                println!("Installed flotilla hooks for codex in {}", path.display());
                return Ok(());
            }
            if harness != "claude-code" {
                return Err(color_eyre::eyre::eyre!("unknown harness: {harness}. Supported: claude-code, codex"));
            }

            if *plugin {
                println!("To install flotilla hooks as a Claude Code plugin:");
                println!();
                println!("  1. Add the marketplace:");
                println!("     /plugin marketplace add flotilla-org/marketplace");
                println!();
                println!("  2. Install the plugin:");
                println!("     /plugin install flotilla-hooks@flotilla-marketplace");
                return Ok(());
            }

            let scope = resolve_settings_scope(*user, *project, *local)?;
            let path = scope.path();

            install_claude_code_hooks(&path)?;
            println!("Installed flotilla hooks for claude-code in {}", path.display());
            Ok(())
        }
        HooksSubCommand::Uninstall { harness, user, project, local } => {
            if harness == "codex" {
                if *project || *local {
                    return Err(color_eyre::eyre::eyre!("Codex hooks can only be uninstalled from user config"));
                }
                let path = codex_config_path();
                uninstall_codex_hook(&path)?;
                println!("Removed flotilla hooks for codex from {}", path.display());
                return Ok(());
            }
            if harness != "claude-code" {
                return Err(color_eyre::eyre::eyre!("unknown harness: {harness}. Supported: claude-code, codex"));
            }

            let scope = resolve_settings_scope(*user, *project, *local)?;
            let path = scope.path();

            uninstall_claude_code_hooks(&path)?;
            println!("Removed flotilla hooks for claude-code from {}", path.display());
            Ok(())
        }
    }
}

pub fn run_complete(line: &str, cursor_pos: usize) {
    use clap::CommandFactory;
    let mut root = Cli::command();
    root.build();
    let completions = flotilla_commands::complete::complete(&root, line, cursor_pos);
    for item in completions {
        if let Some(desc) = &item.description {
            println!("{}\t{desc}", item.value);
        } else {
            println!("{}", item.value);
        }
    }
}

pub fn run_completions(shell: CompletionShell) {
    match shell {
        CompletionShell::Bash => {
            print!(
                r#"_flotilla() {{
    local completions
    completions="$(flotilla complete "${{COMP_LINE}}" "${{COMP_POINT}}" 2>/dev/null)"
    COMPREPLY=()
    while IFS=$'\t' read -r val _desc; do
        [ -n "$val" ] && COMPREPLY+=("$val")
    done <<< "$completions"
}}
complete -F _flotilla flotilla
"#
            );
        }
        CompletionShell::Zsh => {
            // Pass the full command line and absolute cursor position.
            // words[*] is the full line split by words; CURSOR is the absolute byte offset.
            print!(
                r#"#compdef flotilla
_flotilla() {{
    local -a completions
    local line="${{words[*]}}"
    while IFS=$'\t' read -r val desc; do
        [ -n "$val" ] && completions+=("$val:$desc")
    done < <(flotilla complete "$line" "${{CURSOR}}" 2>/dev/null)
    _describe 'flotilla' completions
}}
compdef _flotilla flotilla
"#
            );
        }
        CompletionShell::Fish => {
            println!(
                r#"complete -c flotilla -f -a '(flotilla complete (commandline -cp) (commandline -C) 2>/dev/null | string replace \t \t)'"#
            );
        }
    }
}

enum SettingsScope {
    User,
    Project,
    Local,
}

impl SettingsScope {
    fn path(&self) -> PathBuf {
        match self {
            SettingsScope::User => {
                std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("~")).join(".claude/settings.json")
            }
            SettingsScope::Project => find_repo_root().join(".claude/settings.json"),
            SettingsScope::Local => find_repo_root().join(".claude/settings.local.json"),
        }
    }
}

/// Walk up from cwd to find the git repo root (directory containing .git).
/// Falls back to cwd if no .git found.
fn find_repo_root() -> PathBuf {
    let mut dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        if dir.join(".git").exists() {
            return dir;
        }
        if !dir.pop() {
            return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        }
    }
}

fn resolve_settings_scope(user: bool, project: bool, local: bool) -> Result<SettingsScope> {
    match (user, project, local) {
        (true, false, false) => Ok(SettingsScope::User),
        (false, true, false) => Ok(SettingsScope::Project),
        (false, false, true) => Ok(SettingsScope::Local),
        (false, false, false) => Ok(SettingsScope::User), // default
        _ => Err(color_eyre::eyre::eyre!("specify at most one of --user, --project, --local")),
    }
}

fn codex_config_path() -> PathBuf {
    let home = std::env::var("CODEX_HOME")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("~")).join(".codex"));
    let path = home.join("config.toml");
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(path)
    }
}

fn update_codex_hook(path: &std::path::Path, install: bool) -> Result<()> {
    let content = if path.exists() {
        std::fs::read_to_string(path).map_err(|error| color_eyre::eyre::eyre!("failed to read {}: {error}", path.display()))?
    } else {
        String::new()
    };
    let mut doc: toml_edit::DocumentMut =
        content.parse().map_err(|error| color_eyre::eyre::eyre!("failed to parse {}: {error}", path.display()))?;
    agents::update_codex_hooks(&mut doc, install, path).map_err(|error| color_eyre::eyre::eyre!("{}: {error}", path.display()))?;
    let updated = doc.to_string();
    if updated == content {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| color_eyre::eyre::eyre!("failed to create {}: {error}", parent.display()))?;
    }
    std::fs::write(path, updated).map_err(|error| color_eyre::eyre::eyre!("failed to write {}: {error}", path.display()))
}

fn install_codex_hook(path: &std::path::Path) -> Result<()> {
    update_codex_hook(path, true)
}

fn uninstall_codex_hook(path: &std::path::Path) -> Result<()> {
    update_codex_hook(path, false)
}

fn install_claude_code_hooks(path: &std::path::Path) -> Result<()> {
    let mut settings: serde_json::Value = if path.exists() {
        let content = std::fs::read_to_string(path).map_err(|e| color_eyre::eyre::eyre!("failed to read {}: {e}", path.display()))?;
        serde_json::from_str(&content).map_err(|e| color_eyre::eyre::eyre!("failed to parse {}: {e}", path.display()))?
    } else {
        serde_json::json!({})
    };

    let hooks = settings.as_object_mut().expect("settings is object").entry("hooks").or_insert_with(|| serde_json::json!({}));
    let new_entries = agents::claude_code_hook_entries();
    for (event, matchers) in new_entries.as_object().expect("entries is object") {
        let event_hooks = hooks.as_object_mut().expect("hooks is object").entry(event).or_insert_with(|| serde_json::json!([]));
        for entry in matchers.as_array().expect("matchers array") {
            if !event_hooks.as_array().expect("event hooks is array").iter().any(|current| {
                current["matcher"] == entry["matcher"] && current["hooks"].to_string().contains(agents::CLAUDE_CODE_HOOK_COMMAND_PREFIX)
            }) {
                event_hooks.as_array_mut().expect("array").push(entry.clone());
            }
        }
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| color_eyre::eyre::eyre!("failed to create directory: {e}"))?;
    }
    let json = serde_json::to_string_pretty(&settings).expect("serialize");
    std::fs::write(path, json).map_err(|e| color_eyre::eyre::eyre!("failed to write {}: {e}", path.display()))?;
    Ok(())
}

fn uninstall_claude_code_hooks(path: &std::path::Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let content = std::fs::read_to_string(path).map_err(|e| color_eyre::eyre::eyre!("failed to read {}: {e}", path.display()))?;
    let mut settings: serde_json::Value =
        serde_json::from_str(&content).map_err(|e| color_eyre::eyre::eyre!("failed to parse {}: {e}", path.display()))?;

    if let Some(hooks) = settings.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for (_event, matchers) in hooks.iter_mut() {
            if let Some(arr) = matchers.as_array_mut() {
                arr.retain(|m| !m.to_string().contains(agents::CLAUDE_CODE_HOOK_COMMAND_PREFIX));
            }
        }
        // Remove empty event arrays
        hooks.retain(|_, v| v.as_array().is_none_or(|a| !a.is_empty()));
    }

    let json = serde_json::to_string_pretty(&settings).expect("serialize");
    std::fs::write(path, json).map_err(|e| color_eyre::eyre::eyre!("failed to write {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#5045): a Codex turn's end reads its session log's latest token count from the
    // log's end, however long the log has grown before it, and a log it cannot read reports
    // nothing rather than failing the hook.
    #[test]
    fn a_codex_turns_end_reads_the_latest_rate_limits_from_its_session_logs_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rollout.jsonl");
        // openai/codex's own token-count line (see the fixture's README), after a log longer than
        // the tail, so the read begins mid-line.
        let line = include_str!("../../../flotilla-agent/tests/fixtures/codex-published/rollout-token-count.jsonl");
        let earlier = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"agent_message\",\"message\":\"working\"}}\n";
        let filler = earlier.repeat(usize::try_from(SESSION_LOG_TAIL_BYTES).expect("fits") / earlier.len() + 2);
        std::fs::write(&path, format!("{filler}{line}")).expect("log");
        let reported = agents::usage::codex_session_log_usage(&session_log_tail(&path));
        assert_eq!(reported.iter().map(|report| report.window.as_str()).collect::<Vec<_>>(), ["primary", "secondary"]);
        assert!(session_log_tail(&dir.path().join("absent.jsonl")).is_empty());
    }

    #[test]
    fn codex_hook_install_preserves_other_config_and_uninstalls_only_its_command() {
        let dir = std::env::temp_dir().join(format!("flotilla-codex-hook-{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).expect("create config directory");
        std::fs::write(&path, "model = \"gpt-6-sol\"\n[projects.\"/repo\"]\ntrust_level = \"trusted\"\n").expect("seed config");
        install_codex_hook(&path).expect("install hook");
        install_codex_hook(&path).expect("idempotent install");
        let installed = std::fs::read_to_string(&path).expect("read installed config");
        assert!(installed.contains("flotilla hook codex stop"), "{installed}");
        assert!(installed.contains("trust_level = \"trusted\""));
        uninstall_codex_hook(&path).expect("uninstall hook");
        let uninstalled = std::fs::read_to_string(&path).expect("read uninstalled config");
        assert!(!uninstalled.contains("notify"));
        assert!(uninstalled.contains("trust_level = \"trusted\""));
        std::fs::remove_dir_all(dir).expect("remove test config");
    }
}
