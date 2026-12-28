//! `flotilla session-log list|read` (#4960): the session logs shipped to the fleet's stores, read
//! through the daemon. A crew reads its own convoy's.
use color_eyre::{eyre::eyre, Result};
use flotilla_client::crew_verbs::Ask;
use flotilla_protocol::{
    commands::CommandValue, output::OutputFormat, Command, CommandAction, SessionLogListing, SessionLogPage, SessionLogUnsaved,
};

use super::connection::{connect_daemon, reset_sigpipe};
use crate::cli::args::{Cli, SessionLogSubCommand};

pub async fn run_session_log_command(cli: &Cli, command: SessionLogSubCommand, format: OutputFormat) -> Result<()> {
    reset_sigpipe();
    // A crew in its vessel reads its own convoy's as verbs, as itself (#4967).
    let (ask, action) = match command {
        SessionLogSubCommand::List { convoy } => (Ask::session_logs(convoy.clone()), CommandAction::QuerySessionLogs { convoy }),
        SessionLogSubCommand::Read { thread, from } => {
            let (harness, thread) =
                thread.split_once(':').ok_or_else(|| eyre!("name the thread as `<harness>:<thread>`, as `session-log list` does"))?;
            let ask = Ask::session_log(None, harness, thread, from.as_deref());
            (ask, CommandAction::QuerySessionLog { harness: harness.to_owned(), thread: thread.to_owned(), from, convoy: None })
        }
    };
    let result = query(cli, ask, action).await?;
    match (result, format) {
        (CommandValue::SessionLogs { streams, unsaved }, OutputFormat::Json) => {
            println!("{}", serde_json::to_string_pretty(&listed(&streams, &unsaved)?)?)
        }
        (CommandValue::SessionLogs { streams, unsaved }, OutputFormat::Human) => print!("{}", listing(&streams, &unsaved)),
        (CommandValue::SessionLog(page), OutputFormat::Json) => println!("{}", serde_json::to_string_pretty(&page)?),
        (CommandValue::SessionLog(page), OutputFormat::Human) => {
            print!("{}", text(&page));
            eprintln!("{}", next(&page));
        }
        (CommandValue::Error { message }, _) => return Err(eyre!(message)),
        (other, _) => return Err(eyre!("unexpected session log response: {other:?}")),
    }
    Ok(())
}

/// The answer to `ask`, a crew's in its vessel, or to `action`, anyone else's.
async fn query(cli: &Cli, #[cfg_attr(not(unix), allow(unused_variables))] ask: Ask, action: CommandAction) -> Result<CommandValue> {
    #[cfg(unix)]
    if let Some(seat) = super::verbs::crew_seat() {
        return super::verbs::crew_ask(cli, &ask, seat).await.map_err(|error| eyre!(error));
    }
    let daemon = connect_daemon(cli).await?;
    let command = Command { node_id: None, provisioning_target: None, context_repo: None, action };
    daemon.execute_query(command, uuid::Uuid::new_v4()).await.map_err(|error| eyre!(error))
}

/// The listing as JSON: one object per thread the stores hold, as before, then one per crew whose
/// log is not being saved, which has a `reason` and none of a stored thread's fields.
fn listed(streams: &[SessionLogListing], unsaved: &[SessionLogUnsaved]) -> Result<Vec<serde_json::Value>> {
    let streams = streams.iter().map(serde_json::to_value);
    Ok(streams.chain(unsaved.iter().map(serde_json::to_value)).collect::<Result<_, _>>()?)
}

