//! The `flotilla mcp` server a crew's harness is launched with (#5022): given on the launch's own
//! arguments, so no settings file of a person's or a repository's is read or written for it.

use flotilla_protocol::CREW_CLAIM_VARIABLES;

/// The server's name. A harness given two servers of one name keeps or merges one, so this is not
/// `flotilla`, the name `docs/mcp.md` has a person configure.
pub const CREW_MCP_SERVER: &str = "flotilla_crew";

/// What `flotilla` reads to find its daemon and its config, beside the crew's claims.
const DAEMON_VARIABLES: [&str; 8] = [
    "FLOTILLA_DAEMON_SOCKET",
    "FLOTILLA_CONTAINED_HOST_DAEMON",
    "FLOTILLA_DAEMON",
    "FLOTILLA_ROOT",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

/// The server by name, as Claude Code's `--mcp-config` and its SDK's `mcpServers` take it. Claude
/// Code gives a server its own environment (seen of 2.1.354).
pub fn claude_mcp_servers() -> serde_json::Value {
    serde_json::json!({ CREW_MCP_SERVER: { "type": "stdio", "command": "flotilla", "args": ["mcp"] } })
}

/// The server as a Codex `-c` override. Codex gives a server only the variables it is told to:
/// without its claims, a crew on its daemon's own host would call as the user. Under `prompt`,
/// Codex [`CODEX_VERIFIED`](crate::adapter::CODEX_VERIFIED) runs a tool unasked only where it runs
/// the crew's commands unasked and outside its sandbox, which refuses a command the daemon's socket.
pub fn codex_mcp_override() -> String {
    let variables: Vec<_> = CREW_CLAIM_VARIABLES.iter().chain(&DAEMON_VARIABLES).map(|name| format!("{name:?}")).collect();
    format!(
        "mcp_servers.{CREW_MCP_SERVER}={{command=\"flotilla\",args=[\"mcp\"],env_vars=[{}],default_tools_approval_mode=\"prompt\"}}",
        variables.join(",")
    )
}

/// Where an administrator gives Claude Code its only MCP servers. It exits at startup when it is
/// given another beside them: https://code.claude.com/docs/en/managed-mcp
pub const CLAUDE_MANAGED_MCP_PATHS: [&str; 2] =
    ["/etc/claude-code/managed-mcp.json", "/Library/Application Support/ClaudeCode/managed-mcp.json"];
