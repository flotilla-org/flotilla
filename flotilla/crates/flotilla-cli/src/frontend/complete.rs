//! Completion of `convoy start` and `convoy preview` values from the daemon: what a preview of the
//! line typed so far offers for the flag at the cursor, a clashing value with its reason. With no
//! daemon to ask, or a line a preview cannot be asked of, completion offers what it offers
//! without one.
use clap::{CommandFactory, Parser};
#[cfg(unix)]
use flotilla_client::crew_verbs::Ask;
use flotilla_commands::{
    commands::convoy::ConvoyStartArgs,
    complete::{complete, value_position, CompletionItem, ValuePosition},
};
#[cfg(unix)]
use flotilla_protocol::CommandValue;
use flotilla_protocol::{ConvoyPreview, PreviewField, PreviewOption};
#[cfg(unix)]
use serde_json::Value;

use crate::cli::args::Cli;

/// The flags whose values a preview offers.
const PREVIEWED: [&str; 7] = ["workflow", "agent", "fulfilment", "account", "surface", "feature", "input"];

/// Completions for `line` at `cursor_pos`, reaching the daemon `cli` names for values it holds.
pub async fn complete_line(cli: &Cli, line: &str, cursor_pos: usize) -> Vec<CompletionItem> {
    let mut root = Cli::command();
    root.build();
    let without = complete(&root, line, cursor_pos);
    let Some(position) = value_position(&root, line, cursor_pos) else { return without };
    let starting = matches!(position.path.as_slice(), [.., convoy, verb] if convoy == "convoy" && (verb == "start" || verb == "preview"));
    if !starting {
        return without;
    }
    match daemon_values(cli, &position).await {
        Some(values) => values.into_iter().filter(|item| item.value.starts_with(&position.partial)).collect(),
        None => without,
    }
}

async fn daemon_values(cli: &Cli, position: &ValuePosition) -> Option<Vec<CompletionItem>> {
    if position.flag != "project" && !PREVIEWED.contains(&position.flag.as_str()) {
        return None;
    }
    if position.flag == "project" {
        return projects(cli).await;
    }
    let preview = preview(cli, position).await?;
    Some(offered(&preview, &position.flag))
}

/// The projects the daemon holds, each with its display name.
#[cfg(unix)]
async fn projects(cli: &Cli) -> Option<Vec<CompletionItem>> {
    let endpoint = cli.daemon_endpoint().ok()?;
    let socket = endpoint.local_endpoint()?;
    let method = super::daemon_http::Method::GET;
    let messages = super::daemon_http::request_lines(socket, method, "/tables/projects/rows", "projects").await.ok()?;
    let rows: Vec<&Value> = messages.iter().filter_map(|message| message.get("rows")?.as_array()).flatten().collect();
    Some(
        rows.into_iter()
            .filter_map(|row| {
                let name = row.get("metadata.name").and_then(Value::as_str)?;
                let display = row.get("spec.display_name").and_then(Value::as_str).map(str::to_owned);
                Some(item(name.to_owned(), display))
            })
            .collect(),
    )
}

#[cfg(not(unix))]
async fn projects(_cli: &Cli) -> Option<Vec<CompletionItem>> {
    None
}

/// The flags of a start, as `convoy start` parses them.
#[derive(Parser)]
struct StartFlags {
    #[command(flatten)]
    start: ConvoyStartArgs,
}

/// The preview of the start the line asks for, less the flag being completed, through the
/// `convoy.preview` verb: as the operator, or as the crew in its vessel.
#[cfg(unix)]
async fn preview(cli: &Cli, position: &ValuePosition) -> Option<ConvoyPreview> {
    let verb = position.before.iter().rposition(|token| token == "start" || token == "preview")?;
    let flags = StartFlags::try_parse_from(position.before[verb..].iter()).ok()?;
    let intent = flags.start.intent().ok()?;
    let ask = Ask::preview(&intent).ok()?;
    let call = ask.from(&Default::default()).ok()?;
    let invocation = call.invocation();
    let invoked = match super::verbs::crew_seat() {
        Some(_) => super::verbs::crew_invoke(cli, call.verb, &invocation).await.ok()?,
        None => {
            let endpoint = cli.daemon_endpoint().ok()?;
            let socket = endpoint.local_endpoint()?;
            let body = serde_json::to_value(&invocation).ok()?;
            let answer = super::daemon_http::post_json(socket, "/verbs/convoy.preview", &body, "convoy.preview").await.ok()?;
            serde_json::from_value(answer).ok()?
        }
    };
    match ask.value(invoked) {
        CommandValue::ConvoyPreviewed { preview } => serde_json::from_value(preview).ok(),
        _ => None,
    }
}

