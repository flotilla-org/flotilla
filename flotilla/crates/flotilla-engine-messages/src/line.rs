//! The one line the `inbox` table shows of a message (`flotilla/docs/tables.md`, "The inbox"):
//! what is asked, or why the crew stopped. It reads back what flotilla itself wrote around a
//! crew's words, so that no client has to.

use flotilla_resources::{
    attentions,
    stall_evidence::{self, REQUEST},
};

/// How much of a line is shown.
const LINE_CHARS: usize = 120;

/// Why a crew stopped.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stop<'a> {
    /// In its own words, or its supervisor's, or as flotilla describes what happened.
    Said(&'a str),
    /// It went idle and said nothing.
    Idle,
    /// It waits for a person at a prompt, which asks this, where that is known.
    NeedsInput(Option<&'a str>),
    SessionEnded(&'a str),
}

/// Whether `body` is an escalation of a stop, or the request to supervise one.
pub(crate) fn escalates(body: &str) -> bool {
    [REQUEST, "Escalated by ", "Escalated from "].iter().any(|opening| body.trim_start().starts_with(opening))
}

/// Why the crew stopped, of the `body` of a message about a stall.
pub(crate) fn stop(body: &str) -> Stop<'_> {
    let body = body.trim_start();
    // An escalation's first line may be its supervisor's words.
    let body = if escalates(body) { body } else { attentions::reason_of(body).trim_start() };
    let reason = match body.strip_prefix("Escalated by ").and_then(|by| by.split_once(": ")) {
        Some((_, message)) if !message.trim_start().starts_with(REQUEST) => return Stop::Said(first(message)),
        _ if escalates(body) => stall_evidence::requested(body).unwrap_or(body),
        _ => body,
    };
    let reason = stall_evidence::unrouted(first(reason));
    if let Some(asked) = stall_evidence::asked(reason) {
        return Stop::NeedsInput(asked);
    }
    if stall_evidence::went_idle(reason) {
        return Stop::Idle;
    }
    stall_evidence::session_ended(reason).map_or(Stop::Said(reason), Stop::SessionEnded)
}

/// The first line of `text` that says anything, without its heading marks.
pub(crate) fn first(text: &str) -> &str {
    text.lines().map(|line| line.trim_start_matches(['#', '>', ' ', '\t']).trim()).find(|line| !line.is_empty()).unwrap_or_default()
}

/// What `text` opens with; where flotilla wrote that as what happened to a crew, why as well.
pub(crate) fn told(text: &str) -> String {
    let (happened, reason) = (first(text), attentions::reason_of(text));
    match first(reason) {
        why if reason.len() < text.len() && !why.is_empty() => format!("{happened}: {why}"),
        _ => happened.to_owned(),
    }
}

/// `line`, cut to what is shown.
pub(crate) fn cut(line: &str) -> String {
    match line.char_indices().nth(LINE_CHARS) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(evidence: &str, rest: &str) -> String {
        format!(
            "Supervise stalled crew coder@work in convoy readopt-4300@flotilla (resource ref: convoy-1). Reason: inferred stall. \
             Evidence: {evidence}.{rest} Resume it with guidance, convert it to failed, or escalate it.\n`flotilla crew supervise`"
        )
    }

    // Behaviour: a failure's line says what failed and then why; any other message's is its opening.
    #[test]
    fn a_failures_line_says_why() {
        assert_eq!(told("Hello there failed\n\ncould not clone it\nsee the log"), "Hello there failed: could not clone it");
        assert_eq!(told("Look at this\n\nIt is odd"), "Look at this");
    }

    // Behaviour: whichever way a stop reached a reader, and with whatever flotilla said around it,
    // its line is why the crew stopped, and never who escalated it or that no supervisor took it.
    #[test]
    fn a_stops_line_is_why_the_crew_stopped() {
        let no_governor = "; no live governor for project flotilla (no matching convoy in replica view)";
        let no_crew = "; no live governor crew for project flotilla (required crew work/governor is absent)";
        let failed = "; supervisor delivery failed: the store is closed";
        let asked = "Which file? There are two; no live one";
        for (evidence, said) in [
            (asked, Stop::Said(asked)),
            ("idle", Stop::Idle),
            ("NeedsInput", Stop::NeedsInput(None)),
            ("NeedsInput: its agent asks permission for Bash: ls", Stop::NeedsInput(Some("its agent asks permission for Bash: ls"))),
            ("session dead: exited", Stop::SessionEnded("exited")),
            ("nudge delivery failed: no socket", Stop::Idle),
        ] {
            for routing in ["", no_governor, no_crew, failed, &format!("{no_governor}{no_crew}{failed}")] {
                let evidence = format!("{evidence}{routing}");
                for proposal in ["", " Proposed disposition: resume."] {
                    let request = request(&evidence, proposal);
                    for body in [
                        format!("{evidence}\n\n{request}"),
                        format!("coder in Fix the parser stopped and needs you\n\n{}\n\n{request}", stall_evidence::in_words(&evidence)),
                        format!("Escalated from coder@work in readopt-4300@flotilla:\n\n{request}"),
                        request.clone(),
                    ] {
                        assert_eq!(stop(&body), said, "{body}");
                    }
                }
            }
        }
        let escalated =
            format!("Escalated by project:flotilla/role:governor: Rebase or drop it?\nI can't tell.\n\n{}", request("idle", ""));
        assert_eq!(stop(&escalated), Stop::Said("Rebase or drop it?"));
        let escalated = format!("Escalated by project:flotilla/role:governor: The migration failed\n\n{}", request("idle", ""));
        assert_eq!(stop(&escalated), Stop::Said("The migration failed"));
        assert_eq!(stop(&format!("coder in Fix the parser stopped and needs you\n\n{escalated}")), Stop::Said("The migration failed"));
    }
}
