//! Tender.app for this account: installed from the payload when it is
//! absent or too old, and registered with its own `tenderctl`.

use std::fs::{self, File};
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::bundle::{plist_string, Bundle, Version};

/// Where Tender stands, for a person to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TenderState {
    /// Being installed or registered.
    Preparing,
    /// The person has to allow it in Login Items.
    AwaitingApproval,
    /// Registered here, or run by fleet-install's agent.
    Ready,
    Failed(String),
}

/// `tenderctl`'s exit codes (rigging/apps/macos/Tender/README.md).
const AWAITING_APPROVAL: i32 = 2;
const FLEET_INSTALLS_AGENT: i32 = 3;

/// What `tenderctl status` prints for an agent launchd runs.
const ENABLED: &str = "Tender agent: enabled";

/// Unpacks the payload archive into a directory.
pub type Unpack = fn(archive: &Path, into: &Path) -> Result<(), String>;

pub struct TenderSetup {
    bundle: Bundle,
    home: PathBuf,
    unpack: Unpack,
    state: TenderState,
}

impl TenderSetup {
    pub fn new(bundle: Bundle, home: PathBuf) -> TenderSetup {
        TenderSetup::unpacking_with(bundle, home, ditto)
    }

    pub fn unpacking_with(bundle: Bundle, home: PathBuf, unpack: Unpack) -> TenderSetup {
        TenderSetup { bundle, home, unpack, state: TenderState::Preparing }
    }

    /// Goes through it all again at the next step: `tenderctl register`
    /// shows an agent awaiting approval in Login Items once more.
    pub fn again(&mut self) {
        self.state = TenderState::Preparing;
    }

    /// Does what is left to do, and says where Tender stands: while it
    /// awaits approval that is only looking again.
    pub fn step(&mut self) -> &TenderState {
        let next = match self.state {
            TenderState::Ready => return &self.state,
            TenderState::AwaitingApproval => self.approved(),
            TenderState::Preparing | TenderState::Failed(_) => self.prepare(),
        };
        self.state = next.unwrap_or_else(TenderState::Failed);
        &self.state
    }

    fn app(&self) -> PathBuf {
        self.home.join("Applications/Tender.app")
    }

    /// The bundle an install replaced, kept until launchd has the new one:
    /// while it is there the registration is still the old bundle's.
    fn replaced(&self) -> PathBuf {
        self.home.join("Applications/.Tender.app.replaced")
    }

    fn prepare(&self) -> Result<TenderState, String> {
        // fleet-install runs this account's Tender, and there is one.
        if self.home.join("Library/LaunchAgents/work.flotilla.tender.plist").exists() {
            return Ok(TenderState::Ready);
        }
        // Held until registered: another Wheelhouse opening now waits.
        let _lock = self.lock().map_err(|error| format!("Tender's install couldn't be locked: {error}"))?;
        self.install()?;
        let replaced = self.replaced();
        let register: &[&str] = if replaced.exists() { &["register", "--replace"] } else { &["register"] };
        let output = self.tenderctl(register)?;
        let state = match output.status.code() {
            Some(0) | Some(FLEET_INSTALLS_AGENT) => TenderState::Ready,
            Some(AWAITING_APPROVAL) => TenderState::AwaitingApproval,
            _ => return Err(format!("Tender couldn't be registered: {}", said(&output))),
        };
        let _ = fs::remove_dir_all(replaced);
        Ok(state)
    }

    fn approved(&self) -> Result<TenderState, String> {
        let output = self.tenderctl(&["status"])?;
        let enabled = String::from_utf8_lossy(&output.stdout).lines().any(|line| line.trim() == ENABLED);
        Ok(if enabled { TenderState::Ready } else { TenderState::AwaitingApproval })
    }

    fn lock(&self) -> Result<File, Error> {
        let dir = self.home.join("Library/Application Support/Wheelhouse");
        fs::create_dir_all(&dir)?;
        let lock = File::create(dir.join("tender-install.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Installs the payload unless what is there is new enough. The new
    /// bundle is whole and checked before the old one moves aside.
    fn install(&self) -> Result<(), String> {
        let minimum = self.bundle.tender_minimum()?;
        let app = self.app();
        let present = present(&app)?;
        if present.is_some_and(|version| version >= minimum) {
            return Ok(());
        }
        let applications = self.home.join("Applications");
        let staging = applications.join(".Tender.app.installing");
        let failed = |error: Error| format!("Tender couldn't be installed in {}: {error}", applications.display());
        gone(&staging).map_err(failed)?;
        fs::create_dir_all(&staging).map_err(failed)?;
        let staged = staging.join("Tender.app");
        let unpacked = (self.unpack)(&self.bundle.tender_payload(), &staging).and_then(|()| {
            self::present(&staged)?
                .filter(|version| *version >= minimum)
                .ok_or_else(|| format!("Wheelhouse carries a Tender older than the {minimum} it needs"))
        });
        let moved = unpacked.and_then(|_| {
            if present.is_some() {
                gone(&self.replaced()).and_then(|()| fs::rename(&app, self.replaced())).map_err(failed)?;
            }
            fs::rename(&staged, &app).map_err(|error| {
                let _ = fs::rename(self.replaced(), &app);
                failed(error)
            })
        });
        let _ = fs::remove_dir_all(&staging);
        moved
    }

    pub(crate) fn tenderctl(&self, arguments: &[&str]) -> Result<Output, String> {
        run_tenderctl(&self.home, arguments)
    }
}

pub(crate) fn run_tenderctl(home: &Path, arguments: &[&str]) -> Result<Output, String> {
    let program = home.join("Applications/Tender.app/Contents/MacOS/tenderctl");
    Command::new(&program)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{} couldn't be run: {error}", program.display()))
}

/// What a program printed, for a person.
pub(crate) fn said(output: &Output) -> String {
    let text = [&output.stdout, &output.stderr].map(|bytes| String::from_utf8_lossy(bytes).trim().to_owned());
    match text.iter().find(|text| !text.is_empty()) {
        Some(text) => text.clone(),
        None => output.status.to_string(),
    }
}

/// The version of the Tender.app at `app`, none when nothing is there. One
/// that can't be read is an error rather than replaced: it may be newer.
fn present(app: &Path) -> Result<Option<Version>, String> {
    let plist = app.join("Contents/Info.plist");
    let text = match fs::read_to_string(&plist) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound && fs::symlink_metadata(app).is_err() => return Ok(None),
        Err(error) => return Err(format!("{} can't be read ({error}); move it to the Bin to install Tender again", app.display())),
    };
    let version = plist_string(&text, "CFBundleVersion").and_then(Version::parse);
    version.map(Some).ok_or_else(|| format!("{} gives no version; move it to the Bin to install Tender again", app.display()))
}

fn gone(path: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Without the download's quarantine: Gatekeeper checked it with Wheelhouse,
/// whose seal and notarization cover the archive.
fn ditto(archive: &Path, into: &Path) -> Result<(), String> {
    let output = Command::new("/usr/bin/ditto").args(["-x", "-k", "--noqtn"]).arg(archive).arg(into).stdin(Stdio::null()).output();
    let output = output.map_err(|error| format!("ditto couldn't be run: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("Tender couldn't be unpacked: {}", said(&output)))
    }
}
