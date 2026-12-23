//! The `authorized_keys` line for a key that can only open Tender.

use base64::{Engine, engine::general_purpose::STANDARD};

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

/// A key blob is length-prefixed fields to its very end, the first of them its
/// type, so one cut short in a paste is refused here. sshd would only skip it.
fn well_formed(kind: &str, blob: &str) -> bool {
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
