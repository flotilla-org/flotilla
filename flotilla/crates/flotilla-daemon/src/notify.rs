//! Push for each Message addressed to a person (#4961). This host publishes one ntfy
//! notification per Message waiting in a person's inbox, for each `[[notify.ntfy]]` topic in its
//! `daemon.toml` whose person holds that inbox. The notification's title is the conversation's:
//! the title of the sender's convoy, else that convoy's name (#4959), else the sender's address
//! for a sender in no convoy. Its body the Message's first lines, and its click link the
//! Message's address under `https://flotilla.work`, which the answer page serves.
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
    MessagePrimitives, PERSON,
};
use flotilla_protocol::PrincipalRef;
use flotilla_provider_runtime::{ChannelLabel, HttpClient};
use flotilla_store::keyed_table::{KeyedChange, KeyedTable};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tracing::warn;

/// Where the click link points: the fleet's link handler, which routes a Message's address to the
/// client that opens it, or to the answer page.
pub(crate) const LINK_HOST: &str = "https://flotilla.work";
/// How much of the Message's body the notification carries.
const BODY_LINES: usize = 4;
const BODY_CHARS: usize = 400;

/// One notification as ntfy's JSON publishing API takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Notification {
    pub topic: String,
    pub title: String,
    pub message: String,
    pub click: String,
}

/// A Message waiting in a person's inbox, as a push names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiting {
    address: String,
    /// The person holding the inbox: the principal its charter declares, else the role's name.
    holder: Option<String>,
    title: String,
    body: String,
}

