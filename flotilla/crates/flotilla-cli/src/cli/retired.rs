//! The names `flotilla resource` gave up (#5274), each refused with the command to run now. Nothing
//! here runs the new command: a script that uses an old name finds out before it has done anything.

use std::ffi::OsString;

use clap::Parser;
use flotilla_protocol::arg::shell_quote;

/// The table each kind the resource API served has its records in.
const KIND_TABLES: &[&str] = &[
    "access_delivery",
    "account_binding",
    "account_provision",
    "artifact",
    "change_request",
    "checkout",
    "clone",
    "convoy",
    "convoy_ensure",
    "credential_grant",
    "credential_spec",
    "crew_defaults",
    "dispatch_weights",
    "environment",
    "fleet_designation",
    "forge",
    "fulfilment_kind",
    "host",
    "image_build",
    "image_layer",
    "issue",
    "manifest_root",
    "message",
    "project",
    "repository",
    "terminal_session",
    "vessel",
    "workflow_template",
];

/// What the old commands took.
#[derive(Parser)]
#[command(no_binary_name = true, disable_help_flag = true)]
struct Old {
    operands: Vec<String>,
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    replica: Option<String>,
    #[arg(long)]
    namespace: Option<String>,
    #[arg(short, long)]
    file: Option<String>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    from_cursor: Option<String>,
    #[arg(long)]
    include_replicas: bool,
    #[arg(long)]
    local_only: bool,
    #[arg(long)]
    json: bool,
}

/// Why `flotilla resource <args>` is refused, and what to run. The command it names keeps what was
/// typed; words the old command would itself have refused are left out.
pub fn refusal(args: &[OsString]) -> String {
    let mut words = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    let verb = words.next().unwrap_or_default();
    let old = Old::try_parse_from(words).unwrap_or_else(|_| Old::parse_from([""; 0]));
    let instead = match (verb.as_str(), &old.replica, &old.host) {
        // Without the flag, the same words delete the record itself at its home.
        ("delete", Some(home), _) => format!(
            "one replica is no longer deleted alone; to remove every record this host holds of a home that is gone, run `{}`",
            command(&["fleet", "forget-home", home], &[])
        ),
        ("apply" | "sync" | "adopt" | "explain" | "delete", _, _) => format!("run `{}`", old.renamed(&["manifest", &verb], &old.host)),
        ("reconcile-now", _, _) => format!("run `{}`", old.renamed(&["reconcile"], &None)),
        ("remove-remote", _, Some(host)) => format!("run `{}`", old.renamed(&["host", host, "repo", "remove-remote"], &None)),
        ("remove-remote", _, None) => format!("run `{}`", old.renamed(&["repo", "remove-remote"], &None)),
        ("list" | "get" | "watch", _, _) => old.table(),
        ("patch-status" | "dedup-sweep", _, _) => "nothing replaces it".to_owned(),
        _ => return format!("unrecognized subcommand '{verb}': `flotilla resource` has only `validate`"),
    };
    format!("`flotilla resource {verb}` is gone: {instead}")
}

impl Old {
    /// The new command, `verb`, over the same operands and options.
    fn renamed(&self, verb: &[&str], host: &Option<String>) -> String {
        let options = [("--file", &self.file), ("--namespace", &self.namespace), ("--host", host)];
        let options = options.into_iter().filter_map(|(option, value)| Some([option, value.as_deref()?])).flatten();
        let words: Vec<_> = self.operands.iter().map(String::as_str).chain(options).collect();
        command(&[verb, &words].concat(), self.json_flag())
    }

    /// The table that holds the records a read asked for.
    fn table(&self) -> String {
        let named = |kind: &String| {
            let kind = kind.to_lowercase().replace(['-', '_'], "");
            let singular = |plural: &str| Some(format!("{}y", plural.strip_suffix("ies")?));
            KIND_TABLES.iter().find(|table| {
                let table = table.replace('_', "");
                table == kind || format!("{table}s") == kind || singular(&kind).as_ref() == Some(&table)
            })
        };
        let Some(table) = self.operands.first().and_then(named) else {
            return "run `flotilla table` to list the tables, and `flotilla table NAME` for one's rows".to_owned();
        };
        let name = self.operands.get(1).or(self.name.as_ref()).map(|name| format!("resource.name=={name}"));
        let only = name.as_ref().map(|name| vec!["--where", name]).unwrap_or_default();
        format!(
            "run `{}`, whose rows are every home's, each naming its own in `resource.home`",
            command(&[&["table", table][..], &only].concat(), self.json_flag())
        )
    }

    fn json_flag(&self) -> &'static [&'static str] {
        if self.json {
            &["--json"]
        } else {
            &[]
        }
    }
}

/// `flotilla` with `words`, then `flags`, as a shell takes it.
fn command(words: &[&str], flags: &[&str]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@=,+".contains(c);
    let quoted = |word: &&str| if !word.is_empty() && word.chars().all(plain) { word.to_string() } else { shell_quote(word) };
    ["flotilla".to_owned()].into_iter().chain(words.iter().chain(flags).map(quoted)).collect::<Vec<_>>().join(" ")
}