/// One line per thread under a header, its columns aligned, then one per crew whose log is not
/// being saved, saying why.
pub(crate) fn listing(streams: &[SessionLogListing], unsaved: &[SessionLogUnsaved]) -> String {
    let unsaved = unsaved.iter().map(|crew| {
        [
            format!("{}:{}", crew.harness, crew.thread),
            format!("{}/{}", crew.convoy, crew.role),
            "-".into(),
            "-".into(),
            "-".into(),
            format!("not saved: {}", crew.reason),
        ]
    });
    let rows: Vec<[String; 6]> = streams
        .iter()
        .map(|stream| {
            let seat = match (&stream.convoy, &stream.role) {
                (Some(convoy), Some(role)) => format!("{convoy}/{role}"),
                (Some(convoy), None) => convoy.clone(),
                _ => "-".into(),
            };
            [
                format!("{}:{}", stream.harness, stream.thread),
                seat,
                stream.generations.to_string(),
                stream.first.format("%Y-%m-%d %H:%M:%SZ").to_string(),
                stream.last.format("%Y-%m-%d %H:%M:%SZ").to_string(),
                if stream.closed { "closed" } else { "open" }.into(),
            ]
        })
        .chain(unsaved)
        .collect();
    let header = ["THREAD", "SEAT", "GEN", "FIRST", "LAST", "STATE"];
    let widths: Vec<usize> =
        (0..header.len()).map(|column| rows.iter().map(|row| row[column].len()).chain([header[column].len()]).max().unwrap_or(0)).collect();
    let line = |cells: Vec<&str>| {
        let padded: Vec<String> = cells.iter().zip(&widths).map(|(cell, width)| format!("{cell:<width$}")).collect();
        format!("{}\n", padded.join("  ").trim_end())
    };
    let mut out = line(header.to_vec());
    for row in &rows {
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    out
}

/// The page's transcript lines, generation after generation, as the harness wrote them.
pub(crate) fn text(page: &SessionLogPage) -> String {
    page.parts.iter().map(|part| part.text.as_str()).collect()
}

/// Where the next read starts, and whether the store held more.
pub(crate) fn next(page: &SessionLogPage) -> String {
    let more = if page.more { "more follows" } else { "the end for now" };
    format!("next: --from {} ({more})", page.next)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use flotilla_protocol::SessionLogPart;

    use super::*;

    #[test]
    fn the_listing_names_each_thread_with_its_seat_and_state() {
        let at = |minute| chrono::Utc.with_ymd_and_hms(2026, 12, 21, 2, minute, 0).unwrap();
        let streams = vec![
            SessionLogListing {
                harness: "claude-code".into(),
                thread: "19d5307c".into(),
                convoy: Some("work#3".into()),
                role: Some("coder".into()),
                generations: 2,
                first: at(5),
                last: at(40),
                closed: false,
            },
            SessionLogListing {
                harness: "codex".into(),
                thread: "01a2".into(),
                convoy: None,
                role: None,
                generations: 1,
                first: at(1),
                last: at(2),
                closed: true,
            },
        ];
        assert_eq!(
            listing(&streams, &[]),
            "THREAD                SEAT          GEN  FIRST                 LAST                  STATE\n\
             claude-code:19d5307c  work#3/coder  2    2026-12-21 02:05:00Z  2026-12-21 02:40:00Z  open\n\
             codex:01a2            -             1    2026-12-21 02:01:00Z  2026-12-21 02:02:00Z  closed\n"
        );
    }

    // #5632: a crew whose log is not being saved is listed with why, where the table was empty,
    // and as JSON beside the stored threads, whose objects are as they were.
    #[test]
    fn a_crew_whose_log_is_not_saved_is_listed_with_the_reason() {
        let unsaved = [SessionLogUnsaved {
            convoy: "work#3".into(),
            role: "coder".into(),
            harness: "claude-code".into(),
            thread: "19d5307c".into(),
            reason: "no harness version recorded".into(),
        }];
        assert_eq!(
            listing(&[], &unsaved),
            "THREAD                SEAT          GEN  FIRST  LAST  STATE\n\
             claude-code:19d5307c  work#3/coder  -    -      -     not saved: no harness version recorded\n"
        );
        let json = listed(&[], &unsaved).expect("json");
        assert_eq!(
            json,
            [serde_json::json!({
                "convoy": "work#3", "role": "coder", "harness": "claude-code", "thread": "19d5307c",
                "reason": "no harness version recorded",
            })]
        );
    }

    #[test]
    fn a_page_prints_its_lines_and_names_the_next_cursor() {
        let part = |generation, text: &str, closed| SessionLogPart {
            generation,
            launch: "s#1".into(),
            file: "projects/p/t.jsonl".into(),
            offset: 0,
            text: text.into(),
            closed,
        };
        let page = SessionLogPage {
            harness: "claude-code".into(),
            thread: "t".into(),
            from: "0.3".into(),
            next: "1.1".into(),
            more: true,
            parts: vec![part(0, "{\"a\":1}\n", true), part(1, "{\"b\":2}\n", false)],
        };
        assert_eq!(text(&page), "{\"a\":1}\n{\"b\":2}\n");
        assert_eq!(next(&page), "next: --from 1.1 (more follows)");
    }
}
