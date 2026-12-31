//! Runners that wrap another runner: each states what it changes as a [`CommandRewrite`], and the
//! one [`CommandRunner`] implementation here forwards every operation.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;

use crate::{ChannelLabel, CommandLines, CommandOutput, CommandProcess, CommandRunner};

/// A command call that a wrapper may refuse, as [`CommandRunner`]'s own defaults do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusableCall {
    SpawnLongLived,
    StreamLines,
    RunToFile,
    RunFromFile,
}

impl RefusableCall {
    /// The words [`CommandRunner`]'s default for this call refuses with.
    fn refusal(self) -> String {
        let unsupported = match self {
            Self::SpawnLongLived => "long-lived processes",
            Self::StreamLines => "line streams",
            Self::RunToFile => "binary file reads",
            Self::RunFromFile => "binary file writes",
        };
        format!("command runner does not support {unsupported}")
    }
}

/// A command a wrapper is following from its start to its result. Dropped unfinished, the
/// command was cancelled.
pub trait CommandAttempt: Send {
    /// The command's stdout, or the error where it has none, and whether it succeeded.
    fn finish(self: Box<Self>, output: &str, succeeded: bool);
}

/// What a wrapper changes about the commands sent to the runner inside it. Implementing this
/// makes a type a [`CommandRunner`]: every command goes through [`Self::rewrite`], and file and
/// path operations go to the inner runner unchanged.
#[async_trait]
pub trait CommandRewrite: Send + Sync {
    /// The calls this wrapper refuses instead of forwarding. Each wrapper has to say: one that
    /// carries credentials refuses what it has no need to run.
    const REFUSED: &'static [RefusableCall];

    fn inner(&self) -> &dyn CommandRunner;

    /// The command and arguments to run in place of `cmd` and `args`.
    async fn rewrite(&self, cmd: &str, args: &[&str]) -> Result<(String, Vec<String>), String> {
        Ok((cmd.to_owned(), args.iter().map(|arg| (*arg).to_owned()).collect()))
    }

    /// Follow a command run for its output (`run`, `run_with_timeout`, `run_output` and
    /// `run_output_with_grace`), as the caller named it.
    fn attempt(&self, _cmd: &str, _args: &[&str]) -> Option<Box<dyn CommandAttempt + '_>> {
        None
    }

    /// Whether a command is available, for [`CommandRunner::exists`]. The inner runner is asked
    /// about the command as it stands, without [`Self::rewrite`], unless the wrapper says otherwise.
    async fn available(&self, cmd: &str, args: &[&str]) -> bool {
        self.inner().exists(cmd, args).await
    }
}

async fn rewritten<R: CommandRewrite>(
    runner: &R,
    call: Option<RefusableCall>,
    cmd: &str,
    args: &[&str],
) -> Result<(String, Vec<String>), String> {
    match call {
        Some(call) if R::REFUSED.contains(&call) => Err(call.refusal()),
        _ => runner.rewrite(cmd, args).await,
    }
}

