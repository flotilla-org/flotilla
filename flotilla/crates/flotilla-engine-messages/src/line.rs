//! The one line the `inbox` table shows of a message (`flotilla/docs/tables.md`, "The inbox"):
//! what is asked, or why the crew stopped. It reads back what flotilla itself wrote around a
//! crew's words, so that no client has to.

use flotilla_resources::stall_evidence;

/// How much of a line is shown.
const LINE_CHARS: usize = 120;

/// What a stall supervision request (`stall-supervision.md`) says before and after its evidence.
const EVIDENCE: &str = ". Evidence: ";
const AFTER_EVIDENCE: [&str; 2] = [". Proposed disposition: ", ". Resume it with guidance, convert it to failed, or escalate it."];
const REQUEST: &str = "Supervise stalled crew ";

/// What a stop's reason ends with once no supervisor took it: why it came to a person.
const NO_SUPERVISOR: (&str, &str) = ("; no live ", " for project ");
const UNDELIVERED: &str = "; supervisor delivery failed: ";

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
    let reason = match body.strip_prefix("Escalated by ").and_then(|by| by.split_once(": ")) {
        Some((_, message)) if !message.trim_start().starts_with(REQUEST) => return Stop::Said(first(message)),
        _ if escalates(body) => evidence(body).unwrap_or(body),
        _ => body,
    };
    let reason = unrouted(first(reason));
    if let Some(asked) = stall_evidence::asked(reason) {
        return Stop::NeedsInput(asked);
    }
    match reason {
        "idle" => Stop::Idle,
        // The crew was idle; that it could not be nudged is why a person hears of it.
        _ if reason.starts_with("nudge delivery failed: ") => Stop::Idle,
        _ => reason.strip_prefix("session dead: ").map_or(Stop::Said(reason), Stop::SessionEnded),
    }
}

fn evidence(request: &str) -> Option<&str> {
    let (_, evidence) = request.split_once(EVIDENCE)?;
    let end = AFTER_EVIDENCE.iter().filter_map(|after| evidence.find(after)).min();
    Some(end.map_or_else(|| evidence.trim_end().trim_end_matches('.'), |end| &evidence[..end]))
}

/// `reason` without why it came to a person.
fn unrouted(mut reason: &str) -> &str {
    if let Some(at) = reason.find(UNDELIVERED) {
        reason = &reason[..at];
    }
    let (absent, project) = NO_SUPERVISOR;
    while let Some(at) = reason.rfind(absent).filter(|at| reason.ends_with(')') && reason[*at..].contains(project)) {
        reason = &reason[..at];
    }
    reason.trim_end()
}

/// The first line of `text` that says anything, without its heading marks.
pub(crate) fn first(text: &str) -> &str {
    text.lines().map(|line| line.trim_start_matches(['#', '>', ' ', '\t']).trim()).find(|line| !line.is_empty()).unwrap_or_default()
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
    }
}
