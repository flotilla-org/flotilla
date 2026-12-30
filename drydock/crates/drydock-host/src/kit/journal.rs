//! What a machine's journal says of a systemd unit that was killed. A
//! container's scope is gone once it ends, so the journal is all that is left.
use crate::module::Result;
use drydock_protocol::{EndedUnit, ProtocolError};
use std::path::Path;

/// How long before a unit's end its kill is looked for, in seconds.
const BEFORE: i64 = 60;
/// How long after it, since the manager records an end once its last process
/// is gone.
const AFTER: i64 = 5;

/// `journalctl`'s arguments for the messages of systemd-oomd and of `ended`'s
/// manager, the system's or a user's, about its end.
pub fn arguments(ended: &EndedUnit) -> Vec<String> {
    let at = ended.at.instant().timestamp();
    let unit = &ended.unit;
    let mut arguments: Vec<String> = ["--quiet", "--no-pager", "--output=cat"].map(str::to_owned).into();
    arguments.extend([format!("--since=@{}", at - BEFORE), format!("--until=@{}", at + AFTER)]);
    // `+` is or: https://www.freedesktop.org/software/systemd/man/latest/journalctl.html
    arguments.extend(["_SYSTEMD_UNIT=systemd-oomd.service".to_owned(), "+".into(), format!("UNIT={unit}")]);
    arguments.extend(["+".into(), format!("USER_UNIT={unit}")]);
    arguments
}

/// The message in `journal` that says systemd-oomd killed `unit`: its own, or
/// else the manager's result for the unit. systemd-oomd has written both
/// "Killed" and "Marked … for killing", and names other cgroups it considered.
pub fn oomd_kill(journal: &str, unit: &str) -> Option<String> {
    let killed = |line: &&str| (line.starts_with("Killed ") || line.starts_with("Marked ")) && line.contains(unit);
    let failed = format!("{unit}: Failed with result 'oom-kill'.");
    journal.lines().find(killed).or_else(|| journal.lines().find(|line| *line == failed)).map(str::to_owned)
}

/// Asks this machine's journal, through the `journalctl` at `program` or on
/// the PATH.
pub async fn read(program: Option<&Path>, ended: &EndedUnit) -> Result<Option<String>> {
    let program = program.unwrap_or(Path::new("journalctl"));
    let failed = |error: String| ProtocolError::Unavailable {
        reason: format!("{} could not be asked about {}", program.display(), ended.unit),
        retry_after: None,
        provider_error: Some(error),
    };
    let mut command = tokio::process::Command::new(program);
    command.args(arguments(ended)).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let output = command.output().await.map_err(|error| failed(error.to_string()))?;
    if !output.status.success() {
        return Err(failed(format!("{}: {}", output.status, String::from_utf8_lossy(&output.stderr))));
    }
    Ok(oomd_kill(&String::from_utf8_lossy(&output.stdout), &ended.unit))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Both of systemd-oomd's wordings are its kill, and so is the manager's
    // result where systemd-oomd's journal cannot be read; a candidate it only
    // considered, another unit's kill and another failure are not.
    #[test]
    fn only_a_kill_of_the_unit_by_systemd_oomd_is_one() {
        let unit = "docker-ab.scope";
        let killed = "Killed /crews.slice/docker-ab.scope due to memory pressure for /crews.slice being 60.51% > 50.00% for > 20s";
        let marked = "Marked /crews.slice/docker-ab.scope for killing due to memory used (62) / total (66)";
        let failed = "docker-ab.scope: Failed with result 'oom-kill'.";
        for line in [killed, marked, failed] {
            assert_eq!(oomd_kill(&format!("Considered 2 cgroups\n{line}\n"), unit).as_deref(), Some(line));
        }
        assert_eq!(oomd_kill(&format!("{failed}\n{killed}\n"), unit).as_deref(), Some(killed));
        let others = [
            "\tPath: /crews.slice/docker-ab.scope",
            "Killed /crews.slice/docker-cd.scope due to memory pressure for /crews.slice being 60.51% > 50.00%",
            "docker-ab.scope: Failed with result 'timeout'.",
            "docker-ab.scope: Consumed 3.2s CPU time.",
        ];
        assert_eq!(oomd_kill(&others.join("\n"), unit), None);
    }
}
