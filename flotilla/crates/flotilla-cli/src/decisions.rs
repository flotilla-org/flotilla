//! `convoy explain`'s rendering of a launch's decision document (#5047): every option's odds, what
//! was ruled out and why, the readings used, the pins and features, the weights version and seed.

use std::{collections::BTreeMap, fmt::Write as _};

use flotilla_protocol::{
    decisions::{AccountPace, AccountWorking, DecisionDocument, RoleDecision, Working},
    ExplainedDecisions,
};

/// The document as `convoy explain` prints it, or why it could not be read.
pub fn render(decisions: &ExplainedDecisions) -> String {
    match decisions {
        ExplainedDecisions::Kept { document } => render_document(document),
        ExplainedDecisions::Unavailable { launch, reason } => {
            format!("Decisions for launch {launch}: unavailable: {reason}. Which other options there were is not known.\n")
        }
    }
}

fn render_document(document: &DecisionDocument) -> String {
    let mut out = String::new();
    let weights = document.weights_version.as_deref().unwrap_or("none drawn from");
    let _ = writeln!(
        out,
        "Decisions for launch {} (decided {}, weights {weights}, seed {}):",
        document.launch, document.decided_at, document.seed
    );
    if document.roles.is_empty() {
        out.push_str("  Nothing was drawn.\n");
    }
    for (role, decision) in &document.roles {
        render_role(&mut out, role, decision);
    }
    out
}

fn render_role(out: &mut String, role: &str, decision: &RoleDecision) {
    let _ = writeln!(out, "  Role {role}:");
    if !decision.features.is_empty() {
        let features: Vec<String> = decision.features.iter().map(|feature| format!("{} ({})", feature.name, feature.source)).collect();
        let _ = writeln!(out, "    Features: {}", features.join(", "));
    }
    for (setting, pin) in &decision.pins {
        let _ = writeln!(out, "    Pinned {setting}: {} ({})", pin.value, pin.from);
    }
    if let Some(working) = &decision.agent {
        render_agent(out, working);
    }
    for working in &decision.accounts {
        render_account(out, working);
    }
}