#[cfg(not(unix))]
async fn preview(_cli: &Cli, _position: &ValuePosition) -> Option<ConvoyPreview> {
    None
}

fn item(value: String, description: Option<String>) -> CompletionItem {
    CompletionItem { value, description }
}

/// An option offered as `value`: described by its clashes, its refusal or why it is never drawn when it has any, else by
/// `described`.
fn option_item(value: String, option: &PreviewOption, described: Option<String>) -> CompletionItem {
    let against: Vec<&str> = option
        .clashes
        .iter()
        .map(|clash| clash.reason.as_str())
        .chain(option.refused.as_deref())
        .chain(option.never_drawn.as_deref())
        .collect();
    item(value, if against.is_empty() { described } else { Some(against.join("; ")) })
}

fn fields<'a>(preview: &'a ConvoyPreview, name: &'a str) -> impl Iterator<Item = &'a PreviewField> {
    preview.fields.iter().filter(move |field| field.name == name)
}

/// What `preview` offers for `--flag`, each value once.
fn offered(preview: &ConvoyPreview, flag: &str) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = Vec::new();
    match flag {
        "workflow" => {
            for option in fields(preview, "workflow").flat_map(|field| &field.options) {
                let described = match (&option.label, &option.help) {
                    (Some(label), Some(help)) => Some(format!("{label}: {help}")),
                    (label, help) => label.clone().or_else(|| help.clone()),
                };
                items.push(option_item(option.value.clone(), option, described));
            }
        }
        "agent" => {
            for option in fields(preview, "harness").flat_map(|field| &field.options) {
                items.push(option_item(option.value.clone(), option, Some("harness".into())));
            }
            for option in fields(preview, "model").flat_map(|field| &field.options) {
                items.push(option_item(format!(":{}", option.value), option, Some("model".into())));
            }
        }
        "fulfilment" => {
            for option in fields(preview, "placement").flat_map(|field| &field.options) {
                items.push(option_item(option.value.clone(), option, option.help.clone().or_else(|| option.label.clone())));
            }
        }
        "account" => {
            for field in fields(preview, "account") {
                let role = field.role.as_deref().unwrap_or_default();
                for option in &field.options {
                    items.push(option_item(format!("{role}={}", option.value), option, None));
                }
            }
        }
        "feature" => {
            for option in fields(preview, "features").flat_map(|field| &field.options) {
                items.push(option_item(option.value.clone(), option, option.help.clone()));
            }
        }
        "surface" => {
            for option in fields(preview, "surface").flat_map(|field| &field.options) {
                items.push(option_item(option.value.clone(), option, None));
            }
        }
        "input" => {
            for field in preview.fields.iter().filter(|field| field.name.starts_with("inputs.")) {
                let name = &field.name["inputs.".len()..];
                let described = field.description.clone().or_else(|| Some(field.label.clone()));
                match field.input_type.as_deref() {
                    Some("choice") => {
                        items.extend(field.options.iter().map(|option| item(format!("{name}={}", option.value), described.clone())))
                    }
                    Some("flag") => items.extend(["true", "false"].map(|value| item(format!("{name}={value}"), described.clone()))),
                    _ => items.push(item(format!("{name}="), described)),
                }
            }
        }
        _ => {}
    }
    let mut seen = std::collections::BTreeSet::new();
    items.retain(|item| seen.insert(item.value.clone()));
    items
}
