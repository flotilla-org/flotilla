//! The command call on `/v1/commands`: a POST that accepts a sequence runs its command at this
//! home and streams the command's start, steps and outcome. Closing the stream cancels the
//! command. A verb's call runs the verb on the subjects this home holds and answers with their
//! outcomes. Another host's flotillad names whom it acts for; no other caller may.

use axum::{
    body::Body as ResponseBody,
    extract::Request,
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
};
use flotilla_protocol::{
    call::{CallEvent, CommandCall, UNREADABLE_COMMAND},
    versions::{Interface, HEADER},
    CommandAction, CommandCaller, CommandValue,
};
use rigging_http_wire::{Body, Encoding};
use tracing::Instrument;

use super::{auth::command_caller, commands::error_status, CallerAuth, HttpRouter};
use crate::server::verbs::Arrival;

const CALL_LIMIT: usize = 1024 * 1024;

/// Whether `request` is a call: a POST whose `Accept` takes a sequence and no single value.
pub(super) fn is_call(request: &Request) -> bool {
    request.method() == Method::POST
        && Encoding::negotiate(request.headers()).is_err()
        && Encoding::negotiate_sequence(request.headers()).is_ok()
}

pub(super) async fn handle(state: &HttpRouter, authenticated: CallerAuth, request: Request) -> Response {
    let errors = Encoding::for_errors(request.headers());
    let refuse = |status: StatusCode, message: &str| errors.error_code(status, "command_error", message);
    if matches!(authenticated, CallerAuth::Anonymous) {
        return refuse(StatusCode::UNAUTHORIZED, "authentication required");
    }
    let stated = request.headers().get(HEADER).and_then(|value| value.to_str().ok());
    if let Err(refusal) = Interface::Hosts.agree_header(stated, "this host", "the calling host") {
        return refuse(StatusCode::CONFLICT, &refusal);
    }
    if let Some(refusal) = super::fleet_refusal(state.daemon.as_deref(), request.headers(), "the calling host") {
        return refuse(StatusCode::FORBIDDEN, &refusal);
    }
    let sequence = Encoding::negotiate_sequence(request.headers()).expect("a call accepts a sequence");
    let (Some(daemon), Some(commands)) = (state.daemon.as_ref(), state.commands.as_ref()) else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "command service is unavailable");
    };
    let headers = request.headers().clone();
    let body = match Body::read(request, CALL_LIMIT).await {
        Ok(body) => body,
        Err(refused) => return refuse(refused.status(), refused.message()),
    };
    let call = match body.decode::<CommandCall>() {
        Ok(call) => call,
        Err(refused) => return errors.error_code(refused.status(), UNREADABLE_COMMAND, refused.message()),
    };
    let caller = match (&authenticated, call.on_behalf_of) {
        (CallerAuth::Host(host), Some(on_behalf_of)) => CommandCaller {
            principal_ref: on_behalf_of.principal_ref,
            process: None,
            crew: on_behalf_of.crew,
            host: Some(host.clone()),
            via: on_behalf_of.via,
            session: on_behalf_of.session,
        },
        (_, Some(_)) => return refuse(StatusCode::FORBIDDEN, "only another host's flotillad names whom a call acts for"),
        (_, None) => {
            let namespace = daemon.provisioning_namespace().await;
            match command_caller(daemon, &namespace, &authenticated).await {
                Ok(resolved) if resolved.transport_bound => return refuse(StatusCode::FORBIDDEN, super::commands::CREW_COMMAND_REFUSAL),
                Ok(resolved) => resolved.caller,
                Err((status, message)) => return refuse(status, &message),
            }
        }
    };
    let carried = ["traceparent", "tracestate"]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), headers.get(name)?.to_str().ok()?.to_owned())))
        .collect();
    let span = flotilla_tracing::receive(&carried);
    let operation = call.command.action.operation();
    let events = match call.command.action {
        CommandAction::InvokeVerb { namespace, verb, invocation } => {
            let Some(verbs) = state.verbs.clone() else { return refuse(StatusCode::SERVICE_UNAVAILABLE, "verb service is unavailable") };
            let (events, receiver) = tokio::sync::mpsc::channel(1);
            let waits = verbs.waits(&verb);
            let invoking = flotilla_schema::reads::inherit_or(operation, async move {
                let invoked = tokio::select! {
                    biased;
                    () = events.closed() => return,
                    invoked = verbs.invoke(Arrival::Call, &caller, &namespace, &verb, invocation) => invoked,
                };
                let result = match invoked {
                    Ok(invoked) => CommandValue::VerbInvoked { invoked },
                    Err(refusal) => CommandValue::Error { message: refusal.to_string() },
                };
                let _ = events.try_send(CallEvent::finished(result));
            })
            .instrument(span);
            // A verb that waits holds its call open: the answer's head goes at once, so the caller
            // knows the call arrived, and the caller's hanging up ends the wait.
            if waits {
                tokio::spawn(invoking);
            } else {
                invoking.await;
            }
            receiver
        }
        _ => match commands.router().run_called(call.command, caller).instrument(span).await {
            Ok(events) => events,
            Err(refused) => return refuse(error_status(refused.class), &refused.message),
        },
    };
    let items = futures::stream::unfold(events, move |mut events| async move {
        let event: CallEvent = events.recv().await?;
        let bytes = sequence.encode_item(&event).unwrap_or_else(|error| {
            let failed = CallEvent::finished(flotilla_protocol::CommandValue::Error { message: error });
            sequence.encode_item(&failed).expect("an error outcome encodes")
        });
        Some((Ok::<_, std::convert::Infallible>(bytes), events))
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, sequence.sequence_type()), (header::CACHE_CONTROL, "no-store")],
        ResponseBody::from_stream(items),
    )
        .into_response()
}
