//! Process-exit receipts for agents hosted inside a persistent terminal shell.

use std::path::Path;

use sha2::{Digest, Sha256};

use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;

/// Each launch gets a distinct receipt, so an earlier process cannot mark a
/// replacement process as exited. Hashing also keeps the path shell-safe.
pub fn exit_receipt(crew_id: &str) -> String {
    format!(".flotilla/agent-exits/{:x}", Sha256::digest(crew_id.as_bytes()))
}

/// The parent shell records exit even when the agent cannot run its own hooks.
/// The terminal and checkout remain available for explicit or automatic resume.
pub fn monitored_command(command: &str, crew_id: &str) -> String {
    let receipt = exit_receipt(crew_id);
    let command = with_preludes(command);
    format!("(\n{command}\n)\nflotilla_agent_exit_code=$?\nmkdir -p .flotilla/agent-exits\nprintf '%s\\n' \"$flotilla_agent_exit_code\" > {receipt}")
}

/// Source image preludes in the command's shell before launching an agent or
/// checking a provide. A missing directory is valid for arbitrary images.
pub fn with_preludes(command: &str) -> String {
    format!(
        "{}\nflotilla_run_command() {{\n{command}\n}}\nflotilla_run_with_preludes flotilla_run_command \"$@\"",
        include_str!("../../../ci/crew-image/prelude.sh")
    )
}

/// Remove only this launch's receipt through its execution environment. It runs from `/`, so a
/// checkout already removed, and the receipt with it, leaves nothing to do.
pub async fn remove_exit_receipt(runner: &dyn CommandRunner, cwd: &Path, launch_id: &str) -> Result<(), String> {
    let receipt = cwd.join(exit_receipt(launch_id));
    let receipt = receipt.to_str().ok_or_else(|| format!("exit receipt path is not valid UTF-8: {}", receipt.display()))?;
    runner.run("rm", &["-f", "--", receipt], Path::new("/"), &ChannelLabel::Default).await?;
    Ok(())
}