/// `name p%` for each option, likeliest first, the drawn one marked.
fn odds(options: &BTreeMap<String, f64>, drawn: Option<&str>) -> String {
    let mut sorted: Vec<(&String, &f64)> = options.iter().collect();
    sorted.sort_by(|left, right| right.1.total_cmp(left.1).then_with(|| left.0.cmp(right.0)));
    sorted
        .into_iter()
        .map(|(name, p)| {
            let mark = if Some(name.as_str()) == drawn { " [drawn]" } else { "" };
            format!("{} {:.1}%{mark}", if name.is_empty() { "(default)" } else { name }, p * 100.0)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_agent(out: &mut String, working: &Working) {
    let drawn = working.drawn.as_ref();
    let _ = writeln!(out, "    Capability {} in the {} surface", working.capability, working.surface);
    for (model, multipliers) in &working.multipliers {
        let applied: Vec<String> = multipliers.iter().map(|(feature, by)| format!("{feature} x{by}")).collect();
        let _ = writeln!(out, "    Multiplied {model}: {}", applied.join(", "));
    }
    if !working.models.is_empty() {
        let _ = writeln!(out, "    Model: {}", odds(&working.models, drawn.map(|drawn| drawn.model.as_str())));
    }
    for dropped in &working.dropped_models {
        let _ = writeln!(out, "      Ruled out model {}: {}", dropped.name, dropped.reason);
    }
    if !working.harnesses.is_empty() {
        let family = drawn.map(|drawn| format!(" (for {})", drawn.model)).unwrap_or_default();
        let _ = writeln!(out, "    Harness{family}: {}", odds(&working.harnesses, drawn.map(|drawn| drawn.harness.as_str())));
    }
    for dropped in &working.dropped_harnesses {
        let _ = writeln!(out, "      Ruled out harness {}: {}", dropped.name, dropped.reason);
    }
    if !working.versions.is_empty() {
        let on = drawn.map(|drawn| format!(" (on {})", drawn.harness)).unwrap_or_default();
        let spelling = drawn.map(|drawn| drawn.spelling.clone().unwrap_or_default());
        let _ = writeln!(out, "    Version{on}: {}", odds(&working.versions, spelling.as_deref()));
    }
    for (harness, accounts) in &working.accounts {
        let _ = writeln!(out, "    Accounts usable on {harness} ({}): {}", accounts.access, list(&accounts.usable));
        for (credential, reason) in &accounts.unusable {
            let _ = writeln!(out, "      Ruled out account {credential}: {reason}");
        }
        if let Some(refusal) = &accounts.refusal {
            let _ = writeln!(out, "      Refused: {refusal}");
        }
        if let Some(unavailable) = &accounts.readings_unavailable {
            let _ = writeln!(out, "      Readings unavailable: {unavailable}");
        }
    }
    if drawn.is_none() {
        out.push_str("    Nothing was drawn.\n");
    }
}

fn render_account(out: &mut String, working: &AccountWorking) {
    let _ = writeln!(out, "    Account for {} ({}) on {}:", working.item, working.requirement, working.vessel);
    let _ = writeln!(out, "      Candidates: {}", list(&working.candidates));
    if let Some(pinned_by) = &working.pinned_by {
        let _ = writeln!(out, "      Pinned by {pinned_by}: {}", working.drawn.as_deref().unwrap_or("-"));
    } else if !working.odds.is_empty() {
        let _ = writeln!(out, "      Odds: {}", odds(&working.odds, working.drawn.as_deref()));
    }
    for (credential, reason) in &working.excluded {
        let _ = writeln!(out, "      Ruled out {credential}: {reason}");
    }
    for (credential, pace) in &working.paces {
        render_pace(out, credential, pace);
    }
    if let Some(refusal) = &working.refusal {
        let _ = writeln!(out, "      Refused: {refusal}");
    }
}

fn render_pace(out: &mut String, credential: &str, pace: &AccountPace) {
    if pace.unread {
        let _ = writeln!(out, "      Pace of {credential}: not known, so it takes a crew first, which reads it");
        return;
    }
    let _ = writeln!(out, "      Pace of {credential}: {:+.1} points", pace.pace);
    for window in &pace.windows {
        let host = window.host.as_deref().map(|host| format!(" on {host}")).unwrap_or_default();
        let resets = window.resets_at.as_deref().map(|at| format!(", resets {at}")).unwrap_or_default();
        let discounted = window.discounted.as_deref().map(|why| format!("; not counted in its favour: {why}")).unwrap_or_default();
        let _ = writeln!(
            out,
            "        {}: {}% used, from {}{host}, read {}s before{resets}{discounted}",
            window.window, window.used_percent, window.source, window.age_seconds
        );
    }
    if let Some(reason) = &pace.under_reserve {
        let _ = writeln!(out, "        {reason}");
    }
}

fn list(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use flotilla_protocol::{
        decisions::{
            AccountPace, AccountWorking, DecidedFeature, DecisionDocument, Drawn, Dropped, RoleDecision, WindowJudged, Working,
            DECISION_FORMAT,
        },
        ExplainedDecisions,
    };

    use super::render;

    fn document() -> DecisionDocument {
        let working = Working {
            capability: "code".into(),
            surface: "terminal".into(),
            features: vec!["rust".into()],
            base: BTreeMap::from([("strong".into(), 1.0)]),
            multipliers: BTreeMap::new(),
            feature_sentences: BTreeMap::new(),
            accounts: BTreeMap::new(),
            dropped_harnesses: vec![Dropped { name: "codex".into(), reason: "the host runs no codex".into() }],
            dropped_models: Vec::new(),
            models: BTreeMap::from([("strong".into(), 0.75), ("fast".into(), 0.25)]),
            harnesses: BTreeMap::from([("claude-code".into(), 1.0)]),
            harness_odds: BTreeMap::new(),
            versions: BTreeMap::from([("opus".into(), 1.0)]),
            drawn: Some(Drawn {
                harness: "claude-code".into(),
                model: "strong".into(),
                spelling: Some("opus".into()),
                shape: None,
                model_p: 0.75,
                harness_p: 1.0,
                version_p: 1.0,
            }),
        };
        let pace = AccountPace {
            pace: 12.5,
            unread: false,
            windows: vec![WindowJudged {
                window: "seven_day".into(),
                limit: None,
                model: None,
                source: "claude-code-status-line".into(),
                host: Some("b3".into()),
                used_percent: 40.0,
                age_seconds: 90,
                resets_at: Some("2026-12-24T00:00:00Z".into()),
                pace: Some(12.5),
                discounted: None,
            }],
            under_reserve: None,
        };
        let account = AccountWorking {
            requirement: "claude:subscription".into(),
            item: "claude-code".into(),
            vessel: "work".into(),
            candidates: vec!["claude-a".into(), "claude-b".into(), "claude-c".into()],
            excluded: BTreeMap::from([("claude-b".into(), "at its usage limit until 2026-12-23T00:00:00Z".into())]),
            odds: BTreeMap::from([("claude-a".into(), 0.6), ("claude-c".into(), 0.4)]),
            paces: BTreeMap::from([("claude-a".into(), pace)]),
            pinned_by: None,
            drawn: Some("claude-a".into()),
            refusal: None,
            binding: Some("fix-it.coder.claude-subscription.1".into()),
        };
        let role = RoleDecision {
            features: vec![DecidedFeature { name: "rust".into(), source: "issue label".into() }],
            agent: Some(working),
            accounts: vec![account],
            ..RoleDecision::default()
        };
        DecisionDocument {
            format: DECISION_FORMAT,
            launch: "fix-it".into(),
            decided_at: "2026-12-22T10:00:00Z".into(),
            weights_version: Some("fleet-7".into()),
            seed: 42,
            roles: BTreeMap::from([("coder".into(), role)]),
        }
    }

    // Behaviour (#5047): explain prints every option's odds, likeliest first with the drawn one
    // marked, each option ruled out with its reason, and the readings the pace was judged from.
    #[test]
    fn a_kept_document_shows_every_options_odds_and_each_exclusions_reason() {
        let rendered = render(&ExplainedDecisions::Kept { document: Box::new(document()) });
        for expected in [
            "Decisions for launch fix-it (decided 2026-12-22T10:00:00Z, weights fleet-7, seed 42):",
            "    Features: rust (issue label)",
            "    Model: strong 75.0% [drawn], fast 25.0%",
            "      Ruled out harness codex: the host runs no codex",
            "      Candidates: claude-a, claude-b, claude-c",
            "      Odds: claude-a 60.0% [drawn], claude-c 40.0%",
            "      Ruled out claude-b: at its usage limit until 2026-12-23T00:00:00Z",
            "        seven_day: 40% used, from claude-code-status-line on b3, read 90s before, resets 2026-12-24T00:00:00Z",
        ] {
            assert!(rendered.contains(expected), "{expected}\n{rendered}");
        }
    }

    // Behaviour: a reading that did not count in its account's favour says why.
    #[test]
    fn a_reading_not_counted_says_why() {
        let mut document = document();
        let account = &mut document.roles.get_mut("coder").expect("role").accounts[0];
        let pace = account.paces.get_mut("claude-a").expect("pace");
        pace.pace = 0.0;
        pace.windows[0].age_seconds = 90_000;
        pace.windows[0].discounted = Some("over a day old".into());
        let rendered = render(&ExplainedDecisions::Kept { document: Box::new(document) });
        let expected = "read 90000s before, resets 2026-12-24T00:00:00Z; not counted in its favour: over a day old\n";
        assert!(rendered.contains("Pace of claude-a: +0.0 points") && rendered.contains(expected), "{rendered}");
    }

    // Behaviour: an account with no current reading says it comes first, and why.
    #[test]
    fn an_unread_account_says_it_takes_a_crew_first() {
        let mut document = document();
        let account = &mut document.roles.get_mut("coder").expect("role").accounts[0];
        account.paces.insert("claude-c".into(), AccountPace { unread: true, ..AccountPace::default() });
        let rendered = render(&ExplainedDecisions::Kept { document: Box::new(document) });
        assert!(rendered.contains("Pace of claude-c: not known, so it takes a crew first, which reads it\n"), "{rendered}");
    }

    // Behaviour (#5047): a document that cannot be read is said to be unavailable, with why, and
    // never read as there having been no other options.
    #[test]
    fn an_unavailable_document_says_the_other_options_are_not_known() {
        let rendered = render(&ExplainedDecisions::Unavailable { launch: "fix-it".into(), reason: "blob store lab: timed out".into() });
        assert_eq!(
            rendered,
            "Decisions for launch fix-it: unavailable: blob store lab: timed out. Which other options there were is not known.\n"
        );
    }
}
