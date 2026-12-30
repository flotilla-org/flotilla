//! Optional command-window recording. Presentation polls aren't edits.
//! The host supplies its own commands again on replay. Never execute file text.
use super::*;
use std::{collections::VecDeque, fs::OpenOptions};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    command: String,
    tick: u64,
    // Absent keeps the prior relationship. The literal "null" withdraws.
    accepted: Option<String>,
}

pub(in crate::live) struct Edits {
    mode: Mode,
}
enum Mode {
    Record(std::fs::File, Vec<Entry>),
    Replay(VecDeque<(Entry, Option<Option<Relationship>>)>),
}

impl Edits {
    pub(in crate::live) fn open(stage: &Stage) -> Option<Self> {
        let mode = match (
            std::env::var_os("HELM_EDIT_RECORD"),
            std::env::var_os("HELM_EDIT_REPLAY"),
        ) {
            (None, None) => return None,
            (Some(path), None) => Mode::Record(
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .expect("new edit file"),
                Vec::new(),
            ),
            (None, Some(path)) => {
                assert!(
                    std::env::var_os("HELM_BINDING").is_none(),
                    "replay cannot watch a live author"
                );
                let entries: Vec<Entry> =
                    serde_json::from_reader(std::fs::File::open(path).expect("edit file"))
                        .expect("edit entries");
                let mut check = checker(stage, 8192);
                Mode::Replay(
                    entries
                        .into_iter()
                        .map(|entry| {
                            let action = entry.accepted.as_deref().map(|text| {
                                if text.trim() == "null" {
                                    None
                                } else {
                                    Some(
                                        check(text, true)
                                            .expect("invalid recorded edit")
                                            .0
                                            .relationship,
                                    )
                                }
                            });
                            (entry, action)
                        })
                        .collect(),
                )
            }
            _ => panic!("select record or replay"),
        };
        Some(Self { mode })
    }

    pub(in crate::live) fn step(
        &mut self,
        command: &str,
        tick: u64,
        offer: Option<Offer>,
    ) -> Option<Option<Relationship>> {
        match &mut self.mode {
            Mode::Record(_, entries) => {
                let accepted = offer.and_then(|o| o.change.ok().map(|c| (o.text, c)));
                let (text, action) = accepted.unzip();
                entries.push(Entry {
                    command: command.to_owned(),
                    tick,
                    accepted: text,
                });
                action.map(|candidate| candidate.map(|c| c.relationship))
            }
            Mode::Replay(queue) => {
                let (entry, action) = queue.pop_front().expect("unexpected extra command");
                assert_eq!(
                    (entry.command.as_str(), entry.tick),
                    (command, tick),
                    "edit replay diverged"
                );
                action
            }
        }
    }
    pub(in crate::live) fn finish(self) -> std::io::Result<()> {
        match self.mode {
            Mode::Record(file, entries) => serde_json::to_writer(file, &entries)?,
            Mode::Replay(queue) if !queue.is_empty() => {
                return Err(std::io::Error::other("incomplete edit replay"))
            }
            _ => {}
        }
        Ok(())
    }
}
