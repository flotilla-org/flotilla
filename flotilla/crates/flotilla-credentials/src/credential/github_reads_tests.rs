use std::sync::Mutex as StdMutex;

use flotilla_provider_runtime::ProcessCommandRunner;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::InputMeta;
use flotilla_store_testkit::VirtualClock;

use super::*;
use crate::credential::tests::reads as reads_of;

const REPOSITORY: &str = "acme/app";

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Mints,
    Refuses,
    Unreachable,
}

/// flotilla.work: tokens of an hour, numbered as they are minted.
struct Minter {
    clock: Arc<VirtualClock>,
    answer: StdMutex<Answer>,
    asked: StdMutex<Vec<GithubAppMintRequest>>,
}

#[async_trait]
impl GithubAppTokenMinter for Minter {
    async fn bot(&self, _: u64, _: &str) -> Result<CrewIdentity, String> {
        Err("a read is by no crew".into())
    }

    async fn resolve_installation(&self, _request: &GithubAppInstallationRequest) -> Result<u64, GithubAppMintError> {
        Ok(41)
    }

    async fn mint(&self, request: &GithubAppMintRequest) -> Result<GithubAppToken, GithubAppMintError> {
        let mut asked = self.asked.lock().expect("requests");
        asked.push(request.clone());
        match *self.answer.lock().expect("answer") {
            Answer::Mints => Ok(GithubAppToken {
                value: format!("token-{}", asked.len()),
                expires_at: self.clock.now() + Duration::hours(1),
                permissions: request.permissions.clone(),
            }),
            Answer::Refuses => Err(GithubAppMintError::Refused("no binding".into())),
            Answer::Unreachable => Err(GithubAppMintError::Other("timed out".into())),
        }
    }
}

struct Reads {
    store: CredentialStore,
    clock: Arc<VirtualClock>,
    minter: Arc<Minter>,
    engine: EngineReads,
    _state: tempfile::TempDir,
}

impl Reads {
    async fn declared(permissions: Option<BTreeMap<String, String>>) -> Self {
        let engine = EngineReads::open("root-a");
        let state = tempfile::tempdir().expect("state directory");
        let clock = Arc::new(VirtualClock::new("2026-08-03T16:00:00Z".parse().expect("time")));
        let minter = Arc::new(Minter { clock: clock.clone(), answer: StdMutex::new(Answer::Mints), asked: StdMutex::default() });
        let store = CredentialStore::new_with_github_app_minter(
            reads_of(&engine),
            "flotilla",
            Arc::new(flotilla_provider_runtime::ProcessEnvVars),
            EnvironmentBag::new(),
            Arc::new(ProcessCommandRunner),
            GithubAppMinting { clock: clock.clone(), minter: minter.clone() },
            state.path().to_path_buf(),
        );
        store.set_flotilla_work(RelayConfig {
            endpoint: "https://relay.example".into(),
            install_id: "lab".into(),
            consumer_token_file: state.path().join("consumer"),
        });
        engine
            .keyed::<CredentialSpec>()
            .create("flotilla", &InputMeta::builder().name("work-app".to_string()).build(), declaration(permissions))
            .await
            .expect("credential declaration");
        Self { store, clock, minter, engine, _state: state }
    }

    fn answer(&self, answer: Answer) {
        *self.minter.answer.lock().expect("answer") = answer;
    }

    fn mints(&self) -> usize {
        self.minter.asked.lock().expect("requests").len()
    }

    async fn token(&self) -> Result<String, String> {
        self.store.github_read_token("work-app", &BTreeSet::from([REPOSITORY.to_owned()])).await
    }
}

fn declaration(permissions: Option<BTreeMap<String, String>>) -> CredentialSpecSpec {
    CredentialSpecSpec::builder()
        .consumer(CredentialConsumer::GithubApp {
            actor_login: None,
            installation_id: None,
            installation_repository: Some(REPOSITORY.into()),
            permissions,
        })
        .source(CredentialSource::FlotillaWork)
        .lifecycle(CredentialLifecycle::Refreshable)
        .build()
}