/// `https://flotilla.work/<address>`, each of the address's segments escaped as a path segment.
pub(crate) fn message_link(address: &str) -> String {
    let mut link = url::Url::parse(LINK_HOST).expect("the link host is a URL");
    link.path_segments_mut().expect("the link host has a path").extend(address.split('/'));
    link.into()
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
fn holds(person: &str, holder: Option<&str>) -> bool {
    match holder {
        Some(holder) => holder == person || holder == PrincipalRef::OPERATOR_ROLE,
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
        let temporary = self.path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        std::fs::write(&temporary, body).map_err(|error| format!("write ntfy push record: {error}"))?;
        std::fs::rename(&temporary, &self.path).map_err(|error| format!("replace ntfy push record: {error}"))
    }
}

/// A token file's path: `~/.config/flotilla/...` under the daemon's config directory, `~/...` under
/// the home directory, and a relative path under the config directory.
fn token_path(config_dir: &Path, token_file: &Path) -> PathBuf {
    let text = token_file.to_string_lossy();
    if let Some(rest) = text.strip_prefix("~/.config/flotilla/") {
        return config_dir.join(rest);
    }
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    if token_file.is_absolute() {
        token_file.to_path_buf()
    } else {
        config_dir.join(token_file)
    }
}

/// One person's ntfy topic.
struct Topic {
    config: NtfyConfig,
    person: String,
    token_file: PathBuf,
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
        let token_file = token_path(config_dir, &config.token_file);
        let sent_file = SentFile { path: state_dir.join("notify").join(format!("ntfy-{person}-{}.json", config.topic)) };
        let sent = sent_file.load(&config);
        Ok(Self { config, person, token_file, sent_file, sent })
    }

    fn notification(&self, waiting: &Waiting) -> Notification {
        Notification {
            topic: self.config.topic.clone(),
            title: waiting.title.clone(),
            message: waiting.body.clone(),
            click: message_link(&waiting.address),
        }
    }

    async fn publish(&self, http: &dyn HttpClient, notification: &Notification) -> Result<(), String> {
        let token =
            std::fs::read_to_string(&self.token_file).map_err(|error| format!("read ntfy token {}: {error}", self.token_file.display()))?;
        let token = token.trim();
        // Built without a client: the host's HTTP client sends it.
        let url = reqwest::Url::parse(&self.config.url).map_err(|error| format!("ntfy url `{}`: {error}", self.config.url))?;
        let mut request = reqwest::Request::new(reqwest::Method::POST, url);
        let authorization = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| format!("ntfy token {} is not a header value", self.token_file.display()))?;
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
    async fn push(&mut self, http: &dyn HttpClient, waiting: &[Waiting]) {
        let mine: Vec<&Waiting> = waiting.iter().filter(|waiting| holds(&self.person, waiting.holder.as_deref())).collect();
        let still: BTreeSet<&str> = mine.iter().map(|waiting| waiting.address.as_str()).collect();
        let before = self.sent.len();
        self.sent.retain(|address| still.contains(address.as_str()));
        let mut changed = self.sent.len() != before;
        let unsent: Vec<&Waiting> = mine.into_iter().filter(|waiting| !self.sent.contains(&waiting.address)).collect();
        for waiting in unsent {
            match self.publish(http, &self.notification(waiting)).await {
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

/// What a push of a message spoken for `sender` is titled: its convoy's title, else the convoy's
/// name, else, for one in no convoy, its address.
fn conversation_title(daemon: &InProcessDaemon, sender: &Address) -> String {
    use flotilla_state_machines::{machines::convoy::Convoy, Resource};
    let Some(convoy) = sender.get(Kind::Convoy) else { return sender.to_string() };
    let title = match daemon.views().read() {
        Ok(read) => read.named::<Resource<Convoy>>(convoy).into_iter().find_map(|found| found.value.spec().title.clone()),
        Err(error) => {
            warn!(%error, %convoy, "the convoy's title is unreadable; the push is titled with its name");
            None
        }
    };
    title.map(|title| title.to_string()).filter(|title| !title.trim().is_empty()).unwrap_or_else(|| convoy.to_owned())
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
    for row in waiting_on(inbox, PERSON).await?.iter().rev() {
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
        KeyedChange::Row { before, after, .. } => before.iter().chain(after).any(|row| waits_on(row, PERSON)),
        KeyedChange::Reset { .. } => true,
    }
}

struct Notifier {
    daemon: Arc<InProcessDaemon>,
    inbox: Arc<dyn KeyedTable>,
    primitives: Arc<MessagePrimitives>,
    namespace: String,
    http: Arc<dyn HttpClient>,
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
        for topic in &mut self.topics {
            topic.push(&*self.http, &waiting).await;
        }
    }
}

/// Starts the pushes for `configs`; none when there are none.
pub(crate) fn spawn(
    daemon: &Arc<InProcessDaemon>,
    namespace: String,
    configs: Vec<NtfyConfig>,
    http: Option<Arc<dyn HttpClient>>,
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
        topics,
    };
    Ok(Some(tokio::spawn(notifier.run())))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn the_link_names_the_message_address_under_the_link_host() {
        assert_eq!(
            message_link("fleet:lab/role:operator/message:message-ab12"),
            "https://flotilla.work/fleet:lab/role:operator/message:message-ab12"
        );
        // A segment's own reserved characters are escaped, so the address reads back whole.
        assert_eq!(message_link("project:a b/role:x?y#z"), "https://flotilla.work/project:a%20b/role:x%3Fy%23z");
    }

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
        assert!(holds("robert", Some("robert")));
        assert!(holds("robert", Some("operator")));
        assert!(!holds("robert", Some("alice")));
        assert!(!holds("robert", None));
    }

    #[test]
    fn token_paths_resolve_under_the_config_directory() {
        let config = Path::new("/etc/flotilla");
        assert_eq!(token_path(config, Path::new("~/.config/flotilla/ntfy-token")), config.join("ntfy-token"));
        assert_eq!(token_path(config, Path::new("ntfy-token")), config.join("ntfy-token"));
        assert_eq!(token_path(config, Path::new("/run/ntfy-token")), PathBuf::from("/run/ntfy-token"));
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
        topic(dir.path()).push(&ntfy, &[first.clone(), others.clone()]).await;
        let mut restarted = topic(dir.path());
        restarted.push(&ntfy, &[first.clone(), others.clone()]).await;
        let published = ntfy.published.lock().expect("published").clone();
        assert_eq!(
            published,
            vec![(
                Some("Bearer tk_secret".into()),
                Notification {
                    topic: "robert-attention".into(),
                    title: "project:p/convoy:c/role:coder".into(),
                    message: "Which way?".into(),
                    click: "https://flotilla.work/fleet:lab/role:operator/message:a".into(),
                }
            )]
        );
        // Answered, it waits no more; a replacing Message pushes once more.
        let replacing = waiting("fleet:lab/role:operator/message:c", "operator");
        restarted.push(&ntfy, std::slice::from_ref(&replacing)).await;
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
        topic.push(&ntfy, std::slice::from_ref(&first)).await;
        assert!(topic.sent.is_empty(), "a refused push is not recorded");
        ntfy.down.store(false, std::sync::atomic::Ordering::SeqCst);
        topic.push(&ntfy, std::slice::from_ref(&first)).await;
        assert_eq!(ntfy.published.lock().expect("published").len(), 1);
    }
}
