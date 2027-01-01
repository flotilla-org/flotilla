//! Push for each Message addressed to a person (#4961). This host publishes one ntfy
//! notification per Message waiting in a person's inbox, for each `[[notify.ntfy]]` topic in its
//! `daemon.toml` whose person holds that inbox. The notification's title is the conversation's:
//! the title of the sender's convoy, else that convoy's name (#4959), else the sender's address
//! for a sender in no convoy. Its body the Message's first lines, and its click link the
//! Message's address under the fleet's link prefix (`web_links`). While the fleet is unnamed and
//! no prefix is configured there is nowhere to link to, and the push goes without one.
//!
//! One push per Message: the addresses already pushed to a topic are kept in a state file while
//! they wait, as the `inbox` table says, so a restart pushes nothing again. A Message that waits
//! no more is forgotten; one that replaces it is a new Message and pushes once. A publish that
//! fails is left unrecorded, and goes out with the next change to a person's inbox.
//!
//! The host follows every home it replicates, so it pushes for a person's Messages wherever they
//! were admitted. Configure a person's topic on one host only, their home: two hosts with the same
//! topic would each push.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_address::{Address, Kind};
use flotilla_config::NtfyConfig;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_engine_messages::{
    inbox_view::{spoken_for, waiting_on, waits_on},
    MessagePrimitives, PEOPLE,
};
use flotilla_engine_store::store::StoreError;
use flotilla_provider_runtime::{ChannelLabel, HttpClient};
use flotilla_resources::convoy_records::called;
use flotilla_schema::{read::EngineRead, ReadError};
use flotilla_state_machines::machines::convoy::ConvoySpec;
use flotilla_store::keyed_table::{KeyedChange, KeyedTable};
use rigging_process::atomic_write::{write_atomic, Durability};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

use crate::{
    token_file::TokenFile,
    web_links::{fleet, link, link_prefix},
};

/// How much of the Message's body the notification carries.
const BODY_LINES: usize = 4;
const BODY_CHARS: usize = 400;

/// One notification as ntfy's JSON publishing API takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Notification {
    pub topic: String,
    pub title: String,
    pub message: String,
    /// None while the fleet has no link prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click: Option<String>,
}

/// A Message waiting in a person's inbox, as a push names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiting {
    address: String,
    /// The person holding the inbox: the person its charter declares, else the role's name.
    holder: Option<String>,
    title: String,
    body: String,
}

/// The first lines of a Message's body, at most [`BODY_LINES`] lines and [`BODY_CHARS`]
/// characters, marked with an ellipsis where cut.
fn first_lines(body: &str) -> String {
    let body = body.trim();
    let mut lines: Vec<&str> = body.lines().take(BODY_LINES).collect();
    let mut cut = body.lines().nth(BODY_LINES).is_some();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let mut text = lines.join("\n");
    if text.chars().count() > BODY_CHARS {
        text = text.chars().take(BODY_CHARS).collect();
        cut = true;
    }
    if cut {
        text.push('…');
    }
    text
}

/// Whether `holder`, an inbox's holder, is the configured person's. The fleet's operator role,
/// which no charter declares anyone holds, is held by the one person consumer at the roll, so it
/// is every configured person's.
fn holds(person: &str, holder: Option<&str>, named: &dyn Fn(&str) -> String) -> bool {
    match holder {
        Some(holder) => named(holder) == named(person) || holder == flotilla_resources::OPERATOR_ROLE,
        None => false,
    }
}

/// The addresses already pushed to one topic, while they wait.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Sent {
    url: String,
    topic: String,
    messages: BTreeSet<String>,
}

struct SentFile {
    path: PathBuf,
}

