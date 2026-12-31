//! macOS: a LaunchAgent in `~/Library/LaunchAgents`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use rigging_process::atomic_write::{Durability, write_atomic};

use crate::{Installed, Manager, Program, Service, Status, between, read, same_file, xml_escape, xml_unescape};

/// `launchctl print`'s exit codes for a domain that is not there, as when the
/// account is not logged in at the screen, and for a label it does not hold.
const NOT_LOADED: [i32; 2] = [112, 113];
/// `launchctl bootout`'s exit code when the job is told to stop and has not yet.
const STILL_ENDING: i32 = 36;

pub(crate) fn plist(service: &Service, home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{}.plist", service.label))
}

pub(crate) fn log(service: &Service, home: &Path) -> PathBuf {
    home.join("Library/Logs").join(format!("{}.log", service.label))
}

fn target(service: &Service, uid: u32) -> String {
    format!("gui/{uid}/{}", service.label)
}

impl Manager {
    /// What launchd holds under the label, if anything.
    async fn launchd_job(&self, service: &Service, uid: u32) -> Result<Option<String>, String> {
        let target = target(service, uid);
        let output = self.call("launchctl", &["print", &target]).await?;
        if output.exit_code.is_some_and(|code| NOT_LOADED.contains(&code)) {
            return Ok(None);
        }
        output.into_result(&format!("launchctl print {target}")).map(Some)
    }

    pub(crate) async fn launchd_status(&self, service: &Service, home: &Path, uid: u32) -> Result<Status, String> {
        let file = plist(service, home);
        let (text, job) = (read(&file)?, self.launchd_job(service, uid).await?);
        if text.is_none() && job.is_none() {
            return Ok(Status::absent());
        }
        // The job's own properties are indented once, those of its parts more.
        let property = |name: &str| {
            job.as_deref()?.lines().find_map(|line| line.strip_prefix('\t')?.strip_prefix(name)?.strip_prefix(" = ")).map(str::trim)
        };
        // An app's own agent, such as Tender.app's, holds the label with no
        // file in LaunchAgents.
        let elsewhere = property("path").filter(|path| !same_file(Path::new(path), &file));
        let ours = elsewhere.is_none() && text.as_ref().is_some_and(|text| text.contains(&service.mark()));
        let definition = match (elsewhere, &text) {
            (Some(path), _) => path.to_owned(),
            (None, Some(_)) => file.display().to_string(),
            (None, None) => target(service, uid),
        };
        let written = || {
            let arguments = between(text.as_deref()?, "<key>ProgramArguments</key>", "</array>")?;
            between(arguments, "<string>", "</string>").map(xml_unescape)
        };
        let pid = property("pid").and_then(|pid| pid.parse().ok());
        Ok(Status {
            installed: if ours { Installed::Yes } else { Installed::ByAnother },
            definition: Some(definition),
            running: pid.is_some(),
            state: Some(property("state").unwrap_or("not loaded").to_owned()),
            pid,
            program: property("program").map(str::to_owned).or_else(written).map(PathBuf::from),
        })
    }

    pub(crate) async fn launchd_install(
        &self,
        service: &Service,
        program: &Program,
        path: &str,
        home: &Path,
        uid: u32,
        before: &Status,
    ) -> Result<(), String> {
        let (file, target) = (plist(service, home), target(service, uid));
        let text = definition(service, program, path, home);
        let changed = read(&file)?.as_ref() != Some(&text);
        if changed {
            self.launchd_unload(service, uid).await?;
            for directory in [file.parent(), log(service, home).parent()].into_iter().flatten() {
                fs::create_dir_all(directory).map_err(|error| format!("{}: {error}", directory.display()))?;
            }
            write_atomic(&file, text.as_bytes(), Some(0o644), Durability::File).map_err(|error| format!("{}: {error}", file.display()))?;
        }
        // launchd remembers a disabled label, and would not load it.
        self.ask("launchctl", &["enable", &target]).await?;
        // An old one still ending is there yet, and refuses this: better said than missed.
        if changed || self.launchd_job(service, uid).await?.is_none() {
            let loaded = self.ask("launchctl", &["bootstrap", &format!("gui/{uid}"), &file.to_string_lossy()]).await;
            loaded.map_err(|error| {
                format!(
                    "{error}\nThe agent is written. launchd loads it only while its account is logged in at the screen and once an \
                     earlier one has ended: then install again"
                )
            })?;
        } else if !before.running {
            self.ask("launchctl", &["kickstart", &target]).await?;
        }
        Ok(())
    }

    pub(crate) async fn launchd_uninstall(&self, service: &Service, home: &Path, uid: u32) -> Result<(), String> {
        self.launchd_unload(service, uid).await?;
        let file = plist(service, home);
        fs::remove_file(&file).map_err(|error| format!("{}: {error}", file.display()))
    }

    /// Has launchd stop the job and forget it.
    async fn launchd_unload(&self, service: &Service, uid: u32) -> Result<(), String> {
        if self.launchd_job(service, uid).await?.is_none() {
            return Ok(());
        }
        let target = target(service, uid);
        let output = self.call("launchctl", &["bootout", &target]).await?;
        if output.exit_code == Some(STILL_ENDING) {
            return Ok(());
        }
        output.into_result(&format!("launchctl bootout {target}")).map(drop)
    }
}

pub(crate) fn definition(service: &Service, program: &Program, path: &str, home: &Path) -> String {
    let string = |value: &str| format!("<string>{}</string>", xml_escape(value));
    let arguments: String =
        [path].into_iter().chain(program.args.iter().map(String::as_str)).map(|arg| format!("\n        {}", string(arg))).collect();
    let environment: String = program
        .environment
        .iter()
        .map(|(name, value)| format!("\n        <key>{}</key>\n        {}", xml_escape(name), string(value)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- {mark}, which replaces this file; `{command} uninstall` removes it. -->
<plist version="1.0">
<dict>
    <key>Label</key>
    {label}
    <key>ProgramArguments</key>
    <array>{arguments}
    </array>
    <key>EnvironmentVariables</key>
    <dict>{environment}
    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardOutPath</key>
    {log}
    <key>StandardErrorPath</key>
    {log}
</dict>
</plist>
"#,
        mark = service.mark(),
        command = service.command,
        label = string(service.label),
        log = string(&log(service, home).to_string_lossy()),
    )
}
