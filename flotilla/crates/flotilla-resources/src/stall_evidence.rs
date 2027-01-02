//! The words of stall evidence that more than one reader looks for: the stall judge writes them, and
//! the judge itself, the attentions and the inbox read them back, as the judge wrote them or as a
//! person is told them ([`in_words`]).

use std::borrow::Cow;

use crate::{StallProposedDisposition, StallReason};

const NEEDS_INPUT: &str = "NeedsInput";
const AT_PROMPT: &str = "Waiting at a prompt";
const IDLE: [&str; 2] = ["idle", "Went idle without finishing"];
const NOT_NUDGED: [&str; 2] = ["nudge delivery failed: ", "Went idle, and could not be nudged: "];
const OWN_RUNS: [&str; 2] = ["Waiting for ", "; whether they still get anywhere is not known"];
const RUNS_NOT_NUDGED: &str = "; nudge delivery failed: ";
const SESSION_ENDED: [&str; 2] = ["session dead: ", "Session ended: "];

/// What evidence ends with once no supervisor took the stall: why it came to a person.
const NO_SUPERVISOR: (&str, &str) = ("; no live ", " for project ");
/// As [`NO_SUPERVISOR`], of one whose address does not read.
const UNREADABLE_SUPERVISOR: &str = "; supervisor not reached (";
const UNDELIVERED: &str = "; supervisor delivery failed: ";
const REFUSES_TURNS: &str = "refuses its turns: ";

/// How a stall supervision request (`stall-supervision.md`) opens, and what it says before and after
/// its evidence.
pub const REQUEST: &str = "Supervise stalled crew ";
const EVIDENCE: &str = ". Evidence: ";
const AFTER_EVIDENCE: [&str; 2] = [". Proposed disposition: ", ". Resume it with guidance, convert it to failed, or escalate it."];

/// The evidence, whole, that the supervision request in `body` gives.
pub fn requested(body: &str) -> Option<&str> {
    let (_, request) = body.split_once(REQUEST)?;
    let (_, evidence) = request.split_once(EVIDENCE)?;
    let end = AFTER_EVIDENCE.iter().filter_map(|after| evidence.find(after)).min();
    Some(end.map_or_else(|| evidence.trim_end().trim_end_matches('.'), |end| &evidence[..end]))
}

/// The reason and the disposition its crew gave the stall that the supervision request in `body` is
/// about, where it gave any.
pub fn declared(body: &str) -> (Option<StallReason>, Option<StallProposedDisposition>) {
    use StallProposedDisposition::{Fail, ReduceScope, Resume};
    use StallReason::{Access, Decision, Infra, Other, Scope};
    let Some((of, rest)) = body.split_once(REQUEST).and_then(|(_, request)| request.split_once(EVIDENCE)) else { return (None, None) };
    let reason = [Infra, Scope, Decision, Access, Other].into_iter().find(|reason| of.ends_with(&format!(". Reason: {reason}")));
    let proposed = rest.split_once(AFTER_EVIDENCE[0]).map_or("", |(_, proposed)| proposed);
    (reason, [Resume, ReduceScope, Fail].into_iter().find(|disposition| proposed.starts_with(&format!("{disposition}."))))
}

/// The evidence of a crew whose agent waits for a person at a prompt, `asked` where that is known.
pub fn needs_input(asked: Option<&str>) -> String {
    asked.map_or_else(|| NEEDS_INPUT.to_owned(), |asked| format!("{NEEDS_INPUT}: {asked}"))
}

