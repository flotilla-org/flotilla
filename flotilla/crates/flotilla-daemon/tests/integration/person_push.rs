//! A person hears of each Message addressed to them through ntfy, and answers it on the answer
//! page (#4961).

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_protocol::{commands::CommandValue, CommandAction, PersonInboxItem};
use flotilla_provider_runtime::{ChannelLabel, HttpClient};
use flotilla_resources::{Convoy, ResourceObject};
use serde_json::Value;

const NTFY: &str = "https://ntfy.test/";
const TOKEN: &str = "tk_robert";

/// ntfy's JSON publishing API, as the host reaches it: each publish to its root, with its bearer
/// token, recorded as the JSON body it carried.
#[derive(Default)]
struct Ntfy {
    published: Mutex<Vec<Value>>,
}

#[async_trait::async_trait]
impl HttpClient for Ntfy {
    async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let refuse = |status: u16| Ok(http::Response::builder().status(status).body(bytes::Bytes::new()).expect("response"));
        if request.method() != reqwest::Method::POST || request.url().as_str() != NTFY {
            return refuse(404);
        }
        let bearer = request.headers().get(reqwest::header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        if bearer != Some(&format!("Bearer {TOKEN}")) {
            return refuse(401);
        }
        let Some(body) = request.body().and_then(reqwest::Body::as_bytes) else { return refuse(400) };
        let Ok(published) = serde_json::from_slice::<Value>(body) else { return refuse(400) };
        self.published.lock().expect("published").push(published);
        Ok(http::Response::builder().status(200).body(bytes::Bytes::from_static(b"{}")).expect("response"))
    }
}

impl Ntfy {
    fn published(&self) -> Vec<Value> {
        self.published.lock().expect("published").clone()
    }

    /// The publications once there are `count`, failing at a virtual-time bound.
    async fn wait_for(&self, count: usize) -> Vec<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let published = self.published();
            if published.len() >= count {
                return published;
            }
            assert!(tokio::time::Instant::now() < deadline, "{count} pushes never came: {published:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn person_inbox(fleet: &TestDaemon) -> Vec<PersonInboxItem> {
    let CommandValue::PersonInbox(listing) = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await else {
        panic!("a person inbox")
    };
    listing.items
}

/// The coder's stall, once it waits in the operator's inbox.
async fn coder_question(fleet: &TestDaemon) -> PersonInboxItem {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(item) = person_inbox(fleet).await.into_iter().find(|item| item.sender.ends_with("/role:coder")) {
            return item;
        }
        assert!(tokio::time::Instant::now() < deadline, "the coder's stall never reached the person");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn address(item: &PersonInboxItem) -> String {
    format!("{}/message:{}", item.inbox, item.message)
}

/// `form` posted to `path` on the main socket served at `socket`: the status and the page.
async fn post_form(socket: &std::path::Path, path: &str, form: &str) -> (hyper::StatusCode, String) {
    use http_body_util::BodyExt;
    let stream = tokio::net::UnixStream::connect(socket).await.expect("connect to the main socket");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::post(path)
        .header(hyper::header::HOST, "flotilla.local")
        .header(hyper::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(http_body_util::Full::new(bytes::Bytes::from(form.to_owned())))
        .expect("request");
    let response = sender.send_request(request).await.expect("response");
    let status = response.status();
    (status, String::from_utf8_lossy(&response.into_body().collect().await.expect("body").to_bytes()).into_owned())
}

async fn get_page(socket: &std::path::Path, path: &str) -> (hyper::StatusCode, String) {
    use http_body_util::BodyExt;
    let stream = tokio::net::UnixStream::connect(socket).await.expect("connect to the main socket");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::get(path)
        .header(hyper::header::HOST, "flotilla.local")
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .expect("request");
    let response = sender.send_request(request).await.expect("response");
    let status = response.status();
    (status, String::from_utf8_lossy(&response.into_body().collect().await.expect("body").to_bytes()).into_owned())
}

// Behaviour (#4961): a crew's question to the fleet person publishes exactly one notification on
// the person's ntfy topic, titled with the conversation's name and linking to the Message's
// address; a second question replacing it publishes one more. An answer posted to the answer
// page's route lands as the Message's answer, is delivered to the crew, and publishes nothing more.
#[tokio::test(start_paused = true)]
async fn each_question_to_a_person_pushes_once_and_the_answer_page_answers_it() {
    let ntfy = Arc::new(Ntfy::default());
    let settings = format!(
        "[[notify.ntfy]]\nperson = \"person:robert\"\nurl = \"{NTFY}\"\ntopic = \"robert-attention\"\ntoken_file = \"ntfy-robert-token\"\n"
    );
    let fleet =
        TestDaemon::builder().agent("stall_rate = 1.0").settings(&settings).http(Arc::clone(&ntfy) as Arc<dyn HttpClient>).start().await;
    std::fs::write(fleet.config_dir().join("ntfy-robert-token"), format!("{TOKEN}\n")).expect("the publishing token");

    // A coder whose stall escalates past its governor to the person.
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "to-the-person").await;
    fleet
        .wait("a stalled crew", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.stalled.is_some())
        })
        .await;
    let question = coder_question(&fleet).await;
    let [push] = ntfy.wait_for(1).await.try_into().expect("one push");
    assert_eq!(push["topic"], "robert-attention");
    assert_eq!(push["title"], question.sender.as_str(), "titled with the conversation's name: {push}");
    assert_eq!(push["click"], format!("https://flotilla.work/{}", address(&question)), "{push}");
    let first_line = question.body.lines().next().expect("a body");
    assert!(push["message"].as_str().is_some_and(|message| message.starts_with(first_line)), "the first lines: {push} of {question:?}");

