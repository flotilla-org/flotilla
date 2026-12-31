//! Generic probes inside the runner execution environment.
use crate::{ChannelLabel, CommandRunner};
use std::path::{Path, PathBuf};
use tracing::warn;

pub type VersionParser = fn(&str) -> Option<String>;

/// A probe that did not finish, and why: it timed out, was killed, or could not be started or
/// reached. What it looks for is not known, which is no evidence that it is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoAnswer(pub String);

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Ask a question by running a command: its stdout when it succeeded, `None` when it ran to its end
/// and failed or its program is not there.
pub async fn ask(runner: &dyn CommandRunner, command: &str, args: &[&str]) -> Result<Option<String>, NoAnswer> {
    let asked = || std::iter::once(command).chain(args.iter().copied()).collect::<Vec<_>>().join(" ");
    match runner.run_output(command, args, Path::new("/"), &ChannelLabel::Default).await {
        Ok(output) if output.success() => Ok(Some(output.stdout)),
        Ok(output) if output.ran_to_its_end() => Ok(None),
        Ok(output) => Err(NoAnswer(output.into_result(&asked()).expect_err("a command that did not run to its end failed"))),
        Err(error) if crate::is_program_missing(command, &error) => Ok(None),
        Err(error) => Err(NoAnswer(format!("`{}`: {error}", asked()))),
    }
}

/// Resolve a command that already passed its probe to the absolute executable
/// path inside the runner's environment.
///
/// This is deliberately a second runner call, not a `which`-style lookup on
/// the daemon host: the runner may be remote or provisioned, so the daemon's
/// own `PATH` can name a different binary or none.
pub async fn resolve_binary_path(runner: &dyn CommandRunner, command: &str) -> Result<Option<PathBuf>, NoAnswer> {
    resolve_binary_path_with_marker(runner, command, "rigging-binary-discovery").await
}

/// Resolve in the runner environment, supplying the shell's `$0` marker.
/// Consumers can retain their historical argv marker so recorded fixtures replay
/// unchanged. The marker is a separate argument, never shell-interpolated.
pub async fn resolve_binary_path_with_marker(runner: &dyn CommandRunner, command: &str, marker: &str) -> Result<Option<PathBuf>, NoAnswer> {
    // Resolve inside the runner's environment: provisioned and remote runners
    // intentionally do not share the daemon process's PATH.
    let Some(output) = ask(runner, "sh", &["-c", "command -v \"$1\"", marker, command]).await? else {
        return Ok(None);
    };
    let path = PathBuf::from(output.trim());
    if path.is_absolute() {
        Ok(Some(path))
    } else {
        warn!(binary = command, resolved_path = %path.display(), "binary path resolution returned a relative path");
        Ok(None)
    }
}

/// The first token of digits containing at least one dot, such as `2.43.0`.
pub fn parse_first_dotted_version(output: &str) -> Option<String> {
    let mut start = None;
    let mut dot_count = 0;
    let mut saw_digit = false;

    for (idx, ch) in output.char_indices() {
        let Some(begin) = start else {
            if ch.is_ascii_digit() {
                start = Some(idx);
                saw_digit = true;
            }
            continue;
        };

        if ch.is_ascii_digit() {
            saw_digit = true;
            continue;
        }

        if ch == '.' {
            dot_count += 1;
            saw_digit = false;
            continue;
        }

        if dot_count > 0 && saw_digit {
            return Some(output[begin..idx].to_string());
        }

        start = if ch.is_ascii_digit() { Some(idx) } else { None };
        dot_count = 0;
        saw_digit = ch.is_ascii_digit();
    }

    if let Some(start) = start
        && dot_count > 0
        && saw_digit
    {
        return Some(output[start..].trim().to_string());
    }

    None
}