impl SentFile {
    /// What was pushed to this topic; nothing when the file is missing or names another topic.
    fn load(&self, config: &NtfyConfig) -> BTreeSet<String> {
        let sent: Sent = match std::fs::read(&self.path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(sent) => sent,
                Err(error) => {
                    warn!(%error, path = %self.path.display(), "unreadable ntfy push record; pushing what waits again");
                    return BTreeSet::new();
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return BTreeSet::new(),
            Err(error) => {
                warn!(%error, path = %self.path.display(), "ntfy push record unavailable; pushing what waits again");
                return BTreeSet::new();
            }
        };
        if sent.url == config.url && sent.topic == config.topic {
            sent.messages
        } else {
            BTreeSet::new()
        }
    }

    fn save(&self, config: &NtfyConfig, messages: &BTreeSet<String>) -> Result<(), String> {
        let parent = self.path.parent().ok_or("ntfy push record path has no parent")?;
        std::fs::create_dir_all(parent).map_err(|error| format!("create notify state directory: {error}"))?;
        let body = serde_json::to_vec(&Sent { url: config.url.clone(), topic: config.topic.clone(), messages: messages.clone() })
            .map_err(|error| format!("encode ntfy push record: {error}"))?;
        write_atomic(&self.path, &body, None, Durability::Unsynced).map_err(|error| format!("write ntfy push record: {error}"))
    }
}

/// One person's ntfy topic.
struct Topic {
    config: NtfyConfig,
    person: String,
    token_file: TokenFile,
    sent_file: SentFile,
    sent: BTreeSet<String>,
}

impl Topic {
    fn new(config: NtfyConfig, config_dir: &Path, state_dir: &Path) -> Result<Self, String> {
        let person = config.person_name()?.to_owned();
        // The state file is named by the topic, so a topic must be one path segment.
        if config.topic.is_empty() || config.topic.contains('/') {
            return Err(format!("[[notify.ntfy]] topic `{}` must be one nonempty path segment", config.topic));
        }
        let token_file = TokenFile::new(config_dir, &config.token_file);
        let sent_file = SentFile { path: state_dir.join("notify").join(format!("ntfy-{person}-{}.json", config.topic)) };
        let sent = sent_file.load(&config);
        Ok(Self { config, person, token_file, sent_file, sent })
    }

    fn notification(&self, waiting: &Waiting, prefix: Option<&str>) -> Notification {
        let click =
            prefix.and_then(|prefix| link(prefix, &waiting.address).inspect_err(|error| warn!(%error, "the push has no link")).ok());
        Notification { topic: self.config.topic.clone(), title: waiting.title.clone(), message: waiting.body.clone(), click }
    }

    async fn publish(&self, http: &dyn HttpClient, notification: &Notification) -> Result<(), String> {
        let authorization = self.token_file.authorization().await?;
        // Built without a client: the host's HTTP client sends it.
        let url = reqwest::Url::parse(&self.config.url).map_err(|error| format!("ntfy url `{}`: {error}", self.config.url))?;
        let mut request = reqwest::Request::new(reqwest::Method::POST, url);
        request.headers_mut().insert(reqwest::header::AUTHORIZATION, authorization);
        request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
        let body = serde_json::to_vec(notification).map_err(|error| format!("encode ntfy publish: {error}"))?;
        *request.body_mut() = Some(body.into());
        let response = http.execute(request, &ChannelLabel::Http("ntfy".into())).await?;
        if !response.status().is_success() {
            return Err(format!("ntfy answered {} publishing to {}", response.status(), self.config.topic));
        }
        Ok(())
    }

