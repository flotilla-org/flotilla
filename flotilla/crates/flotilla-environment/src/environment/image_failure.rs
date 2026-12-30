//! Whether a failed image build is worth another try, from its exit code and output.
//!
//! `buck2/crew_image.py` compiles this file alone with `rustc`, so that CI judges a failed build as a
//! host does: it uses only the standard library.

pub const MAX_REASON_CHARS: usize = 2048;

// Status holds a bounded diagnostic, while the Artifact retains the full output.
// BuildKit's final ERROR summary follows the progress stream. Never classify
// arbitrary Dockerfile/probe output as infrastructure evidence; only recognized
// apt/curl diagnostics before that summary can override a failed RUN step.
pub fn failure_summary(stderr: &str, exit_code: Option<i32>) -> String {
    let lines = stderr.lines().filter(|line| !line.trim().is_empty()).collect::<Vec<_>>();
    // Buildx's error can take several lines: containerd puts the registry's own message on the
    // lines after its status. A step's output is indented or prefixed, so it never starts one.
    let start = lines.iter().rposition(|line| line.starts_with("ERROR: ")).unwrap_or(lines.len().saturating_sub(1));
    let tail = lines[start..].iter().map(|line| line.trim()).collect::<Vec<_>>().join(" ");
    let summary = if tail.is_empty() { format!("Docker process exited with {exit_code:?}") } else { tail };
    summary.chars().take(MAX_REASON_CHARS).collect()
}

/// Whether an HTTP response status says the server may answer the same request later.
fn transient_status(code: u16) -> bool {
    code == 429 || (500..600).contains(&code)
}

/// Whether BuildKit's lower-cased error summary reports a transient answer from a registry, to a
/// push, a pull or a token request. containerd's client writes these as `unexpected status from
/// <method> request to <url>: <status>`, `unexpected status code <url>: <status>` or `unexpected
/// status: <status>`. The status follows the first `: `, which a URL cannot contain, so digits in
/// the URL (a port, a tag) are not taken for it.
fn transient_registry_answer(summary: &str) -> bool {
    summary.split("unexpected status").skip(1).any(|answer| {
        let status = answer.split_once(": ").and_then(|(_, status)| status.split_whitespace().next()?.parse::<u16>().ok());
        status.is_some_and(transient_status)
    })
}

// Recognize tool diagnostics, not RUN command text or arbitrary output that
// happens to mention an HTTP status. BuildKit prefixes output with a step and
// elapsed seconds; raw tool output is accepted too.
fn transient_fetch_failure(line: &str) -> bool {
    let line = line.trim();
    let line = line
        .split_once(' ')
        .and_then(|(step, rest)| {
            step.strip_prefix('#')?.parse::<u32>().ok()?;
            let (elapsed, diagnostic) = rest.trim_start().split_once(' ')?;
            elapsed.parse::<f64>().ok()?;
            Some(diagnostic.trim_start())
        })
        .unwrap_or(line);
    if let Some(fetch) = line.strip_prefix("e: failed to fetch ").or_else(|| line.strip_prefix("w: failed to fetch ")) {
        // apt prints URL, then response code and reason. Numbers in the URL,
        // connection diagnostic or [IP: address port] annotation are not codes.
        let status = fetch.split_whitespace().nth(1).and_then(|word| word.parse::<u16>().ok());
        // Without a response code an apt fetch can have failed in DNS/TLS or
        // timed out. This also retries hash mismatches or persistent DNS/TLS
        // faults; the controller's attempt ceiling bounds that cost. Explicit
        // non-retryable statuses remain recipe failures.
        return status.is_none_or(transient_status);
    }
    if let Some(error) = line.strip_prefix("curl: (22) ") {
        let status = error.split_once("returned error:").and_then(|(_, code)| code.split_whitespace().next()?.parse::<u16>().ok());
        // curl (22) without a recognized retryable HTTP status stays Recipe.
        return status.is_some_and(transient_status);
    }
    line.starts_with("curl: (7)") || line.starts_with("curl: (28)")
}

/// Whether a failed build may pass if tried again: the fault was a server's, the network's or the
/// host's, not the recipe's.
pub fn is_transient(exit_code: Option<i32>, reason: &str) -> bool {
    if reason.lines().any(|line| transient_fetch_failure(&line.to_ascii_lowercase())) {
        return true;
    }
    let reason = failure_summary(reason, exit_code).to_ascii_lowercase();
    if exit_code.is_some() && exit_code != Some(137) && reason.contains("did not complete successfully") && reason.contains("exit code:") {
        return false;
    }
    let infrastructure = [
        "connection reset",
        "connection refused",
        "no space left on device",
        "temporary failure in name resolution",
        "no such host",
        "tls handshake timeout",
        "cannot connect to the docker daemon",
        "failed to connect to the docker api",
        "error during connect",
        "network is unreachable",
        "service unavailable",
        "code = unavailable",
        "unexpected eof",
        "i/o timeout",
        "context deadline exceeded",
        "http 429",
        "status code: 429",
        "429 too many requests",
    ];
    exit_code.is_none()
        || exit_code == Some(137)
        || transient_registry_answer(&reason)
        || infrastructure.iter().any(|signal| reason.contains(signal))
}