/// The code `launch_id`'s agent left in its receipt, once it exited. The monitored shell writes it
/// before it ends, so a terminal session that has ended has it.
pub async fn read_exit_receipt(runner: &dyn CommandRunner, cwd: &Path, launch_id: &str) -> Result<Option<i32>, String> {
    let receipt = cwd.join(exit_receipt(launch_id));
    let receipt = receipt.to_str().ok_or_else(|| format!("exit receipt path is not valid UTF-8: {}", receipt.display()))?;
    let script = "if [ -e \"$1\" ]; then cat -- \"$1\"; fi";
    let read = runner.run("sh", &["-c", script, "flotilla-agent-exit", receipt], Path::new("/"), &ChannelLabel::Default).await?;
    match read.trim() {
        // A receipt under way is as good as none yet.
        "" => Ok(None),
        code => code.parse::<u8>().map(|code| Some(code.into())).map_err(|error| format!("invalid agent exit receipt: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use flotilla_provider_runtime::ProcessCommandRunner;

    // The real shell is the process boundary: exit receipts must work for both
    // successful and failed child processes, without an agent-provided hook.
    #[test]
    fn parent_records_agent_exit_and_keeps_launches_independent() {
        let cwd = tempfile::tempdir().expect("checkout");
        for code in [0, 1, 42, 130, 137] {
            let crew = format!("crew-{code}");
            let result = Command::new("sh")
                .arg("-c")
                .arg(monitored_command(&format!("exit {code}"), &crew))
                .current_dir(cwd.path())
                .status()
                .expect("shell");
            assert!(result.success(), "the parent remains usable after child failure");
            assert_eq!(std::fs::read_to_string(cwd.path().join(exit_receipt(&crew))).expect("receipt").trim(), code.to_string());
            assert!(!cwd.path().join(exit_receipt("next launch")).exists(), "an old launch cannot mark its replacement exited");
        }
    }

    // #2730: lexical preludes run in the agent's shell, exports reach it, and
    // the first failure suppresses launch while retaining output and a receipt.
    #[hegel::test]
    fn preludes_order_exports_and_failures(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Empty directories, 1..8 files created in reverse order, failure at
        // any position (including first/last), and sh/bash/zsh launch shells.
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let failing = tc.draw(gs::integers::<usize>().min_value(0).max_value(count));
        let mut shells = vec!["sh", "bash"];
        if Command::new("zsh").arg("--version").output().is_ok() {
            shells.push("zsh");
        }
        let shell = shells[tc.draw(gs::integers::<usize>().min_value(0).max_value(shells.len() - 1))];
        let cwd = tempfile::tempdir().expect("checkout");
        let preludes = cwd.path().join("preludes with spaces");
        std::fs::create_dir(&preludes).expect("preludes");
        for index in (0..count).rev() {
            let body = if index == failing {
                format!("printf 'diagnostic-{index}\\n'\nfalse\nprintf 'unreachable\\n'\n")
            } else {
                format!("export FLOTILLA_TEST_TRACE=\"${{FLOTILLA_TEST_TRACE-}}{index},\"\n")
            };
            std::fs::write(preludes.join(format!("{index:02}-step.sh")), body).expect("prelude");
        }
        let result = Command::new(shell)
            .arg("-c")
            .arg(monitored_command("printf 'agent:%s\\n' \"${FLOTILLA_TEST_TRACE-}\"", "prelude-test"))
            .env("FLOTILLA_PRELUDE_DIR", &preludes)
            .env_remove("FLOTILLA_TEST_TRACE")
            .current_dir(cwd.path())
            .output()
            .expect("launch shell");
        let stdout = String::from_utf8(result.stdout).expect("stdout");
        let stderr = String::from_utf8(result.stderr).expect("stderr");
        let receipt = std::fs::read_to_string(cwd.path().join(exit_receipt("prelude-test"))).expect("receipt");
        if failing < count {
            assert_eq!(stdout, format!("diagnostic-{failing}\n"));
            assert!(stderr.contains(&format!("{failing:02}-step.sh (exit 1)")), "{stderr}");
            assert_eq!(receipt.trim(), "1");
        } else {
            let trace = (0..count).map(|index| format!("{index},")).collect::<String>();
            assert_eq!(stdout, format!("agent:{trace}\n"));
            assert_eq!(receipt.trim(), "0");
        }
    }

    // An image whose prelude directory a non-root UID cannot traverse refuses
    // the launch instead of silently running without its preludes.
    #[test]
    fn unsearchable_prelude_directory_refuses_launch() {
        use std::os::unix::fs::PermissionsExt;
        let uid = Command::new("id").arg("-u").output().expect("id");
        if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
            return; // root bypasses directory permissions
        }
        let cwd = tempfile::tempdir().expect("checkout");
        let parent = cwd.path().join("etc-flotilla");
        let preludes = parent.join("prelude.d");
        std::fs::create_dir_all(&preludes).expect("preludes");
        std::fs::write(preludes.join("40-step.sh"), "export FLOTILLA_TEST_TRACE=ran\n").expect("prelude");
        // Restore searchable modes even when an assertion fails, so the tempdir can be removed.
        struct Restore<'a>(&'a [&'a std::path::Path]);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                for dir in self.0 {
                    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
        let _restore = Restore(&[parent.as_path(), preludes.as_path()]);
        for (dir, mode) in [(&preludes, 0o644), (&parent, 0o644)] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).expect("chmod");
            let result = Command::new("sh")
                .arg("-c")
                .arg(monitored_command("printf 'agent:%s\\n' \"${FLOTILLA_TEST_TRACE-}\"", "prelude-test"))
                .env("FLOTILLA_PRELUDE_DIR", &preludes)
                .env_remove("FLOTILLA_TEST_TRACE")
                .current_dir(cwd.path())
                .output()
                .expect("launch shell");
            let stderr = String::from_utf8(result.stderr).expect("stderr");
            assert_eq!(String::from_utf8(result.stdout).expect("stdout"), "", "{}", dir.display());
            assert!(stderr.contains("Flotilla prelude directory is not readable or searchable"), "{stderr}");
            let receipt = std::fs::read_to_string(cwd.path().join(exit_receipt("prelude-test"))).expect("receipt");
            assert_eq!(receipt.trim(), "1");
        }
    }

    // Behaviour: a launch's exit is read from its own receipt alone, as its shell wrote it: none before
    // it ends, though another's says otherwise, and one that is no exit code is an error, never none.
    // Removing one leaves the others, and removing it again does nothing.
    #[tokio::test]
    async fn a_launchs_exit_is_read_from_its_own_receipt() {
        let cwd = tempfile::tempdir().expect("checkout with spaces");
        let read = async |launch: &str| read_exit_receipt(&ProcessCommandRunner, cwd.path(), launch).await;
        assert_eq!(read("old").await, Ok(None), "no receipt has been written here");
        for (launch, code) in [("old", 130), ("ended well", 0)] {
            let shell = monitored_command(&format!("exit {code}"), launch);
            Command::new("sh").args(["-c", &shell]).current_dir(cwd.path()).status().expect("launch shell");
            assert_eq!(read(launch).await, Ok(Some(code)));
        }
        assert_eq!(read("replacement").await, Ok(None));
        for corrupt in ["invalid\nreceipt\n", "-\n", "300\n"] {
            std::fs::write(cwd.path().join(exit_receipt("replacement")), corrupt).expect("corrupt receipt");
            assert!(read("replacement").await.is_err(), "{corrupt:?}");
        }
        for _ in 0..2 {
            remove_exit_receipt(&ProcessCommandRunner, cwd.path(), "old").await.expect("removed");
            assert_eq!((read("old").await, read("ended well").await), (Ok(None), Ok(Some(0))));
        }
    }
}
