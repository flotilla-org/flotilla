//! The names `flotilla resource` gave up (#5274), each refused with the command to run now. Nothing
//! here runs the new command: a script that uses an old name finds out before it has done anything.

use std::ffi::OsString;

use flotilla_protocol::arg::shell_quote;

/// Why `flotilla resource <args>` is refused, and what to run: the new command, over the words typed.
pub fn refusal(args: &[OsString]) -> String {
    let words: Vec<_> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
    let (verb, words) = words.split_first().map_or(("", &[][..]), |(verb, words)| (verb.as_str(), words));
    let instead = match verb {
        "apply" | "sync" | "adopt" | "explain" => format!("run `{}`", command(&["manifest", verb], words)),
        "delete" => match taken(words, "--replica") {
            // Without the flag, the same words delete the record itself at its home.
            (Some(home), _) => format!(
                "one replica is no longer deleted alone; to remove every record this host holds of a home that is gone, run `{}`",
                command(&["fleet", "forget-home", &home], &[])
            ),
            (None, _) => format!("run `{}`", command(&["manifest", "delete"], words)),
        },
        "reconcile-now" => format!("run `{}`", command(&["reconcile"], words)),
        "remove-remote" => match taken(words, "--host") {
            (Some(host), rest) => format!("run `{}`", command(&["host", &host, "repo", "remove-remote"], &rest)),
            (None, _) => format!("run `{}`", command(&["repo", "remove-remote"], words)),
        },
        "list" | "get" | "watch" => "run `flotilla table` to list the tables, and `flotilla table NAME` for one's rows".to_owned(),
        "patch-status" | "dedup-sweep" => "nothing replaces it".to_owned(),
        _ => return format!("unrecognized subcommand '{verb}': `flotilla resource` has only `validate`"),
    };
    format!("`flotilla resource {verb}` is gone: {instead}")
}

/// The value `words` give `option`, and the other words.
fn taken(words: &[String], option: &str) -> (Option<String>, Vec<String>) {
    let (mut value, mut rest, mut words) = (None, Vec::new(), words.iter());
    while let Some(word) = words.next() {
        match word.strip_prefix(option) {
            Some("") => value = words.next().cloned(),
            Some(joined) if joined.starts_with('=') => value = Some(joined[1..].to_owned()),
            _ => rest.push(word.clone()),
        }
    }
    (value, rest)
}

/// `flotilla` with `verb`, then `words`, as a shell takes it.
fn command(verb: &[&str], words: &[String]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@=,+".contains(c);
    let quoted = |word: &str| if !word.is_empty() && word.chars().all(plain) { word.to_owned() } else { shell_quote(word) };
    ["flotilla"].iter().chain(verb).copied().chain(words.iter().map(String::as_str)).map(quoted).collect::<Vec<_>>().join(" ")
}
