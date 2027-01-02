//! HTTP adapter for the carrier-neutral table source.
use super::{auth::table_reader, CallerAuth, RouterState};
#[cfg(test)]
use crate::server::tables;
use crate::server::tables::{Carrier, Failure, Query, TableSource};
use axum::{
    body::Body,
    extract::{Path, RawQuery, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use futures::StreamExt;
use rigging_http_wire::{self as wire, Encoding};

#[derive(Clone, Copy)]
enum Format {
    Json(&'static str),
    Cbor,
    Markdown,
    Mermaid,
    Observed,
}
fn format(headers: &HeaderMap, params: &[(String, String)], rows: bool) -> Result<Format, Failure> {
    if let Some((_, value)) = params.iter().find(|(key, _)| key == "format") {
        return match value.as_str() {
            "json" | "jsonl" => Ok(Format::Json(if rows { "application/x-ndjson" } else { "application/json" })),
            "cbor" => Ok(Format::Cbor),
            "markdown" if !rows => Ok(Format::Markdown),
            "mermaid" if !rows => Ok(Format::Mermaid),
            "observed" if !rows => Ok(Format::Observed),
            _ => Err(Failure::new("unsupported_format", value)),
        };
    }
    let accept = wire::accept(headers).map_err(|error| Failure::new("unsupported_format", error))?;
    let allowed = if rows {
        vec!["application/x-ndjson", "application/json", "application/jsonl", "application/cbor-seq"]
    } else {
        vec!["application/json", "application/cbor", "text/markdown", "text/vnd.mermaid"]
    };
    let index = wire::negotiate(accept, &allowed).map_err(|error| Failure::new("unsupported_format", error))?;
    Ok(if rows {
        if index == 3 {
            Format::Cbor
        } else {
            Format::Json(allowed[index])
        }
    } else {
        [Format::Json("application/json"), Format::Cbor, Format::Markdown, Format::Mermaid][index]
    })
}
fn failure(error: Failure, encoding: Encoding) -> Response {
    let status = match error.code.as_str() {
        "not_found" | "no_machine" => StatusCode::NOT_FOUND,
        "unauthorized" => StatusCode::FORBIDDEN,
        "unsupported_format" => StatusCode::NOT_ACCEPTABLE,
        "table_source" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    };
    encoding.error_code(status, &error.code, &error.message)
}
fn params(query: Option<String>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()).into_owned().collect()
}
pub(super) fn store(state: &super::HttpRouter) -> Option<std::sync::Arc<flotilla_engine_store::stream::Service>> {
    state.table_store.clone().or_else(|| state.daemon.as_ref().map(|daemon| daemon.decided_store()))
}
pub(super) async fn list(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    headers: HeaderMap,
) -> Response {
    let encoding = match Encoding::negotiate(&headers) {
        Ok(encoding) => encoding,
        Err(error) => return error.respond(&headers),
    };
    if let Err(refused) = table_reader(&state, &caller, &headers, encoding).await {
        return refused;
    }
    match TableSource::list(&state.catalog(None)).await {
        Ok(value) => encoding.render(StatusCode::OK, value),
        Err(error) => failure(error, encoding),
    }
}
pub(super) async fn describe(
    state: State<RouterState>,
    caller: Extension<CallerAuth>,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    respond(state, caller, name, params(query), headers, false).await
}
pub(super) async fn rows(
    state: State<RouterState>,
    caller: Extension<CallerAuth>,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    respond(state, caller, name, params(query), headers, true).await
}
async fn respond(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    name: String,
    params: Vec<(String, String)>,
    headers: HeaderMap,
    rows: bool,
) -> Response {
    let format = match format(&headers, &params, rows) {
        Ok(format) => format,
        Err(error) => return failure(error, Encoding::for_errors(&headers)),
    };
    let encoding = if matches!(format, Format::Cbor) { Encoding::Cbor } else { Encoding::Json };
    if let Err(refused) = table_reader(&state, &caller, &headers, encoding).await {
        return refused;
    }
    let named = params.iter().find(|(key, _)| key == "query").map(|(_, value)| value.as_str());
    let source = match TableSource::open(name, &state.catalog(None)).and_then(|source| source.with_query(named)) {
        Ok(source) => source,
        Err(error) => return failure(error, encoding),
    };
    let description = match source.describe().await {
        Ok(description) => description,
        Err(error) => return failure(error, encoding),
    };
    if !rows {
        if matches!(format, Format::Markdown) {
            return wire::vary_accept(
                ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], description.markdown)
                    .into_response(),
            );
        }
        if matches!(format, Format::Mermaid | Format::Observed) {
            let get = |name: &str| params.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
            return match source.diagram(matches!(format, Format::Observed), get("namespace"), get("name")).await {
                Ok(diagram) => wire::vary_accept(
                    ([(header::CONTENT_TYPE, "text/vnd.mermaid; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], diagram)
                        .into_response(),
                ),
                Err(error) => failure(error, encoding),
            };
        }
        return encoding.render(StatusCode::OK, description.schema);
    }
    let query = match Query::parse(&source.ordered(params), &description.shape) {
        Ok(query) => query,
        Err(error) => return failure(error, encoding),
    };
    let hold = match source.hold().await {
        Ok(hold) => hold,
        Err(error) => return failure(error, encoding),
    };
    let messages = match source.messages(description, query, None, Carrier { encoding, id: None, lines: true }).await {
        Ok(messages) => messages,
        Err(error) => return failure(error, encoding),
    };
    let stream = messages.flat_map(move |message| {
        let _held = &hold;
        let (pieces, failed) = match message {
            Ok(sent) => (Some(sent.pieces()), None),
            Err(error) => (None, Some(Err(std::io::Error::other(error)))),
        };
        futures::stream::iter(pieces.into_iter().flatten().map(Ok).chain(failed))
    });
    wire::vary_accept(
        (
            [
                (
                    header::CONTENT_TYPE,
                    match format {
                        Format::Json(media) => media,
                        _ => "application/cbor-seq",
                    },
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Body::from_stream(stream),
        )
            .into_response(),
    )
}
#[cfg(test)]
pub(super) fn test_ordering() {
    tables::test_ordering()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The JSON tagged-integer profile and its CBOR counterpart both round-trip a table
    // message's full u64 range through flotilla-protocol's decoder.
    #[test]
    fn table_integer_profiles_preserve_full_u64() {
        let message = flotilla_protocol::table::Message::Count { count: u64::MAX, total: u64::MAX, estimate: false, sequence: u64::MAX };
        for encoding in [Encoding::Json, Encoding::Cbor] {
            let bytes = encoding.encode(&message).unwrap();
            let decoded: flotilla_protocol::table::Message = match encoding {
                Encoding::Json => serde_json::from_slice(&bytes).unwrap(),
                Encoding::Cbor => flotilla_cbor::from_slice(&bytes, &wire::LIMITS).unwrap(),
            };
            assert_eq!(decoded, message);
        }
    }
}
