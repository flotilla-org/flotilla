//! What an agent's exit means while its crew is wanted running, whether it ran in a terminal or as
//! a feeder: it is relaunched whatever its status, unless its harness says it cannot work, or it is
//! the last of [`LAUNCH_EXIT_LIMIT`] launches in a row that exited before the agent did anything.

use std::cmp::Reverse;

/// How many launches in a row an agent's harness may exit from before it does anything.
pub(super) const LAUNCH_EXIT_LIMIT: usize = 3;

/// Whether the newest [`LAUNCH_EXIT_LIMIT`] of one agent's `launches`, each with its number, all
/// exited before the agent did anything, as `did_nothing` says of each. It says nothing of a launch
/// with no AgentSession: its record was archived, or an older build started it, so what it did is
/// not known, and it is not counted.
pub(super) fn exited_at_every_launch<T>(
    mut launches: Vec<(u64, T)>,
    did_nothing: impl Fn(&T) -> Result<Option<bool>, String>,
) -> Result<bool, String> {
    launches.sort_by_key(|(number, _)| Reverse(*number));
    launches.truncate(LAUNCH_EXIT_LIMIT);
    for (_, launch) in &launches {
        if did_nothing(launch)? != Some(true) {
            return Ok(false);
        }
    }
    Ok(launches.len() == LAUNCH_EXIT_LIMIT)
}

/// Why `harness`, which `exited` (as "exited with code 1") at its last allowed launch, is not
/// launched again, with the last `output` it left.
pub(super) fn gave_up(harness: &str, exited: &str, output: Option<String>) -> String {
    let output = output.map_or_else(|| "it left no output".to_owned(), |output| format!("its last output:\n{output}"));
    format!("{harness} {exited} at launch, {LAUNCH_EXIT_LIMIT} times in a row, and is not launched again; {output}")
}