// Behaviour: one token serves every read until crews' tokens would be renewed, and the next read
// renews it. While flotilla.work is unreachable the held token serves to its expiry, asked for
// again only after the backoff; then the read fails, saying it could not be checked.
#[tokio::test]
async fn a_read_token_is_renewed_by_the_read_that_needs_it() {
    let reads = Reads::declared(None).await;
    assert_eq!(reads.token().await.as_deref(), Ok("token-1"));
    reads.clock.advance(Duration::minutes(29));
    assert_eq!(reads.token().await.as_deref(), Ok("token-1"));
    reads.clock.advance(Duration::minutes(1));
    assert_eq!(reads.token().await.as_deref(), Ok("token-2"));

    reads.answer(Answer::Unreachable);
    reads.clock.advance(Duration::minutes(30));
    assert_eq!(reads.token().await.as_deref(), Ok("token-2"));
    assert_eq!(reads.token().await.as_deref(), Ok("token-2"));
    assert_eq!(reads.mints(), 3, "a failed mint is not repeated by the next read");
    reads.clock.advance(Duration::seconds(30));
    assert_eq!(reads.token().await.as_deref(), Ok("token-2"));
    assert_eq!(reads.mints(), 4, "it is once the backoff has passed");

    reads.clock.advance(Duration::minutes(30));
    let error = reads.token().await.expect_err("the held token has expired");
    assert!(error.contains("`work-app` could not be checked") && error.contains("timed out"), "{error}");
    reads.answer(Answer::Mints);
    reads.clock.advance(Duration::minutes(5));
    assert!(reads.token().await.is_ok());
}

// Behaviour: a refusal at renewal gives up the token still held.
#[tokio::test]
async fn a_refused_renewal_ends_the_held_token() {
    let reads = Reads::declared(None).await;
    reads.token().await.expect("token");
    reads.answer(Answer::Refuses);
    reads.clock.advance(Duration::minutes(30));
    let error = reads.token().await.expect_err("refused");
    assert!(error.contains("`work-app` refused") && error.contains("no binding"), "{error}");
}

// Behaviour: only the rejected token is given up: a late report of an older one costs nothing.
#[tokio::test]
async fn a_rejected_token_is_not_used_again() {
    let reads = Reads::declared(None).await;
    let first = reads.token().await.expect("token");
    let repositories = BTreeSet::from([REPOSITORY.to_owned()]);
    reads.store.github_read_token_rejected("work-app", &repositories, "an older token").await;
    assert_eq!(reads.token().await, Ok(first.clone()));
    reads.store.github_read_token_rejected("work-app", &repositories, &first).await;
    let error = reads.token().await.expect_err("held back");
    assert!(error.contains("`work-app`") && !error.contains(&first), "{error}");
    reads.clock.advance(Duration::seconds(30));
    assert_eq!(reads.token().await.as_deref(), Ok("token-2"));
}

// Behaviour: a declaration's permissions cap these reads too: what it leaves out is named and
// nothing is asked for; a new declaration takes effect at the next read.
#[tokio::test]
async fn a_declaration_that_caps_the_reads_away_is_refused_by_name() {
    let write = |name: &str| (name.to_owned(), "write".to_owned());
    let reads = Reads::declared(Some(BTreeMap::from([write("contents"), write("pull_requests")]))).await;
    let error = reads.token().await.expect_err("capped");
    assert!(error.contains("`checks`, `issues`, `statuses`"), "{error}");
    assert!(!error.contains("`contents`") && !error.contains("`metadata`"), "{error}");
    assert_eq!(reads.mints(), 0);

    let specs = reads.engine.keyed::<CredentialSpec>();
    let held = specs.get("flotilla", "work-app").await.expect("declaration");
    let meta = InputMeta::builder().name("work-app".to_string()).build();
    specs.update("flotilla", &meta, &held.metadata.resource_version, declaration(None)).await.expect("redeclared");
    assert_eq!(reads.token().await.as_deref(), Ok("token-1"));
}