    /// Pushes each of this person's waiting Messages not pushed before, and forgets those that
    /// wait no more. A push that fails is left unrecorded, so the next change pushes it.
    async fn push(&mut self, http: &dyn HttpClient, waiting: &[Waiting], prefix: Option<&str>, named: &(dyn Fn(&str) -> String + Sync)) {
        let mine: Vec<&Waiting> = waiting.iter().filter(|waiting| holds(&self.person, waiting.holder.as_deref(), named)).collect();
        let still: BTreeSet<&str> = mine.iter().map(|waiting| waiting.address.as_str()).collect();
        let before = self.sent.len();
        self.sent.retain(|address| still.contains(address.as_str()));
        let mut changed = self.sent.len() != before;
        let unsent: Vec<&Waiting> = mine.into_iter().filter(|waiting| !self.sent.contains(&waiting.address)).collect();
        for waiting in unsent {
            match self.publish(http, &self.notification(waiting, prefix)).await {
                Ok(()) => {
                    self.sent.insert(waiting.address.clone());
                    changed = true;
                }
                Err(error) => {
                    warn!(%error, message = %waiting.address, topic = %self.config.topic, "ntfy push failed; the next change pushes it");
                }
            }
        }
        if changed {
            if let Err(error) = self.sent_file.save(&self.config, &self.sent) {
                warn!(%error, "saving the ntfy push record failed; a restart may push again");
            }
        }
    }
}

/// What a push of a message spoken for `sender` is titled: what people call its convoy
/// ([`called`]), else, for one in no convoy, its address.
fn conversation_title(daemon: &InProcessDaemon, sender: &Address) -> String {
    let Some(convoy) = sender.get(Kind::Convoy) else { return sender.to_string() };
    let title = match daemon.views().read() {
        Ok(read) => convoy_title(&read.in_place(), convoy).map_err(StoreError::from),
        Err(error) => Err(error),
    };
    let title = match title {
        Ok(title) => title,
        Err(error) => {
            warn!(%error, %convoy, "the convoy's title is unreadable; the push is titled with its name");
            None
        }
    };
    title.unwrap_or_else(|| convoy.to_owned())
}

/// What people call the convoy `name`: the title the first home whose copy reads and has one gives
/// it, else the role it was started as.
fn convoy_title(read: &impl EngineRead, name: &str) -> Result<Option<String>, ReadError> {
    let (mut title, mut role) = (None, None);
    // A copy that can't be read leaves the others to say.
    for convoy in read.named::<ConvoySpec>(name)?.flatten() {
        let text = |read: Result<Option<&str>, ReadError>| read.ok().flatten().map(str::to_owned);
        title = title.or_else(|| text(convoy.get(ConvoySpec::TITLE)));
        role = role.or_else(|| text(convoy.get(ConvoySpec::ROLE)));
    }
    Ok(called(title.as_deref(), role.as_deref()).map(str::to_owned))
}

/// The Messages of `inbox` waiting on the person, the oldest first, with their inboxes' holders, each
/// titled by `title`.
async fn waiting(
    inbox: &dyn KeyedTable,
    primitives: &MessagePrimitives,
    namespace: &str,
    title: impl Fn(&Address) -> String,
) -> Result<Vec<Waiting>, String> {
    let mut holders: BTreeMap<Address, Option<String>> = BTreeMap::new();
    let mut waiting = Vec::new();
    for row in waiting_on(inbox, PEOPLE).await?.iter().rev() {
        let text = |column: &str| row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default();
        let receiver: Address = text("receiver").parse().map_err(|error| format!("message `{}`'s inbox: {error}", text("address")))?;
        let holder = match holders.get(&receiver) {
            Some(holder) => holder.clone(),
            None => {
                let holder = primitives.person_holding(namespace, &receiver).await?;
                holders.insert(receiver, holder.clone());
                holder
            }
        };
        waiting.push(Waiting {
            address: text("address").to_owned(),
            holder,
            title: spoken_for(row).map(|sender| title(&sender)).unwrap_or_default(),
            body: first_lines(text("body")),
        });
    }
    Ok(waiting)
}

/// Whether `change` starts or ends a Message's waiting on the person.
fn touches_the_person(change: &KeyedChange) -> bool {
    match change {
        KeyedChange::Row { before, after, .. } => before.iter().chain(after).any(|row| waits_on(row, PEOPLE)),
        KeyedChange::Reset { .. } => true,
    }
}

struct Notifier {
    daemon: Arc<InProcessDaemon>,
    inbox: Arc<dyn KeyedTable>,
    primitives: Arc<MessagePrimitives>,
    namespace: String,
    http: Arc<dyn HttpClient>,
    /// `[web] link_prefix`.
    link_prefix: Option<String>,
    topics: Vec<Topic>,
}

impl Notifier {
    async fn run(mut self) {
        loop {
            // From before the scan, which reads every change up to then.
            let mut changes = self.inbox.changes();
            self.scan().await;
            loop {
                match changes.recv().await {
                    Ok(change) if !touches_the_person(&change) => continue,
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => {
                        warn!("ntfy pushes stopped: the inbox's changes ended");
                        return;
                    }
                }
            }
        }
    }

