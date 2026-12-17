use wheelhouse_rich_text::generate::block;
pub use wheelhouse_rich_text::generate::{document, large, render, word, Choose, Seeded};

pub fn edit(c: &mut impl Choose, blocks: &mut Vec<String>) {
    let front = blocks.first().is_some_and(|b| b.starts_with("---\n"));
    let first = usize::from(front);
    let len = blocks.len();
    match c.below(6) {
        0 if len > first => {
            let at = first + c.below(len - first);
            blocks[at] = block(c);
        }
        1 if len > first => {
            let at = first + c.below(len - first);
            blocks.remove(at);
        }
        2 if len > first + 1 => {
            let from = first + c.below(len - first);
            let to = first + c.below(len - first);
            let b = blocks.remove(from);
            blocks.insert(to, b);
        }
        3 if len > first => {
            let at = first + c.below(len - first);
            let words: Vec<&str> = blocks[at].split(' ').collect();
            let i = c.below(words.len());
            let changed: String = words
                .iter()
                .enumerate()
                .map(|(j, w)| if i == j { format!("{w}{}", word(c)) } else { (*w).to_owned() })
                .collect::<Vec<_>>()
                .join(" ");
            blocks[at] = changed;
        }
        _ => {
            let at = first + c.below(len - first + 1);
            blocks.insert(at, block(c));
        }
    }
}

pub mod conversation {
    use conversation_events::{Event, ReasoningMessageContent, TextMessageContent, ToolCallArgs};
    use wheelhouse_rich_text::generate::conversation::pieces;
    pub use wheelhouse_rich_text::generate::conversation::{events, large};

    use super::Choose;

    pub fn jsonl(events: &[Event]) -> Vec<u8> {
        let mut out = vec![];
        conversation_events::write(&mut out, events).expect("a Vec takes writes");
        out
    }

    /// The same conversation with its deltas cut into more events.
    pub fn split_deltas(c: &mut impl Choose, events: &[Event]) -> Vec<Event> {
        let mut out = vec![];
        for event in events {
            match event {
                Event::TextMessageContent(e) => out.extend(
                    pieces(c, &e.delta).into_iter().map(|delta| Event::TextMessageContent(TextMessageContent { delta, ..e.clone() })),
                ),
                Event::ReasoningMessageContent(e) => out.extend(
                    pieces(c, &e.delta)
                        .into_iter()
                        .map(|delta| Event::ReasoningMessageContent(ReasoningMessageContent { delta, ..e.clone() })),
                ),
                Event::ToolCallArgs(e) => {
                    out.extend(pieces(c, &e.delta).into_iter().map(|delta| Event::ToolCallArgs(ToolCallArgs { delta, ..e.clone() })))
                }
                e => out.push(e.clone()),
            }
        }
        out
    }
}
