//! Linux: a unit in the user's own systemd directory.

use std::{
    fs,
    path::{Path, PathBuf},
};

use rigging_process::atomic_write::{Durability, write_atomic};

use crate::{Installed, Manager, Program, Service, Status, between, read, same_file};

impl Manager {
    /// The directory this account's own units go in, as its running systemd
    /// has it: this shell's XDG_CONFIG_HOME may not be systemd's.
    async fn unit_directory(&self) -> Result<PathBuf, String> {
        let answer = self.ask("systemctl", &["--user", "show", "--property=UnitPath"]).await?;
        let paths = answer.trim().strip_prefix("UnitPath=").unwrap_or_default();
        // The account's own comes before the machine's, such as /etc/systemd/user.
        let own = paths.split_whitespace().find(|path| path.ends_with("/systemd/user"));
        own.map(PathBuf::from).ok_or_else(|| format!("systemd names no directory for this account's units: {answer:?}"))
    }

    async fn unit_file(&self, service: &Service) -> Result<PathBuf, String> {
        Ok(self.unit_directory().await?.join(format!("{}.service", service.unit)))
    }

    pub(crate) async fn systemd_status(&self, service: &Service) -> Result<Status, String> {
        let file = self.unit_file(service).await?;
        let unit = format!("{}.service", service.unit);
        let shown = self
            .ask("systemctl", &["--user", "show", &unit, "--property=LoadState,FragmentPath,ActiveState,SubState,MainPID,ExecStart"])
            .await?;
        let property = |name: &str| {
            shown.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('=')).map(str::trim).filter(|value| !value.is_empty())
        };
        let text = read(&file)?;
        let load = property("LoadState").unwrap_or("not-found");
        if text.is_none() && load == "not-found" {
            return Ok(Status::absent());
        }
        // systemd may take the unit from elsewhere: another directory, or a mask.
        let loaded = property("FragmentPath").map(Path::new);
        let elsewhere = load == "masked" || loaded.is_some_and(|loaded| !same_file(loaded, &file));
        let ours = !elsewhere && text.as_ref().is_some_and(|text| text.contains(&service.mark()));
        let definition = match loaded {
            Some(loaded) if elsewhere => loaded.display().to_string(),
            None if text.is_none() => format!("{unit} ({load})"),
            _ => file.display().to_string(),
        };
        let pid = property("MainPID").and_then(|pid| pid.parse().ok()).filter(|&pid| pid != 0);
        Ok(Status {
            installed: if ours { Installed::Yes } else { Installed::ByAnother },
            definition: Some(definition),
            running: pid.is_some(),
            state: property("ActiveState").map(|active| match property("SubState") {
                Some(sub) if sub != active => format!("{active} ({sub})"),
                _ => active.to_owned(),
            }),
            pid,
            program: property("ExecStart").and_then(|start| between(start, "path=", " ; argv[]=")).map(PathBuf::from),
        })
    }

    pub(crate) async fn systemd_install(&self, service: &Service, program: &Program, path: &str, before: &Status) -> Result<(), String> {
        let file = self.unit_file(service).await?;
        let unit = format!("{}.service", service.unit);
        let text = definition(service, program, path);
        if read(&file)?.as_ref() != Some(&text) {
            // Stopped first, so that if a later step fails, installing again
            // starts the new one rather than finding the old one running.
            if before.running {
                self.ask("systemctl", &["--user", "stop", &unit]).await?;
            }
            let failed = |error| format!("{}: {error}", file.display());
            file.parent().map_or(Ok(()), fs::create_dir_all).map_err(failed)?;
            write_atomic(&file, text.as_bytes(), Some(0o644), Durability::File).map_err(failed)?;
        }
        self.ask("systemctl", &["--user", "daemon-reload"]).await?;
        self.ask("systemctl", &["--user", "enable", &unit]).await?;
        self.ask("systemctl", &["--user", "start", &unit]).await?;
        Ok(())
    }

    pub(crate) async fn systemd_uninstall(&self, service: &Service) -> Result<(), String> {
        let file = self.unit_file(service).await?;
        self.ask("systemctl", &["--user", "disable", "--now", &format!("{}.service", service.unit)]).await?;
        fs::remove_file(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        self.ask("systemctl", &["--user", "daemon-reload"]).await?;
        Ok(())
    }
}

pub(crate) fn definition(service: &Service, program: &Program, path: &str) -> String {
    // systemd replaces no $VARIABLE in the program's path, only in its arguments.
    let arguments: String = program.args.iter().map(|arg| format!(" {}", quote(&arg.replace('$', "$$")))).collect();
    let environment: String =
        program.environment.iter().map(|(name, value)| format!("Environment={}\n", quote(&format!("{name}={value}")))).collect();
    format!(
        "# {mark}, which replaces this file; `{command} uninstall`
# removes it. Your own settings belong in `systemctl --user edit {unit}`.
[Unit]
Description={description}

[Service]
ExecStart={program}{arguments}
{environment}Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
",
        mark = service.mark(),
        command = service.command,
        unit = service.unit,
        description = service.description,
        program = quote(path),
    )
}

/// One word of a unit file, in which `%` begins a specifier.
fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', r"\\").replace('"', "\\\"").replace('%', "%%"))
}
