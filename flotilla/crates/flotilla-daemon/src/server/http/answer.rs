//! The answer page (#4961): `GET /answer/<message address>` shows a Message waiting in a person's
//! inbox, and `POST` to the same path answers it with the form's `body`, through the same
//! operation as `flotilla message answer`, run as the person at the Message's home. A push's click
//! link names the Message's address; the fleet's link handler opens this page for it.
//!
//! Only the user reaches it: the main socket, a bearer token or a browser session. A crew's
//! environment is refused, as it is refused `message answer`.
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use flotilla_protocol::{Command, CommandAction, CommandValue};
use flotilla_state_machines::machines::message::{Expectation, MessageBody};

use super::{auth::command_caller, CallerAuth, RouterState};

pub(in crate::server) const PATH: &str = "/answer/{*address}";
const ANSWER_PREFIX: &str = "/answer/";

/// What the page shows of a waiting Message.
struct Question {
    address: String,
    /// The record name `message answer` takes.
    record: String,
    sender: String,
    expects: String,
    body: String,
}

/// The Message at `address` while it waits in a person's inbox; `None` once it waits no more.
async fn question(daemon: &flotilla_core::in_process::InProcessDaemon, address: &str) -> Result<Option<Question>, String> {
    let namespace = daemon.provisioning_namespace().await;
    let waiting = daemon.message_primitives().person_messages(&namespace).await?;
    Ok(waiting.into_iter().find(|(_, message)| message.name() == address).map(|(_, message)| {
        let spec = message.spec();
        Question {
            address: address.to_owned(),
            record: flotilla_engine_messages::view::record_name(message.name()).unwrap_or_else(|| message.name().to_owned()),
            sender: spec.sender.to_string(),
            expects: match &spec.expectation {
                Expectation::Nothing => "nothing".into(),
                Expectation::Reply => "a reply".into(),
                Expectation::Outcome { condition } => format!("the outcome {condition}"),
            },
            body: match spec.body.value() {
                MessageBody::Text(text) => text.clone(),
                MessageBody::Request(request) => format!("{request:?}"),
            },
        }
    }))
}

/// Text for an HTML element or a double-quoted attribute.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            character => escaped.push(character),
        }
    }
    escaped
}

const STYLE: &str = "body{font:16px/1.5 system-ui,sans-serif;margin:0 auto;max-width:40rem;padding:1rem;color:#111;background:#fff}\
h1{font-size:1.1rem;word-break:break-all}.meta{color:#555;font-size:.85rem;word-break:break-all}\
pre{white-space:pre-wrap;word-wrap:break-word;background:#f4f4f4;padding:.75rem;border-radius:6px}\
textarea{width:100%;box-sizing:border-box;min-height:8rem;font:inherit;padding:.5rem}\
button{font:inherit;padding:.5rem 1.25rem;margin-top:.5rem}.error{color:#a00}\
@media (prefers-color-scheme:dark){body{color:#eee;background:#111}pre{background:#222}.meta{color:#aaa}\
textarea{background:#222;color:#eee}}";

fn page(status: StatusCode, title: &str, content: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title><style>{STYLE}</style></head>\
<body>{content}</body></html>",
        escape(title)
    );
    let mut response = (status, html).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response
}

fn question_page(status: StatusCode, question: &Question, error: Option<&str>, draft: &str) -> Response {
    let error = error.map(|error| format!("<p class=\"error\">{}</p>", escape(error))).unwrap_or_default();
    let content = format!(
        "<h1>{sender}</h1><p class=\"meta\">{address} · expects {expects}</p><pre>{body}</pre>{error}\
<form method=\"post\" action=\"{action}\"><label for=\"body\">Your answer</label>\
<textarea id=\"body\" name=\"body\" required>{draft}</textarea><button type=\"submit\">Answer</button></form>",
        sender = escape(&question.sender),
        address = escape(&question.address),
        expects = escape(&question.expects),
        body = escape(&question.body),
        action = escape(&action(&question.address)),
        draft = escape(draft),
    );
    page(status, &question.sender, &content)
}

