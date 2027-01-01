//! The `authorized_keys` line for a key that can only open Tender, and the
//! lines that joining by invite keeps in that file.

use std::{
    env::{consts::EXE_SUFFIX, current_exe, split_paths},
    fs::{self, DirBuilder},
    io,
    path::{Path, PathBuf},
};
#[cfg(unix)]
use std::{
    fs::metadata,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use rigging_process::{
    EnvVars,
    atomic_write::{Durability, write_atomic},
};

use crate::Fingerprint;

/// `restrict,command="…" <key> <whose>`: sshd runs `command` whatever the
/// key's holder asks for, and refuses a terminal, a TCP or socket forward, an
/// agent and X11, along with any restriction OpenSSH adds later.
///
/// `key` is one OpenSSH public key line. Whose it is comes from `name`, else
/// from the key's own comment, and is only for people to read.
pub fn line(key: &str, name: Option<&str>, command: &str) -> Result<String, String> {
    let mut fields = key.trim().splitn(3, [' ', '\t']);
    let (kind, blob) = (fields.next().unwrap_or_default(), fields.next().unwrap_or_default());
    // Options before the key would lift the restrictions, and never belong to
    // a public key someone sends.
    if !well_formed(kind, blob) {
        return Err("not an OpenSSH public key: expected one line such as `ssh-ed25519 AAAA… whose`".into());
    }
    let name = name.or(fields.next()).map(str::trim).filter(|name| !name.is_empty()).ok_or("say whose key it is with --name")?;
    if name.chars().any(char::is_control) || command.chars().any(char::is_control) {
        return Err("a name or path with a line break or control character cannot go on the line".into());
    }
    Ok(format!("restrict,command=\"{}\" {kind} {blob} {name}", command.replace('"', "\\\"")))
}

/// What sshd runs for such a key: this account's `tender bridge`. sshd's
/// environment has none of this one's, so the command carries `TENDER_ROOT`.
pub fn command(tender: &Path, env: &dyn EnvVars) -> String {
    let root = env.get("TENDER_ROOT").map(|root| format!("env TENDER_ROOT={} ", word(&root))).unwrap_or_default();
    format!("{root}{} bridge", word(&tender.to_string_lossy()))
}

/// The `tender` a service or a line in `authorized_keys` can keep naming: the one found by
/// name, such as an installer's launcher, rather than the version it runs now.
pub fn installed_tender(env: &dyn EnvVars) -> Result<PathBuf, String> {
    let name = format!("tender{EXE_SUFFIX}");
    let path = env.get("PATH").unwrap_or_default();
    let found = split_paths(&path).map(|directory| directory.join(&name)).find(|tender| tender.is_absolute() && tender.is_file());
    found.map_or_else(|| current_exe().map_err(|error| format!("this program's path: {error}")), Ok)
}

/// `value` as one shell word, quoted only where a person would.
fn word(value: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:@,".contains(c);
    if !value.is_empty() && value.chars().all(plain) { value.into() } else { quote(value) }
}

pub(crate) fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Whose a line is, which ends it: the instance it lets in, and enough of the
/// one it lets it into to tell two Tenders of one account apart. A line written
/// by hand has none and is left alone.
pub struct Tag(String);

impl Tag {
    pub fn new(fingerprint: &Fingerprint, own: &Fingerprint) -> Self {
        Self(format!(" tender:{}@{}", fingerprint.0, own.0.get(..16).unwrap_or(&own.0)))
    }

    /// [`line`], with this tag.
    pub fn line(&self, key: &str, name: &str, command: &str) -> Result<String, String> {
        Ok(format!("{}{}", line(key, Some(name), command)?, self.0))
    }
}

/// Make `lines` the ones with this tag in the file, and give back those they
/// replace. Every other line stays as it is. An error means nothing changed.
pub fn replace(file: &Path, tag: &Tag, lines: &[String]) -> io::Result<Vec<String>> {
    // A file kept elsewhere, and linked here, is replaced there.
    let file = &fs::canonicalize(file).or_else(|error| if missing(&error) { Ok(file.to_owned()) } else { Err(error) })?;
    let before = fs::read(file).or_else(|error| if missing(&error) { Ok(Vec::new()) } else { Err(error) })?;
    // Bytes, as a comment of someone else's may be in any encoding.
    let ours = |line: &&[u8]| line.starts_with(b"restrict,command=\"") && line.trim_ascii_end().ends_with(tag.0.as_bytes());
    let (replaced, mut after): (Vec<&[u8]>, Vec<&[u8]>) = before.split_inclusive(|&byte| byte == b'\n').partition(ours);
    let replaced: Vec<_> = replaced.iter().map(|line| String::from_utf8_lossy(line).trim_end().to_owned()).collect();
    if replaced == lines {
        return Ok(replaced);
    }
    let added = lines.iter().map(|line| format!("{line}\n")).collect::<String>();
    if !added.is_empty() && after.last().is_some_and(|line| !line.ends_with(b"\n")) {
        after.push(b"\n");
    }
    after.push(added.as_bytes());
    if let Some(directory) = file.parent() {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(directory)?;
    }
    #[cfg(unix)]
    let mode = metadata(file).map_or(0o600, |metadata| metadata.permissions().mode() & 0o7777);
    #[cfg(not(unix))]
    let mode = 0o600;
    // The directory is not synced: that can fail with the file already replaced.
    // Losing the change to a power cut leaves one half, which admits nobody.
    write_atomic(file, &after.concat(), Some(mode), Durability::File)?;
    Ok(replaced)
}

fn missing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

/// A key blob is length-prefixed fields to its very end, the first of them its
/// type, so one cut short in a paste is refused here. sshd would only skip it.
pub(crate) fn well_formed(kind: &str, blob: &str) -> bool {
    let supported = matches!(
        kind,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
            | "sk-ssh-ed25519@openssh.com"
            | "sk-ecdsa-sha2-nistp256@openssh.com"
    );
    let Ok(bytes) = STANDARD.decode(blob) else { return false };
    let mut rest = bytes.as_slice();
    let mut fields = Vec::new();
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let Some((field, after)) = after.split_at_checked(u32::from_be_bytes(*length) as usize) else { return false };
        fields.push(field);
        rest = after;
    }
    supported && rest.is_empty() && fields.len() > 1 && fields[0] == kind.as_bytes()
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";

    #[test]
    fn reads_as_one_plain_line() {
        assert_eq!(
            line(&format!("{KEY} james@studio\n"), None, "/home/f/.local/bin/tender bridge").as_deref(),
            Ok(format!("restrict,command=\"/home/f/.local/bin/tender bridge\" {KEY} james@studio").as_str())
        );
        assert_eq!(
            line(&format!("{KEY} x"), Some("James's Mac"), "t").as_deref(),
            Ok(format!("restrict,command=\"t\" {KEY} James's Mac").as_str())
        );
        assert!(line(KEY, None, "t").is_err(), "nobody named");
        assert!(line(&format!("{KEY}AAAA x"), None, "t").is_err(), "more after the key");
    }

    // The file may be anyone's work: other lines, no newline at its end, bytes
    // that are not UTF-8, a link to where it is really kept.
    #[cfg(unix)]
    #[test]
    fn only_the_instances_own_lines_change() {
        let directory = tempfile::tempdir().expect("directory");
        let kept = directory.path().join("kept");
        let file = directory.path().join("authorized_keys");
        std::os::unix::fs::symlink(&kept, &file).expect("link");
        let tag = |who: &str, own: &str| Tag::new(&Fingerprint(who.into()), &Fingerprint(own.into()));
        let (ada, bob, elsewhere) = (tag("aa", "cc"), tag("bb", "cc"), tag("aa", "dd"));
        let line_of = |who: &Tag, name| who.line(KEY, name, "tender bridge").expect("line");
        let other = [b"# caf\xe9\n".as_slice(), KEY.as_bytes(), b" login tender:aa@cc\n", line_of(&elsewhere, "Ada").as_bytes()].concat();
        fs::write(&kept, &other).expect("file");
        fs::set_permissions(&kept, PermissionsExt::from_mode(0o640)).expect("mode");

        assert_eq!(replace(&file, &bob, &[]).expect("nothing to remove"), Vec::<String>::new());
        assert_eq!(fs::read(&kept).expect("file"), other, "untouched");
        for (who, name) in [(&ada, "Ada tender:bb@cc"), (&bob, "Bob"), (&ada, "Ada's Mac")] {
            replace(&file, who, &[line_of(who, name)]).expect("added");
        }
        let expected = [&other, format!("\n{}\n{}\n", line_of(&bob, "Bob"), line_of(&ada, "Ada's Mac")).as_bytes()].concat();
        assert_eq!(fs::read(&kept).expect("file"), expected);
        assert_eq!(replace(&file, &ada, &[]).expect("removed"), [line_of(&ada, "Ada's Mac")]);
        replace(&file, &bob, &[]).expect("removed");
        assert_eq!(fs::read(&kept).expect("file"), [&other[..], b"\n"].concat());
        assert!(file.is_symlink());
        assert_eq!(metadata(&kept).expect("metadata").permissions().mode() & 0o777, 0o640);
    }

    // Whatever a name holds, the far shell sees it as one literal word.
    #[cfg(unix)]
    #[test]
    fn quoted_values_stay_one_shell_word() {
        for value in ["plain", "with space", "it's", "$(touch /tmp/x)", "'; rm -rf ~; '", ""] {
            let output = std::process::Command::new("sh").args(["-c", &format!("printf %s {}", quote(value))]).output().expect("sh");
            assert_eq!(String::from_utf8(output.stdout).expect("UTF-8"), value);
        }
    }

    // Whatever a key's sender or a name holds, the result is refused or is one
    // line that starts with our own restrictions and names our command alone.
    #[hegel::test]
    fn nothing_escapes_the_restrictions(tc: TestCase) {
        let comment = tc.draw(gs::text().max_size(40));
        let prefix = tc.draw(gs::sampled_from(vec!["", "command=\"sh\" ", "no-pty ", "\n", "# "]));
        let cut = tc.draw(gs::integers::<usize>().min_value(0).max_value(KEY.len()));
        let whole = tc.draw(gs::booleans());
        let key = format!("{prefix}{} {comment}", if whole { KEY } else { &KEY[..cut] });
        if let Ok(line) = line(&key, None, "tender bridge") {
            assert!(whole || cut == KEY.len(), "a cut key is refused: {key:?}");
            assert!(prefix.trim().is_empty(), "options are refused: {key:?}");
            assert!(!line.contains(['\n', '\r', '\0']), "{line:?}");
            assert!(line.starts_with(&format!("restrict,command=\"tender bridge\" {KEY} ")), "{line:?}");
        }
    }
}