    async fn scan(&mut self) {
        let daemon = Arc::clone(&self.daemon);
        let waiting = match waiting(&*self.inbox, &self.primitives, &self.namespace, |sender| conversation_title(&daemon, sender)).await {
            Ok(waiting) => waiting,
            Err(error) => {
                warn!(%error, "reading the person inboxes for ntfy pushes failed; the next change reads them again");
                return;
            }
        };
        let fleet = fleet(&self.daemon.resource_reads()).await;
        let prefix = link_prefix(self.link_prefix.as_deref(), fleet.as_deref());
        let primitives = Arc::clone(&self.primitives);
        let named = move |name: &str| primitives.person_named(name);
        for topic in &mut self.topics {
            topic.push(&*self.http, &waiting, prefix.as_deref(), &named).await;
        }
    }
}

/// Starts the pushes for `configs`; none when there are none.
pub(crate) fn spawn(
    daemon: &Arc<InProcessDaemon>,
    namespace: String,
    configs: Vec<NtfyConfig>,
    http: Option<Arc<dyn HttpClient>>,
    link_prefix: Option<String>,
    config_dir: &Path,
    state_dir: &Path,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    if configs.is_empty() {
        return Ok(None);
    }
    let topics = configs.into_iter().map(|config| Topic::new(config, config_dir, state_dir)).collect::<Result<Vec<_>, _>>()?;
    let notifier = Notifier {
        daemon: Arc::clone(daemon),
        inbox: daemon.inbox_table()?,
        primitives: daemon.message_primitives(),
        namespace,
        // Its own client, not discovery's: a dummy fleet makes discovery's read-only.
        http: http.unwrap_or_else(|| Arc::new(flotilla_provider_runtime::LazyHttpClient::default())),
        link_prefix,
        topics,
    };
    Ok(Some(tokio::spawn(notifier.run())))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const PREFIX: Option<&str> = Some("https://flotilla.work/lab");

    #[test]
    fn the_body_is_the_first_lines() {
        assert_eq!(first_lines("Which way?\n\nA or B."), "Which way?\n\nA or B.");
        assert_eq!(first_lines("1\n2\n3\n4\n5\n6"), "1\n2\n3\n4…");
        assert_eq!(first_lines("1\n2\n\n\n5"), "1\n2…");
        let long = "x".repeat(BODY_CHARS + 10);
        assert_eq!(first_lines(&long).chars().count(), BODY_CHARS + 1);
    }

    #[test]
    fn a_person_holds_their_own_roles_and_the_fleet_operator() {
        assert!(holds("robert", Some("robert"), &str::to_owned));
        assert!(holds("robert", Some("operator"), &str::to_owned));
        assert!(!holds("robert", Some("alice"), &str::to_owned));
        assert!(!holds("robert", None, &str::to_owned));
    }

    /// ntfy as its JSON publishing API answers: each publish recorded, or refused while `down`.
    #[derive(Default)]
    struct Ntfy {
        published: Mutex<Vec<(Option<String>, Notification)>>,
        down: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl HttpClient for Ntfy {
        async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            if self.down.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(http::Response::builder().status(503).body(bytes::Bytes::new()).expect("response"));
            }
            assert_eq!((request.method().as_str(), request.url().as_str()), ("POST", "https://ntfy.test/"));
            let authorization = request.headers().get("authorization").map(|value| value.to_str().expect("ascii").to_owned());
            let body = request.body().and_then(|body| body.as_bytes()).expect("a JSON body");
            let notification: Notification = serde_json::from_slice(body).expect("a notification");
            self.published.lock().expect("published").push((authorization, notification));
            Ok(http::Response::builder().status(200).body(bytes::Bytes::from_static(b"{}")).expect("response"))
        }
    }

