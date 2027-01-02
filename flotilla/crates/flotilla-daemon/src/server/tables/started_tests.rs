//! flotilla-org/wheelhouse#1036: `convoy_subjects` lists the subjects a convoy was started on beside
//! those linked to it later, each subject once, and a watch of it holds what a fresh read returns.
use super::{
    watch_tests::{read, runtime, Watching, HERE, THERE},
    TableSource,
};
use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineHome};
use flotilla_protocol::{IssueSource, Relationship, Subject, SubjectKind};
use flotilla_resources::{
    convoy::engine::RelaunchCause, ConvoySpec, DeclaredSubject, Forge, ForgeKind, ForgeSpec, InputMeta, SubjectDiscoverySource,
};
use serde_json::json;
use std::{slice::from_ref, sync::Arc};

const GITHUB: &str = "forge:github/repo:org%2Frepo/issue:7";
const LAB: &str = "forge:lab/repo:org%2Frepo/issue:3";

fn issue(service: &str, id: &str) -> Subject {
    Subject { kind: SubjectKind::Issue, source: IssueSource { service: service.into(), scope: "org/repo".into() }, id: id.into() }
}

fn github() -> Subject {
    issue("github.com", "7")
}

/// An issue on a Forge only a declaration names.
fn lab() -> Subject {
    issue("lab.example", "3")
}

/// A convoy's spec as one started on `subjects` in turn has it.
fn on(subjects: &[Subject]) -> ConvoySpec {
    let declared = |subject: &Subject| DeclaredSubject {
        subject: subject.clone(),
        relationship: Relationship::WorksOn,
        issue: None,
        change_request: None,
    };
    ConvoySpec::builder()
        .workflow_ref("workflow".into())
        .project_ref("flotilla".into())
        .role("role".into())
        .subjects(subjects.iter().map(declared).collect())
        .build()
}

fn table(home: &EngineHome) -> TableSource {
    TableSource::Decided {
        service: Arc::clone(home.service()),
        people: Arc::new(flotilla_muster::People::in_memory()),
        name: "convoy_subjects".into(),
        subject: None,
    }
}

async fn declare_lab(home: &EngineHome) {
    let spec = ForgeSpec::builder()
        .forge_id("lab".into())
        .kind(ForgeKind::Forgejo)
        .hosts(["lab.example".to_owned()].into())
        .https_url("https://lab.example".into())
        .git_ssh_host("lab.example".into())
        .build();
    home.reads().listed::<Forge>().create("flotilla", &InputMeta::builder().name("lab".into()).build(), spec).await.expect("a Forge");
}

/// A watch of `home`'s links, checked against a fresh read after each step.
struct Checked<'a> {
    home: &'a EngineHome,
    watching: Watching,
}

impl<'a> Checked<'a> {
    async fn open(home: &'a EngineHome) -> Self {
        Self { home, watching: Watching::open(&table(home), &[]).await }
    }

    /// Each row's place, subject, source and caption once the watch holds what a fresh read returns.
    async fn rows(&mut self) -> Vec<(i64, String, String, String)> {
        self.watching.settle(&read(&table(self.home), &[]).await).await;
        let text = |cell: &serde_json::Value| cell.as_str().unwrap_or_default().to_owned();
        let mut rows: Vec<_> = self
            .watching
            .rows
            .values()
            .map(|row| {
                assert_eq!(row["unlinked"], json!(false));
                (row["pos"].as_i64().expect("a place"), text(&row["subject"]), text(&row["source"]), text(&row["reference"]))
            })
            .collect();
        rows.sort();
        rows
    }
}

fn row(pos: i64, subject: &str, source: &str, reference: &str) -> (i64, String, String, String) {
    (pos, subject.into(), source.into(), reference.into())
}

