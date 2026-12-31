//! The words of stall evidence that more than one reader looks for: the stall judge writes them, and
//! the judge itself, the attentions and the inbox read them back.

const NEEDS_INPUT: &str = "NeedsInput";
const REFUSES_TURNS: &str = "refuses its turns: ";

/// The evidence of a crew whose agent waits for a person at a prompt, `asked` where that is known.
pub fn needs_input(asked: Option<&str>) -> String {
    asked.map_or_else(|| NEEDS_INPUT.to_owned(), |asked| format!("{NEEDS_INPUT}: {asked}"))
}

/// Whether `evidence` is [`needs_input`]'s, and what it says is asked. The message to
/// a person about it begins with it, on a line of its own.
pub fn asked(evidence: &str) -> Option<Option<&str>> {
    match evidence.lines().next()?.strip_prefix(NEEDS_INPUT)? {
        "" => Some(None),
        // Why it came to a person may follow.
        rest if rest.starts_with(';') => Some(None),
        rest => rest.strip_prefix(": ").map(Some),
    }
}

/// The evidence of a crew that keeps refusing the turns offered it, for the reason `why`.
pub fn refuses_turns(why: &str) -> String {
    format!("{REFUSES_TURNS}{why}")
}

/// Why, where `evidence` is [`refuses_turns`]'s.
pub fn refused(evidence: &str) -> Option<&str> {
    evidence.strip_prefix(REFUSES_TURNS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_reads_back_what_was_written() {
        assert_eq!(asked(&needs_input(None)), Some(None));
        assert_eq!(asked(&needs_input(Some("Bash: ls"))), Some(Some("Bash: ls")));
        assert_eq!(asked("NeedsInput; no live governor"), Some(None));
        assert_eq!(asked("NeedsInput: Bash: ls\n\nSupervise it."), Some(Some("Bash: ls")));
        assert_eq!(asked("NeedsInputs"), None);
        assert_eq!(refused(&refuses_turns("why")), Some("why"));
        assert_eq!(refused("idle"), None);
    }
}