    fn waiting(address: &str, holder: &str) -> Waiting {
        Waiting {
            address: address.into(),
            holder: Some(holder.into()),
            title: "project:p/convoy:c/role:coder".into(),
            body: "Which way?".into(),
        }
    }

    fn topic(dir: &Path) -> Topic {
        std::fs::write(dir.join("token"), "tk_secret\n").expect("token");
        let config = NtfyConfig {
            person: "person:robert".into(),
            url: "https://ntfy.test/".into(),
            topic: "robert-attention".into(),
            token_file: "token".into(),
        };
        Topic::new(config, dir, &dir.join("state")).expect("topic")
    }

    // Each waiting Message of the person's pushes once, with the publishing token, and is not
    // pushed again while it waits, nor after a restart; one that waits no more is forgotten.
    #[tokio::test]
    async fn each_message_pushes_once_across_restarts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ntfy = Ntfy::default();
        let first = waiting("fleet:lab/role:operator/message:a", "operator");
        let others = waiting("project:p/role:owner/message:b", "alice");
        topic(dir.path()).push(&ntfy, &[first.clone(), others.clone()], PREFIX, &str::to_owned).await;
        let mut restarted = topic(dir.path());
        restarted.push(&ntfy, &[first.clone(), others.clone()], PREFIX, &str::to_owned).await;
        let published = ntfy.published.lock().expect("published").clone();
        assert_eq!(
            published,
            vec![(
                Some("Bearer tk_secret".into()),
                Notification {
                    topic: "robert-attention".into(),
                    title: "project:p/convoy:c/role:coder".into(),
                    message: "Which way?".into(),
                    click: Some("https://flotilla.work/lab/fleet:lab/role:operator/message:a".into()),
                }
            )]
        );
        // Answered, it waits no more; a replacing Message pushes once more.
        let replacing = waiting("fleet:lab/role:operator/message:c", "operator");
        restarted.push(&ntfy, std::slice::from_ref(&replacing), PREFIX, &str::to_owned).await;
        assert_eq!(restarted.sent, BTreeSet::from([replacing.address.clone()]));
        assert_eq!(ntfy.published.lock().expect("published").len(), 2);
    }

    // A push ntfy refuses is not recorded, so the next change's scan pushes it.
    #[tokio::test]
    async fn a_refused_push_is_retried() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ntfy = Ntfy::default();
        let mut topic = topic(dir.path());
        let first = waiting("fleet:lab/role:operator/message:a", "robert");
        ntfy.down.store(true, std::sync::atomic::Ordering::SeqCst);
        topic.push(&ntfy, std::slice::from_ref(&first), PREFIX, &str::to_owned).await;
        assert!(topic.sent.is_empty(), "a refused push is not recorded");
        ntfy.down.store(false, std::sync::atomic::Ordering::SeqCst);
        topic.push(&ntfy, std::slice::from_ref(&first), PREFIX, &str::to_owned).await;
        assert_eq!(ntfy.published.lock().expect("published").len(), 1);
    }

    // With no prefix to link under, the person still hears of the Message.
    #[tokio::test]
    async fn an_unnamed_fleets_push_has_no_link() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ntfy = Ntfy::default();
        topic(dir.path()).push(&ntfy, &[waiting("message:a", "robert")], None, &str::to_owned).await;
        let published = ntfy.published.lock().expect("published");
        assert_eq!((published.len(), &published[0].1.click), (1, &None));
        assert!(serde_json::to_value(&published[0].1).expect("JSON").get("click").is_none());
    }
}