/// Whether `evidence` is [`needs_input`]'s, and what it says is asked. The message to
/// a person about it begins with it, on a line of its own.
pub fn asked(evidence: &str) -> Option<Option<&str>> {
    let line = evidence.lines().next()?;
    match line.strip_prefix(NEEDS_INPUT).or_else(|| line.strip_prefix(AT_PROMPT))? {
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

/// The evidence of a crew that has long waited for runs of its own, `runs` as their list describes them
/// (#6114).
pub fn own_runs(runs: &str) -> String {
    let [before, after] = OWN_RUNS;
    format!("{before}{runs}{after}")
}

/// Whether `evidence` is [`own_runs`]'s.
pub fn waits_for_own_runs(evidence: &str) -> bool {
    let [before, after] = OWN_RUNS;
    evidence.starts_with(before) && evidence.contains(after)
}

/// The evidence of a crew stalled with `evidence` whose nudge failed with `error`.
pub fn not_nudged(evidence: &str, error: &str) -> String {
    if waits_for_own_runs(evidence) {
        format!("{evidence}{RUNS_NOT_NUDGED}{error}")
    } else {
        format!("{}{error}", NOT_NUDGED[0])
    }
}

/// Whether `evidence` is [`not_nudged`]'s.
pub fn nudge_failed(evidence: &str) -> bool {
    evidence.starts_with(NOT_NUDGED[0]) || (waits_for_own_runs(evidence) && evidence.contains(RUNS_NOT_NUDGED))
}

/// Whether `evidence` says only that the crew went idle; that it could not be nudged is why a person
/// hears of it.
pub fn went_idle(evidence: &str) -> bool {
    IDLE.contains(&evidence) || NOT_NUDGED.iter().any(|said| evidence.starts_with(said))
}

/// Why the crew's session ended, where `evidence` is that it did.
pub fn session_ended(evidence: &str) -> Option<&str> {
    SESSION_ENDED.iter().find_map(|said| evidence.strip_prefix(said))
}

/// What evidence adds for a supervisor whose address does not read, by the reader's `error`.
pub fn unreadable_supervisor(error: &str) -> String {
    format!("{UNREADABLE_SUPERVISOR}{error})")
}

/// `evidence` without why it came to a person.
pub fn unrouted(mut evidence: &str) -> &str {
    if let Some(at) = evidence.find(UNDELIVERED) {
        evidence = &evidence[..at];
    }
    let (absent, project) = NO_SUPERVISOR;
    let last = |evidence: &str| {
        let absent = evidence.rfind(absent).filter(|at| evidence[*at..].contains(project));
        absent.max(evidence.rfind(UNREADABLE_SUPERVISOR)).filter(|_| evidence.ends_with(')'))
    };
    while let Some(at) = last(evidence) {
        evidence = &evidence[..at];
    }
    evidence.trim_end()
}

/// Whether `one` and `other`, each evidence or words a person is told it in, tell of one prompt, whoever
/// could not take either.
pub fn same_prompt(one: &str, other: &str) -> bool {
    let prompt = |told: &str| {
        let line = told.lines().next()?;
        asked(unrouted(line)).map(|asked| asked.map(str::to_owned))
    };
    prompt(one).is_some_and(|asked| prompt(other) == Some(asked))
}

/// Why the crew stopped, as a person is told it: `evidence` without who else could not take the
/// stall, its codes in words.
pub fn in_words(evidence: &str) -> Cow<'_, str> {
    let why = unrouted(evidence.trim());
    if asked(why).is_some() {
        return why.strip_prefix(NEEDS_INPUT).map_or(Cow::Borrowed(why), |asked| Cow::Owned(format!("{AT_PROMPT}{asked}")));
    }
    let [idle, went_idle] = IDLE;
    if why == idle {
        return Cow::Borrowed(went_idle);
    }
    let said = [NOT_NUDGED, SESSION_ENDED].into_iter().find_map(|[code, words]| Some(format!("{words}{}", why.strip_prefix(code)?)));
    said.map_or(Cow::Borrowed(why), Cow::Owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_back_what_its_crew_declared() {
        let request = |reason: &str, proposed: &str| {
            format!("Stopped.\n{REQUEST}a@b in convoy c. Reason: {reason}{EVIDENCE}why?.{proposed} Resume it")
        };
        let proposed = format!(" {}reduce-scope.", &AFTER_EVIDENCE[0][2..]);
        assert_eq!(declared(&request("scope", &proposed)), (Some(StallReason::Scope), Some(StallProposedDisposition::ReduceScope)));
        assert_eq!(declared(&request("inferred stall", "")), (None, None));
        assert_eq!(declared("idle"), (None, None));
    }

    #[test]
    fn evidence_reads_back_what_was_written() {
        assert_eq!(asked(&needs_input(None)), Some(None));
        assert_eq!(asked(&needs_input(Some("Bash: ls"))), Some(Some("Bash: ls")));
        assert_eq!(asked("NeedsInput; no live governor"), Some(None));
        assert_eq!(asked("NeedsInput: Bash: ls\n\nSupervise it."), Some(Some("Bash: ls")));
        assert_eq!(asked("NeedsInputs"), None);
        assert_eq!(refused(&refuses_turns("why")), Some("why"));
        assert_eq!(refused("idle"), None);
        let runs = own_runs("its own 2 shells since 2027-01-01 00:36 UTC");
        for (evidence, failed) in
            [(runs.as_str(), false), (&not_nudged(&runs, "no socket"), true), (&not_nudged("idle", "no socket"), true)]
        {
            assert_eq!(nudge_failed(evidence), failed, "{evidence}");
        }
        assert!(waits_for_own_runs(&not_nudged(&runs, "no socket")) && !went_idle(&runs) && !waits_for_own_runs("Waiting at a prompt"));
    }

    // Behaviour (#6051): a prompt is the same one whoever could not take it, and however it is told; one
    // whose question begins with another's is another.
    #[test]
    fn a_prompt_is_known_by_what_it_asks() {
        let unreadable = unreadable_supervisor("`fleet` is not a role address");
        let routing = "; no live governor for project flotilla (no matching convoy in replica view)";
        for routing in [unreadable.clone(), format!("{unreadable}{routing}"), format!("{routing}{unreadable}")] {
            assert_eq!(unrouted(&format!("which way?{routing}")), "which way?");
        }
        let prompts = ["NeedsInput", "NeedsInput: Bash: ls", "NeedsInput: Bash: ls; pwd", "NeedsInput: Bash: ls -l"];
        for one in prompts {
            for other in prompts {
                for routing in ["", routing, "; supervisor delivery failed: closed"] {
                    let held = format!("{other}{routing}");
                    assert_eq!(same_prompt(one, &held), one == other, "{one} {held}");
                    assert_eq!(same_prompt(&format!("{}\n\n{REQUEST}it", in_words(one)), &held), one == other, "{one} {held}");
                }
            }
        }
        assert!(!same_prompt("idle", "idle"));
    }

    // Behaviour: the request below the words a person is told keeps the evidence whole.
    #[test]
    fn a_request_gives_its_evidence_whole() {
        let evidence = "NeedsInput: Bash: ls; no live governor for project flotilla (no matching convoy in replica view)";
        for after in AFTER_EVIDENCE {
            let body = format!("{}\n\n{REQUEST}work/coder{EVIDENCE}{evidence}{after}", in_words(evidence));
            assert_eq!(requested(&body), Some(evidence));
        }
        assert_eq!(requested("Waiting at a prompt"), None);
    }

    // Behaviour: a person is told why a crew stopped in words, without who else could not take it, and
    // the words read back as the evidence does.
    #[test]
    fn a_person_is_told_evidence_in_words() {
        let routing = "; no live governor for project flotilla (no matching convoy in replica view)";
        for (evidence, words) in [
            ("NeedsInput", "Waiting at a prompt"),
            ("NeedsInput: Bash: ls", "Waiting at a prompt: Bash: ls"),
            ("idle", "Went idle without finishing"),
            ("nudge delivery failed: no socket", "Went idle, and could not be nudged: no socket"),
            ("session dead: exited", "Session ended: exited"),
            (
                "Waiting for its own 1 shell; whether they still get anywhere is not known",
                "Waiting for its own 1 shell; whether they still get anywhere is not known",
            ),
            ("Which file?\nThere are two.", "Which file?\nThere are two."),
        ] {
            for routing in ["", routing, "; supervisor delivery failed: closed"] {
                assert_eq!(in_words(&format!("{evidence}{routing}")), words);
            }
            assert_eq!(in_words(words), words);
            assert_eq!(
                (asked(words), went_idle(words), session_ended(words)),
                (asked(evidence), went_idle(evidence), session_ended(evidence)),
                "{words}"
            );
        }
    }
}
