//! The bundle this executable runs from.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// The programs beside `wheelhouse` in `Contents/MacOS`: `flotilla` and the
/// siblings it runs for the verbs a client uses, and `cleat`, which
/// `flotilla attach` runs.
pub const PROGRAMS: [&str; 6] = ["flotilla", "flotilla-table", "flotilla-tui", "flotilla-mcp", "flotilla-people", "cleat"];

/// Tender.app as an archive, so the account has one Tender.app on disk:
/// SMAppService handles several copies of an app badly
/// (developer.apple.com/forums/thread/862994).
pub const TENDER_PAYLOAD: &str = "Resources/Tender.app.zip";

const TENDER_MINIMUM_KEY: &str = "WheelhouseTenderMinimumVersion";

/// A `CFBundleVersion`: up to three numbers, a missing one being 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u64; 3]);

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let mut numbers = [0; 3];
        for (at, part) in text.trim().split('.').enumerate() {
            *numbers.get_mut(at)? = part.parse().ok()?;
        }
        Some(Version(numbers))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// The string `key` has in an XML property list, as our build scripts write
/// them.
pub(crate) fn plist_string<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let after = plist.split_once(&format!("<key>{key}</key>"))?.1.trim_start();
    Some(after.strip_prefix("<string>")?.split_once("</string>")?.0)
}

/// A Wheelhouse.app with its parts.
#[derive(Clone, Debug)]
pub struct Bundle {
    contents: PathBuf,
}

impl Bundle {
    /// The bundle `executable` runs from; none for a bare build, or for a
    /// bundle that carries no parts.
    pub fn of(executable: &Path) -> Option<Bundle> {
        let programs = executable.parent()?;
        let contents = programs.parent()?;
        let bundle = Bundle { contents: contents.to_owned() };
        (programs.ends_with("Contents/MacOS") && bundle.tender_payload().is_file()).then_some(bundle)
    }

    pub fn programs(&self) -> PathBuf {
        self.contents.join("MacOS")
    }

    pub fn tender_payload(&self) -> PathBuf {
        self.contents.join(TENDER_PAYLOAD)
    }

    /// The oldest Tender this Wheelhouse works with.
    pub fn tender_minimum(&self) -> Result<Version, String> {
        let plist = self.contents.join("Info.plist");
        let text = std::fs::read_to_string(&plist).map_err(|error| format!("{}: {error}", plist.display()))?;
        plist_string(&text, TENDER_MINIMUM_KEY)
            .and_then(Version::parse)
            .ok_or_else(|| format!("{} gives no {TENDER_MINIMUM_KEY}", plist.display()))
    }

    /// What the bundle should carry and doesn't.
    pub fn missing(&self) -> Vec<PathBuf> {
        let programs = PROGRAMS.iter().map(|name| self.programs().join(name));
        programs.chain([self.tender_payload()]).filter(|path| !path.is_file()).collect()
    }

    /// macOS runs a downloaded app that wasn't moved from a random,
    /// read-only path, which goes away when it quits: nothing may link there.
    pub fn is_translocated(&self) -> bool {
        self.contents.components().any(|part| part.as_os_str() == "AppTranslocation")
    }

    /// `path` with this bundle's programs first, so what Wheelhouse and its
    /// terminals run as `flotilla` and `cleat` are the ones it was built with,
    /// then `home`'s Tender.app's: pairing is `tender`'s to do.
    pub fn search_path(&self, path: Option<OsString>, home: &Path) -> OsString {
        let first = [self.programs(), home.join("Applications/Tender.app/Contents/MacOS")];
        let rest = path.unwrap_or_default();
        let others: Vec<_> = env::split_paths(&rest).filter(|dir| !first.contains(dir) && !dir.as_os_str().is_empty()).collect();
        env::join_paths(first.into_iter().chain(others)).unwrap_or(rest)
    }
}
