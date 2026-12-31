//! `GET /`: the daemon's identity and typed links to everything a client can follow (#4208).
//! Clients find a link by its relation name; a relation whose target this daemon does not
//! serve is omitted rather than left dangling.
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use flotilla_engine_messages::PERSON;
use serde::Serialize;

use rigging_http_wire::{self as wire, Encoding};

use super::{CallerAuth, HttpRouter, RouterState};
use crate::server::tables::TableSource;
use crate::web_links::{fleet, link_prefix};

const ROOT_JSON: &str = "application/vnd.flotilla.root+json";
const ROOT_CBOR: &str = "application/vnd.flotilla.root+cbor";
/// In tie-break order: the vendor types, then the generic ones, then the browser's.
const REPRESENTATIONS: [&str; 5] = [ROOT_JSON, ROOT_CBOR, "application/json", "application/cbor", "text/html"];

#[derive(Serialize)]
struct Link {
    rel: &'static str,
    href: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    templated: bool,
}

impl Link {
    const fn new(rel: &'static str, href: &'static str) -> Self {
        Self { rel, href, templated: false }
    }
}

#[derive(Serialize)]
struct Root {
    #[serde(skip_serializing_if = "Option::is_none")]
    fleet: Option<String>,
    /// The person this caller acts as, as the `inbox` table names them; none for any other caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    person: Option<&'static str>,
    build_id: String,
    versions: std::collections::BTreeMap<&'static str, flotilla_protocol::versions::VersionRange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link_prefix: Option<String>,
    links: Vec<Link>,
}

/// A table is linked only when this daemon serves it.
fn serves_table(state: &HttpRouter, name: &str) -> bool {
    TableSource::open(name.to_owned(), &state.catalog(None)).is_ok()
}

fn links(state: &HttpRouter) -> Vec<Link> {
    let mut links = vec![Link::new("tables", "/tables")];
    if serves_table(state, "presentations") {
        links.push(Link::new("presentations", "/tables/presentations/rows"));
    }
    if serves_table(state, "verbs") {
        links.push(Link::new("verbs", "/tables/verbs/rows"));
        links.push(Link { templated: true, ..Link::new("verb", "/verbs/{name}") });
    }
    if state.commands.is_some() {
        links.push(Link::new("commands", "/v1/commands"));
    }
    links
}

pub(super) async fn handle(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    headers: HeaderMap,
) -> Response {
    if let Some(refused) = caller.refusal_unless_authenticated() {
        return refused;
    }
    let chosen = match wire::accept(&headers).and_then(|accept| wire::negotiate(accept, &REPRESENTATIONS)) {
        Ok(index) => REPRESENTATIONS[index],
        Err(error) => return error.respond(&headers),
    };
    let fleet = fleet(&state.reads).await;
    let link_prefix = link_prefix(state.link_prefix.as_deref(), fleet.as_deref());
    if chosen == "text/html" {
        // flotillad does not render pages: send a browser where they are rendered, else the JSON.
        if let Some(prefix) = &link_prefix {
            return wire::vary_accept(Redirect::temporary(prefix).into_response());
        }
    }
    let encoding = if matches!(chosen, ROOT_CBOR | "application/cbor") { Encoding::Cbor } else { Encoding::Json };
    let root = Root {
        fleet,
        person: caller.refusal_unless_user().is_none().then_some(PERSON),
        build_id: flotilla_daemon_api::build_info::build_id().to_owned(),
        versions: flotilla_protocol::versions::all(),
        link_prefix,
        links: links(&state),
    };
    let mut response = encoding.render(StatusCode::OK, root);
    if matches!(chosen, ROOT_JSON | ROOT_CBOR) {
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(chosen));
    }
    response
}