fn borrowed(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

fn finish_run(attempt: Option<Box<dyn CommandAttempt + '_>>, result: &Result<String, String>) {
    if let Some(attempt) = attempt {
        let (Ok(output) | Err(output)) = result;
        attempt.finish(output, result.is_ok());
    }
}

fn finish_output(attempt: Option<Box<dyn CommandAttempt + '_>>, result: &Result<CommandOutput, String>) {
    if let Some(attempt) = attempt {
        match result {
            Ok(output) => attempt.finish(&output.stdout, output.success()),
            Err(error) => attempt.finish(error, false),
        }
    }
}

// Clippy refuses a method left to the trait's default, which would run on the wrapper and miss
// the inner runner, so a method added to `CommandRunner` has to be forwarded here.
#[deny(clippy::missing_trait_methods)]
#[async_trait]
impl<R: CommandRewrite> CommandRunner for R {
    fn scratch_namespace(&self) -> &str {
        self.inner().scratch_namespace()
    }

    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let (command, arguments) = rewritten(self, None, cmd, args).await?;
        let attempt = self.attempt(cmd, args);
        let result = self.inner().run(&command, &borrowed(&arguments), cwd, label).await;
        finish_run(attempt, &result);
        result
    }

    async fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        timeout: Duration,
    ) -> Result<String, String> {
        let (command, arguments) = rewritten(self, None, cmd, args).await?;
        let attempt = self.attempt(cmd, args);
        let result = self.inner().run_with_timeout(&command, &borrowed(&arguments), cwd, label, timeout).await;
        finish_run(attempt, &result);
        result
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let (command, arguments) = rewritten(self, None, cmd, args).await?;
        let attempt = self.attempt(cmd, args);
        let result = self.inner().run_output(&command, &borrowed(&arguments), cwd, label).await;
        finish_output(attempt, &result);
        result
    }

    async fn run_output_with_grace(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        grace: Duration,
    ) -> Result<CommandOutput, String> {
        let (command, arguments) = rewritten(self, None, cmd, args).await?;
        let attempt = self.attempt(cmd, args);
        let result = self.inner().run_output_with_grace(&command, &borrowed(&arguments), cwd, label, grace).await;
        finish_output(attempt, &result);
        result
    }

    async fn run_output_with_env(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        env: &[(&str, &str)],
    ) -> Result<CommandOutput, String> {
        let (command, arguments) = rewritten(self, None, cmd, args).await?;
        let attempt = self.attempt(cmd, args);
        let result = self.inner().run_output_with_env(&command, &borrowed(&arguments), cwd, label, env).await;
        finish_output(attempt, &result);
        result
    }

    async fn spawn_long_lived(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
    ) -> Result<Box<dyn CommandProcess>, String> {
        let (command, arguments) = rewritten(self, Some(RefusableCall::SpawnLongLived), cmd, args).await?;
        self.inner().spawn_long_lived(&command, &borrowed(&arguments), cwd, label).await
    }

    async fn stream_lines(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<Box<dyn CommandLines>, String> {
        let (command, arguments) = rewritten(self, Some(RefusableCall::StreamLines), cmd, args).await?;
        self.inner().stream_lines(&command, &borrowed(&arguments), cwd, label).await
    }

    async fn run_with_input(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        let (command, arguments) = rewritten(self, None, cmd, args).await?;
        self.inner().run_with_input(&command, &borrowed(&arguments), cwd, label, input).await
    }

    async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, destination: &Path) -> Result<(), String> {
        let (command, arguments) = rewritten(self, Some(RefusableCall::RunToFile), cmd, args).await?;
        self.inner().run_to_file(&command, &borrowed(&arguments), cwd, destination).await
    }

    async fn run_from_file(&self, cmd: &str, args: &[&str], cwd: &Path, source: &Path) -> Result<(), String> {
        let (command, arguments) = rewritten(self, Some(RefusableCall::RunFromFile), cmd, args).await?;
        self.inner().run_from_file(&command, &borrowed(&arguments), cwd, source).await
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.available(cmd, args).await
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.inner().read_file_to(source, destination).await
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.inner().write_file_from(source, destination).await
    }

    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        self.inner().path_exists(path).await
    }

    async fn same_filesystem(&self, source: &Path, destination: &Path) -> Result<bool, String> {
        self.inner().same_filesystem(source, destination).await
    }

    async fn writable_scratch_base(&self, preferred: Option<&Path>, fallback: &Path) -> Result<PathBuf, String> {
        self.inner().writable_scratch_base(preferred, fallback).await
    }

    async fn writable_config_base(&self, preferred: Option<&Path>, fallback: &Path) -> Result<PathBuf, String> {
        self.inner().writable_config_base(preferred, fallback).await
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        self.inner().ensure_file(path, content).await
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        self.inner().write_file(path, content).await
    }

    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        self.inner().write_file_with_mode(path, content, mode).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use hegel::generators as gs;

    use super::*;

    const REFUSABLE: [RefusableCall; 3] = [RefusableCall::SpawnLongLived, RefusableCall::StreamLines, RefusableCall::RunToFile];

    /// Stands in for the process boundary: it records each operation it is given, and has every
    /// command fail to start.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<String>>);

    impl Recorder {
        fn command<T>(&self, call: &str, cmd: &str, args: &[&str]) -> Result<T, String> {
            self.0.lock().expect("record").push(format!("{call} {cmd} {}", args.join(" ")));
            Err("not started".into())
        }
        fn file<T>(&self, call: &str) -> Result<T, String> {
            self.command(call, "", &[])
        }
    }

    #[deny(clippy::missing_trait_methods)]
    #[async_trait]
    impl CommandRunner for Recorder {
        fn scratch_namespace(&self) -> &str {
            "recorder"
        }
        async fn run(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            self.command("run", cmd, args)
        }
        async fn run_with_timeout(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel, _: Duration) -> Result<String, String> {
            self.command("run_with_timeout", cmd, args)
        }
        async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
            self.command("run_output", cmd, args)
        }
        async fn run_output_with_grace(
            &self,
            cmd: &str,
            args: &[&str],
            _: &Path,
            _: &ChannelLabel,
            _: Duration,
        ) -> Result<CommandOutput, String> {
            self.command("run_output_with_grace", cmd, args)
        }
        async fn run_output_with_env(
            &self,
            cmd: &str,
            args: &[&str],
            _: &Path,
            _: &ChannelLabel,
            env: &[(&str, &str)],
        ) -> Result<CommandOutput, String> {
            assert_eq!(env, [("NAME", "value")]);
            self.command("run_output_with_env", cmd, args)
        }
        async fn spawn_long_lived(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<Box<dyn CommandProcess>, String> {
            self.command("spawn_long_lived", cmd, args)
        }
        async fn stream_lines(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<Box<dyn CommandLines>, String> {
            self.command("stream_lines", cmd, args)
        }
        async fn run_with_input(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel, _: Cow<'_, [u8]>) -> Result<String, String> {
            self.command("run_with_input", cmd, args)
        }
        async fn run_to_file(&self, cmd: &str, args: &[&str], _: &Path, _: &Path) -> Result<(), String> {
            self.command("run_to_file", cmd, args)
        }
        async fn run_from_file(&self, cmd: &str, args: &[&str], _: &Path, _: &Path) -> Result<(), String> {
            self.command("run_from_file", cmd, args)
        }
        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            self.command::<()>("exists", cmd, args).is_ok()
        }
        async fn read_file_to(&self, _: &Path, _: &Path) -> Result<(), String> {
            self.file("read_file_to")
        }
        async fn write_file_from(&self, _: &Path, _: &Path) -> Result<(), String> {
            self.file("write_file_from")
        }
        async fn path_exists(&self, _: &Path) -> Result<bool, String> {
            self.file("path_exists")
        }
        async fn same_filesystem(&self, _: &Path, _: &Path) -> Result<bool, String> {
            self.file("same_filesystem")
        }
        async fn writable_scratch_base(&self, _: Option<&Path>, _: &Path) -> Result<PathBuf, String> {
            self.file("writable_scratch_base")
        }
        async fn writable_config_base(&self, _: Option<&Path>, _: &Path) -> Result<PathBuf, String> {
            self.file("writable_config_base")
        }
        async fn ensure_file(&self, _: &Path, _: &str) -> Result<String, String> {
            self.file("ensure_file")
        }
        async fn write_file(&self, _: &Path, _: &str) -> Result<(), String> {
            self.file("write_file")
        }
        async fn write_file_with_mode(&self, _: &Path, _: &str, _: u32) -> Result<(), String> {
            self.file("write_file_with_mode")
        }
    }

    /// Puts `wrapped` in front of every command, keeps what its attempts were told, and refuses
    /// [`REFUSABLE`] when `REFUSES`.
    #[derive(Default)]
    struct Wrapper<const REFUSES: bool> {
        inner: Recorder,
        finished: Mutex<Vec<(String, bool)>>,
    }

    struct Attempt<'a>(&'a Mutex<Vec<(String, bool)>>);

    impl CommandAttempt for Attempt<'_> {
        fn finish(self: Box<Self>, output: &str, succeeded: bool) {
            self.0.lock().expect("finished").push((output.to_owned(), succeeded));
        }
    }

    #[async_trait]
    impl<const REFUSES: bool> CommandRewrite for Wrapper<REFUSES> {
        const REFUSED: &'static [RefusableCall] = if REFUSES { &REFUSABLE } else { &[] };
        fn inner(&self) -> &dyn CommandRunner {
            &self.inner
        }
        async fn rewrite(&self, cmd: &str, args: &[&str]) -> Result<(String, Vec<String>), String> {
            Ok(("wrapped".into(), std::iter::once(&cmd).chain(args).map(|word| (*word).to_owned()).collect()))
        }
        fn attempt(&self, _: &str, _: &[&str]) -> Option<Box<dyn CommandAttempt + '_>> {
            Some(Box::new(Attempt(&self.finished)))
        }
    }

    async fn call_everything(runner: &dyn CommandRunner, args: &[&str]) {
        let (root, label, wait) = (Path::new("/"), &ChannelLabel::Default, Duration::from_secs(1));
        assert_eq!(runner.scratch_namespace(), "recorder");
        runner.run("tool", args, root, label).await.expect_err("run");
        runner.run_with_timeout("tool", args, root, label, wait).await.expect_err("run_with_timeout");
        assert!(runner.run_output("tool", args, root, label).await.is_err());
        assert!(runner.run_output_with_grace("tool", args, root, label, wait).await.is_err());
        assert!(runner.run_output_with_env("tool", args, root, label, &[("NAME", "value")]).await.is_err());
        assert!(runner.spawn_long_lived("tool", args, root, label).await.is_err());
        assert!(runner.stream_lines("tool", args, root, label).await.is_err());
        runner.run_with_input("tool", args, root, label, Cow::Borrowed(b"")).await.expect_err("run_with_input");
        runner.run_to_file("tool", args, root, root).await.expect_err("run_to_file");
        runner.run_from_file("tool", args, root, root).await.expect_err("run_from_file");
        assert!(!runner.exists("tool", args).await);
        runner.read_file_to(root, root).await.expect_err("read_file_to");
        runner.write_file_from(root, root).await.expect_err("write_file_from");
        runner.path_exists(root).await.expect_err("path_exists");
        runner.same_filesystem(root, root).await.expect_err("same_filesystem");
        runner.writable_scratch_base(None, root).await.expect_err("writable_scratch_base");
        runner.writable_config_base(None, root).await.expect_err("writable_config_base");
        runner.ensure_file(root, "").await.expect_err("ensure_file");
        runner.write_file(root, "").await.expect_err("write_file");
        runner.write_file_with_mode(root, "", 0o600).await.expect_err("write_file_with_mode");
    }

    // A wrapper asks its inner runner for the same operations a caller asked it for, with every
    // command rewritten and nothing else changed. A call it refuses never reaches the inner
    // runner. A command run for its output is followed to its result. Covers every operation,
    // no arguments, empty and repeated ones.
    #[hegel::test]
    fn a_wrapper_forwards_every_operation_and_rewrites_every_command(tc: hegel::TestCase) {
        let args = tc.draw(gs::vecs(gs::sampled_from(vec!["", "a", "--flag", "two words"])).max_size(3));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime");
        let record = |runner: &Recorder| std::mem::take(&mut *runner.0.lock().expect("record"));

        let direct = Recorder::default();
        runtime.block_on(call_everything(&direct, &args));
        let expected: Vec<String> = record(&direct)
            .into_iter()
            .map(|call| if call.starts_with("exists") { call } else { call.replacen(" tool ", " wrapped tool ", 1) })
            .map(|call| if args.is_empty() { call.trim_end().to_owned() } else { call })
            .collect();
        let trimmed = |calls: Vec<String>| -> Vec<String> {
            calls.into_iter().map(|call| if args.is_empty() { call.trim_end().to_owned() } else { call }).collect()
        };

        let open = Wrapper::<false>::default();
        runtime.block_on(call_everything(&open, &args));
        assert_eq!(trimmed(record(&open.inner)), expected);
        assert_eq!(*open.finished.lock().expect("finished"), vec![("not started".to_owned(), false); 5]);

        let refusing = Wrapper::<true>::default();
        runtime.block_on(call_everything(&refusing, &args));
        let refused = ["spawn_long_lived ", "stream_lines ", "run_to_file "];
        let forwarded: Vec<String> = expected.into_iter().filter(|call| !refused.iter().any(|name| call.starts_with(name))).collect();
        assert_eq!(trimmed(record(&refusing.inner)), forwarded);
    }
}
