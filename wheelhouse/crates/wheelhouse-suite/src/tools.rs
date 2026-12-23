//! `~/.local/bin` links into the bundles, so a terminal runs the same
//! programs the app does.

use std::fs;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use crate::bundle::Bundle;
use crate::tender::{run_tenderctl, said};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Linked {
    Linked,
    Already,
    /// Something of someone else's is there, and was left alone.
    Refused(String),
}

/// Links `link` to `target`, a program in an app bundle. A link to the same
/// program in another bundle is repointed; any other link, and any file, is
/// someone else's.
pub fn link_tool(link: &Path, target: &Path) -> Result<Linked, Error> {
    let Some(name) = target.file_name() else { return Err(Error::from(ErrorKind::InvalidInput)) };
    match fs::read_link(link) {
        Ok(current) if current == target => return Ok(Linked::Already),
        Ok(current) if current.ends_with(Path::new("Contents/MacOS").join(name)) => {}
        Ok(current) => return Ok(Linked::Refused(format!("{} links to {}", link.display(), current.display()))),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if let Some(dir) = link.parent() {
                fs::create_dir_all(dir)?;
            }
            // Fails, rather than replaces, if something has come there since.
            return symlink(target, link).map(|()| Linked::Linked);
        }
        // InvalidInput: it isn't a link.
        Err(error) if error.kind() == ErrorKind::InvalidInput => return Ok(Linked::Refused(format!("{} is a file", link.display()))),
        Err(error) => return Err(error),
    }
    replace_link(link, target)?;
    Ok(Linked::Linked)
}

/// Links `flotilla` and `cleat`, and has Tender link its own; a line for
/// each, for a person, and whether all three are linked.
pub fn link_tools(bundle: &Bundle, home: &Path) -> (bool, String) {
    if bundle.is_translocated() {
        return (
            false,
            "Move Wheelhouse to your Applications folder and open it from there first: macOS is running it from a temporary place.".into(),
        );
    }
    let bin = home.join(".local/bin");
    let mut all = true;
    let mut lines = Vec::new();
    for name in ["flotilla", "cleat"] {
        let link = bin.join(name);
        lines.push(match link_tool(&link, &bundle.programs().join(name)) {
            Ok(Linked::Linked) => format!("Linked {}.", link.display()),
            Ok(Linked::Already) => format!("{} is linked already.", link.display()),
            Ok(Linked::Refused(why)) => {
                all = false;
                format!("Left {name} alone: {why}. Move it aside to link Wheelhouse's.")
            }
            Err(error) => {
                all = false;
                format!("{} couldn't be linked: {error}", link.display())
            }
        });
    }
    match run_tenderctl(home, &["install-command-line-tools"]) {
        Ok(output) => {
            all &= output.status.success();
            lines.push(said(&output));
        }
        Err(why) => {
            all = false;
            lines.push(format!("tender isn't linked: {why}"));
        }
    }
    lines.push("If a new terminal doesn't find them, add ~/.local/bin to your PATH.".into());
    (all, lines.join("\n"))
}

/// The longest Unix socket path macOS takes, without its terminating NUL.
const MOST_SOCKET_PATH: usize = 103;

/// Whether a socket can be reached at `path`.
pub fn is_socket_path(path: &Path) -> bool {
    path.is_absolute() && path.as_os_str().len() <= MOST_SOCKET_PATH
}

/// Makes `link`, the socket path Wheelhouse's terminals and commands were
/// given when it started, lead to `target`, or nowhere. A client connecting
/// finds either the old place or the new one.
pub fn point(link: &Path, target: Option<&Path>) -> Result<(), Error> {
    match target {
        Some(target) => replace_link(link, target),
        None => match fs::remove_file(link) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

fn replace_link(link: &Path, target: &Path) -> Result<(), Error> {
    let mut beside = link.as_os_str().to_owned();
    beside.push(".wheelhouse-new");
    let beside = PathBuf::from(beside);
    let _ = fs::remove_file(&beside);
    if let Some(dir) = link.parent() {
        fs::create_dir_all(dir)?;
    }
    symlink(target, &beside)?;
    fs::rename(&beside, link)
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> Result<(), Error> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_: &Path, _: &Path) -> Result<(), Error> {
    Err(Error::from(ErrorKind::Unsupported))
}