    // A second question replacing the first pushes one more, and only one.
    let replacing = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "which-branch", "namespace": NAMESPACE },
        "spec": {
            "sender": question.sender,
            "inbox": question.inbox,
            "relation": "supervisor",
            "body": "Which branch should this land on?\nmain or next.",
            "supersedes": question.message,
            "expectation": { "kind": "reply" },
        },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document: replacing }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the replacing question is admitted: {applied:?}");
    let replacement = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let waiting = person_inbox(&fleet).await;
            if let Some(item) = waiting.iter().find(|item| item.body.starts_with("Which branch")) {
                assert!(waiting.iter().all(|left| left.message != question.message), "the first waits no more: {waiting:?}");
                break item.clone();
            }
            assert!(tokio::time::Instant::now() < deadline, "the replacing question never waited: {waiting:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let pushes = ntfy.wait_for(2).await;
    assert_eq!(pushes[1]["message"], "Which branch should this land on?\nmain or next.");
    assert_eq!(pushes[1]["click"], format!("https://flotilla.work/{}", address(&replacement)));

    // The page shows the question; an answer posted to it is the Message's answer, delivered to the crew.
    let sockets = tempfile::Builder::new().prefix("pp-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let page = format!("/answer/{}", address(&replacement));
    let (status, shown) = get_page(&socket, &page).await;
    assert_eq!(status, hyper::StatusCode::OK, "{shown}");
    assert!(shown.contains("Which branch should this land on?") && shown.contains("<textarea"), "{shown}");
    let turns = fleet.counts().turns_received;
    let (status, answered) = post_form(&socket, &page, "body=Land+it+on+main.").await;
    assert_eq!(status, hyper::StatusCode::OK, "{answered}");
    assert!(answered.contains("Answered"), "{answered}");
    assert!(person_inbox(&fleet).await.iter().all(|left| left.message != replacement.message), "the answered question waits no more");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while fleet.counts().turns_received <= turns {
        assert!(tokio::time::Instant::now() < deadline, "the answer never reached the crew");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Answered, the page has nothing left to answer, and no more pushes come.
    let (status, _) = get_page(&socket, &page).await;
    assert_eq!(status, hyper::StatusCode::NOT_FOUND);
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(ntfy.published().len(), 2, "{:?}", ntfy.published());
}