/// The page's own path for `address`, each segment escaped.
fn action(address: &str) -> String {
    let mut path = String::from(ANSWER_PREFIX.trim_end_matches('/'));
    for segment in address.split('/') {
        path.push('/');
        path.extend(percent_encoding::utf8_percent_encode(segment, SEGMENT));
    }
    path
}

/// A path segment's reserved characters, as the WHATWG URL standard's path set escapes them.
const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'%')
    .add(b'/');

fn not_waiting(address: &str) -> Response {
    let content = format!(
        "<h1>Nothing is waiting</h1><p class=\"meta\">{}</p><p>This message is not waiting in your inbox: it was answered, \
acknowledged or replaced, or it was never yours.</p>",
        escape(address)
    );
    page(StatusCode::NOT_FOUND, "Nothing is waiting", &content)
}

/// `GET /answer/<address>`: the waiting Message and a reply box.
pub(super) async fn show(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    Path(address): Path<String>,
) -> Response {
    if let Some(refused) = caller.refusal_unless_user() {
        return refused;
    }
    let Some(daemon) = state.daemon.as_ref() else {
        return super::auth::refusal(StatusCode::SERVICE_UNAVAILABLE, "daemon is unavailable");
    };
    match question(daemon, &address).await {
        Ok(Some(question)) => question_page(StatusCode::OK, &question, None, ""),
        Ok(None) => not_waiting(&address),
        Err(error) => super::auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    }
}

/// `POST /answer/<address>` with a form `body`: the person's answer, as `message answer` gives it.
pub(super) async fn answer(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    Path(address): Path<String>,
    form: Bytes,
) -> Response {
    if let Some(refused) = caller.refusal_unless_user() {
        return refused;
    }
    let (Some(daemon), Some(commands)) = (state.daemon.as_ref(), state.commands.as_ref()) else {
        return super::auth::refusal(StatusCode::SERVICE_UNAVAILABLE, "the command service is unavailable");
    };
    let body = url::form_urlencoded::parse(&form).find(|(key, _)| key == "body").map(|(_, body)| body.trim().to_owned());
    let question = match question(daemon, &address).await {
        Ok(Some(question)) => question,
        Ok(None) => return not_waiting(&address),
        Err(error) => return super::auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    let Some(body) = body.filter(|body| !body.is_empty()) else {
        return question_page(StatusCode::BAD_REQUEST, &question, Some("Write an answer first."), "");
    };
    let namespace = daemon.provisioning_namespace().await;
    let caller = match command_caller(daemon, &namespace, Some(commands.socket_path()), &caller).await {
        Ok(resolved) => resolved.caller,
        Err((status, error)) => return super::auth::refusal(status, &error),
    };
    let action = CommandAction::PersonAnswer { namespace: Some(namespace), message: question.record.clone(), body: body.clone() };
    let command = Command { node_id: None, provisioning_target: None, context_repo: None, action };
    match commands.router().run_at_home(command, caller).await {
        Ok(CommandValue::Error { message }) | Err(message) => question_page(StatusCode::CONFLICT, &question, Some(&message), &body),
        Ok(_) => {
            let content = format!(
                "<h1>Answered</h1><p class=\"meta\">{}</p><pre>{}</pre><p>Your answer is on its way to {}.</p>",
                escape(&question.address),
                escape(&body),
                escape(&question.sender)
            );
            page(StatusCode::OK, "Answered", &content)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_for_html() {
        assert_eq!(escape("<a href=\"x\">'&'</a>"), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
    }

    #[test]
    fn the_form_posts_back_to_the_address() {
        assert_eq!(action("fleet:lab/role:operator/message:m-1"), "/answer/fleet:lab/role:operator/message:m-1");
        assert_eq!(action("project:a b/role:x?y"), "/answer/project:a%20b/role:x%3Fy");
    }
}
