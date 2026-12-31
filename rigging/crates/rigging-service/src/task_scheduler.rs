//! Windows: a Task Scheduler task that runs while this account is logged on.

use std::{fs, path::PathBuf};

use crate::{Installed, Manager, Program, Service, Status, between, xml_escape, xml_unescape};

/// Runs a console program with no window. A task's console program otherwise
/// opens one, and a task's `Hidden` hides only its entry in Task Scheduler.
const CONHOST: &str = r"%SystemRoot%\System32\conhost.exe";
const HEADLESS: &str = "--headless ";

pub(crate) fn task_name(service: &Service, sid: &str) -> String {
    format!("{}-{sid}", service.task)
}

impl Manager {
    async fn powershell(&self, script: &str) -> Result<String, String> {
        // Paths come back whole only in UTF-8.
        let script = format!("$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); {script}");
        let output = self.call("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &script]).await?;
        output.into_result("powershell.exe")
    }

    /// The task's state and definition, if there is one.
    async fn task(&self, name: &str) -> Result<Option<(String, String)>, String> {
        // schtasks says the state in the system's language, and fails alike
        // for no task and for one it may not read. Get-ScheduledTask fails if
        // what it is asked for is not there, so it is asked for everything.
        let answer = self
            .powershell(&format!(
                "$task = Get-ScheduledTask | Where-Object {{ $_.TaskPath -eq '\\' -and $_.TaskName -eq {name} }}; if ($task) {{ [string]$task.State; \
                 Export-ScheduledTask -TaskPath '\\' -TaskName {name} }}",
                name = literal(name)
            ))
            .await?;
        Ok(answer.trim_start().split_once('\n').map(|(state, xml)| (state.trim().to_owned(), xml.to_owned())))
    }

    pub(crate) async fn task_status(&self, service: &Service, sid: &str) -> Result<Status, String> {
        let name = task_name(service, sid);
        let Some((state, xml)) = self.task(&name).await? else { return Ok(Status::absent()) };
        let element = |name: &str| element(&xml, name);
        let program = match (element("Command"), element("Arguments")) {
            (Some(command), Some(arguments)) if command == CONHOST => {
                arguments.strip_prefix(HEADLESS).and_then(|line| between(line, "\"", "\"")).map(str::to_owned)
            }
            (command, _) => command,
        };
        Ok(Status {
            installed: if element("Source").is_some_and(|source| source == service.mark()) { Installed::Yes } else { Installed::ByAnother },
            definition: Some(format!("the task {name}")),
            running: state == "Running",
            state: Some(state),
            pid: None,
            program: program.map(PathBuf::from),
        })
    }

    pub(crate) async fn task_install(
        &self,
        service: &Service,
        program: &Program,
        path: &str,
        sid: &str,
        before: &Status,
    ) -> Result<(), String> {
        self.account_has(&program.environment).await?;
        let name = task_name(service, sid);
        let xml = definition(service, program, path, sid);
        // Task Scheduler rewrites a definition its own way, so what it runs is
        // compared, not the whole. Replacing a task does not stop its program.
        let runs = |xml: &str| ["Arguments", "Documentation"].map(|name| element(xml, name));
        if before.running && self.task(&name).await?.is_none_or(|(_, held)| runs(&held) != runs(&xml)) {
            self.task_stop(service, &name).await?;
        }
        // Closed before schtasks opens it, as Windows shares no file held for writing.
        let file =
            tempfile::Builder::new().suffix(".xml").tempfile().map_err(|error| format!("a temporary file: {error}"))?.into_temp_path();
        let utf16: Vec<u8> = "\u{feff}".encode_utf16().chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
        fs::write(&file, utf16).map_err(|error| format!("{}: {error}", file.display()))?;
        self.ask("schtasks.exe", &["/Create", "/TN", &name, "/XML", &file.to_string_lossy(), "/F"]).await?;
        if !self.task_status(service, sid).await?.running {
            self.ask("schtasks.exe", &["/Run", "/TN", &name]).await?;
        }
        Ok(())
    }

    pub(crate) async fn task_uninstall(&self, service: &Service, sid: &str, before: &Status) -> Result<(), String> {
        let name = task_name(service, sid);
        if before.running {
            self.task_stop(service, &name).await?;
        }
        self.ask("schtasks.exe", &["/Delete", "/TN", &name, "/F"]).await?;
        Ok(())
    }

    /// Disabled first, or its next minute would start it again.
    async fn task_stop(&self, service: &Service, name: &str) -> Result<(), String> {
        self.ask("schtasks.exe", &["/Change", "/TN", name, "/DISABLE"]).await?;
        self.ask("schtasks.exe", &["/End", "/TN", name]).await?;
        if self.until(service, |status| !status.running).await? { Ok(()) } else { Err(format!("the task {name} did not stop")) }
    }

    /// Fails unless the account's own variables, which are all a task gets,
    /// hold these.
    async fn account_has(&self, environment: &[(String, String)]) -> Result<(), String> {
        for (name, value) in environment {
            let quoted = literal(name);
            let held = self
                .powershell(&format!(
                    "$value = [Environment]::GetEnvironmentVariable({quoted}, 'User'); if (-not $value) {{ $value = \
                     [Environment]::GetEnvironmentVariable({quoted}, 'Machine') }}; $value"
                ))
                .await?;
            if held.trim_end_matches(['\r', '\n']) != value {
                return Err(format!(
                    "a logon task gets only the account's own variables, and {name} is {value} in this shell alone. Set it for the account \
                     with `setx {name} \"{value}\"`, or unset it here"
                ));
            }
        }
        Ok(())
    }
}

fn element(xml: &str, name: &str) -> Option<String> {
    between(xml, &format!("<{name}>"), &format!("</{name}>")).map(xml_unescape)
}

/// A PowerShell string of exactly `value`.
fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// One argument as Windows programs split their command line.
fn quote(arg: &str) -> String {
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        // Backslashes are literal except before a quote, where each is doubled.
        if c == '"' {
            quoted.push_str(&"\\".repeat(backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        quoted.push(c);
    }
    quoted.push_str(&"\\".repeat(backslashes));
    quoted.push('"');
    quoted
}

/// Task Scheduler restarts a task that could not start, but not one whose
/// program ends, whatever its exit code. So a second trigger starts it every
/// minute, which does nothing while it runs. Both triggers name this account:
/// a task for anyone's logon needs an administrator.
pub(crate) fn definition(service: &Service, program: &Program, path: &str, sid: &str) -> String {
    let arguments: String = program.args.iter().map(|arg| format!(" {}", quote(arg))).collect();
    // The task cannot set these; writing them down tells a later install
    // whether what runs was started with others.
    let environment: Vec<_> = program.environment.iter().map(|(name, value)| format!("{name}={value}")).collect();
    let documentation = if environment.is_empty() {
        String::new()
    } else {
        format!("\n    <Documentation>The account's {}</Documentation>", xml_escape(&environment.join("; ")))
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Source>{mark}</Source>
    <Description>{description}. `{command} uninstall` removes this task.</Description>{documentation}
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{sid}</UserId>
    </LogonTrigger>
    <TimeTrigger>
      <Enabled>true</Enabled>
      <StartBoundary>2020-01-01T00:00:00</StartBoundary>
      <Repetition>
        <Interval>PT1M</Interval>
        <StopAtDurationEnd>false</StopAtDurationEnd>
      </Repetition>
    </TimeTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{CONHOST}</Command>
      <Arguments>{line}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        mark = xml_escape(&service.mark()),
        description = xml_escape(service.description),
        command = xml_escape(service.command),
        line = xml_escape(&format!("{HEADLESS}{}{arguments}", quote(path))),
    )
}