// A convoy's issues are its rows from its start, one linked later is told from them by its source, and
// the same issue linked too is still one row, whichever way the link went.
#[test]
fn an_issue_a_convoy_was_started_on_is_one_row_however_often_it_is_linked() {
    runtime().block_on(async {
        let home = EngineHome::open(HERE);
        let mut checked = Checked::open(&home).await;
        assert_eq!(checked.rows().await, []);
        let launch = home.admit("convoy-a", on(&[github(), github()]), single_agent("coder")).await;
        let started = row(-1, GITHUB, "Started", "org/repo#7");
        assert_eq!(checked.rows().await, from_ref(&started));

        let (path, record) = (home.convoys.path(), home.convoy(&launch).launch);
        path.link(&record, &github(), SubjectDiscoverySource::Operator).await.expect("link");
        assert_eq!(checked.rows().await, from_ref(&started));
        path.link(&record, &issue("github.com", "8"), SubjectDiscoverySource::Operator).await.expect("link");
        let later = row(1, "forge:github/repo:org%2Frepo/issue:8", "Operator", "org/repo#8");
        assert_eq!(checked.rows().await, [started.clone(), later.clone()]);
        path.unlink(&record, &github()).await.expect("unlink");
        assert_eq!(checked.rows().await, [started, later], "what it was started on stays");
        assert_eq!(checked.watching.resyncs, Vec::<String>::new(), "each change was told by itself");

        for (filter, found) in [("source == \"Started\"", 1), ("source == \"Operator\"", 1), ("source == \"Claim\"", 0)] {
            let params = [("where".to_owned(), filter.to_owned())];
            assert_eq!(checked.watching.keyed(&read(&table(&home), &params).await).len(), found, "{filter}");
        }
        for (subject, found) in [(GITHUB, 1), (LAB, 0)] {
            let params = [("where".to_owned(), format!("subject == {subject:?}"))];
            assert_eq!(checked.watching.keyed(&read(&table(&home), &params).await).len(), found, "{subject}");
        }
    });
}

// An issue has an address once its Forge is declared, and a watch open before then is sent it.
#[test]
fn an_issue_of_a_declared_forge_is_listed_from_its_declaration_on() {
    runtime().block_on(async {
        let home = EngineHome::open(HERE);
        home.admit("convoy-a", on(&[lab(), github()]), single_agent("coder")).await;
        let mut checked = Checked::open(&home).await;
        let second = row(-2, GITHUB, "Started", "org/repo#7");
        assert_eq!(checked.rows().await, from_ref(&second));
        declare_lab(&home).await;
        assert_eq!(checked.rows().await, [second.clone(), row(-1, LAB, "Started", "org/repo#3")]);
        home.reads().listed::<Forge>().delete("flotilla", "lab").await.expect("withdraw the Forge");
        assert_eq!(checked.rows().await, [second]);
    });
}

// A roll admits the convoy again, on other subjects.
#[test]
fn a_convoy_admitted_again_lists_what_it_is_on_now() {
    runtime().block_on(async {
        let home = EngineHome::open(HERE);
        let launch = home.admit("convoy-a", on(&[github()]), single_agent("coder")).await;
        let mut checked = Checked::open(&home).await;
        assert_eq!(checked.rows().await.len(), 1);
        let record = home.convoy(&launch).launch;
        for subjects in [vec![issue("github.com", "9"), github()], vec![]] {
            let configured = convoy(&launch, on(&subjects), single_agent("coder"));
            let path = home.convoys.path();
            path.relaunch(&record, &["work".into()], RelaunchCause::Roll, "rolled", Some(&configured), &[]).await.expect("roll");
            assert_eq!(checked.rows().await.len(), subjects.len());
        }
    });
}

// Another home's convoy is listed with its issue here, and a convoy that is deleted leaves the table.
#[test]
fn rows_arrive_and_leave_with_their_convoy() {
    runtime().block_on(async {
        let (home, away) = (EngineHome::open(HERE), EngineHome::open(THERE));
        declare_lab(&home).await;
        let mut checked = Checked::open(&home).await;
        away.admit("convoy-b", on(&[lab()]), single_agent("coder")).await;
        away.replicate_to(&home);
        assert_eq!(checked.rows().await, [row(-1, LAB, "Started", "org/repo#3")]);

        let beside = ConvoySpec { role: "beside".into(), ..on(&[github()]) };
        let launch = home.admit("convoy-a", beside, single_agent("coder")).await;
        assert_eq!(checked.rows().await.len(), 2);
        let path = home.convoys.path();
        path.abandon(&home.convoy(&launch).launch, "done").await.expect("abandon");
        checked.rows().await;
        path.delete(&home.convoy(&launch).launch).await.expect("delete");
        assert_eq!(checked.rows().await, [row(-1, LAB, "Started", "org/repo#3")]);
        assert_eq!(checked.watching.resyncs, Vec::<String>::new(), "each change was told by itself");
    });
}
