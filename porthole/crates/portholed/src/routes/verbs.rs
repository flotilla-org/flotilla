//! `GET /verbs` lists the verbs; `POST /verbs/{name}` runs one, on the wire of `rigging-verbs`.
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use porthole_core::{ErrorCode, PortholeError};
use rigging_verbs::wire::{Invocation, Invoked};
use rigging_verbs_serve::{Refusal, Row};
use serde_json::{Value, json};

use crate::{
    routes::{
        agent_guard::{authorize_surface_actions, complete_route_execution},
        errors::ApiError,
    },
    state::AppState,
    verbs::{needs, surface},
};

pub async fn get_verbs(State(state): State<AppState>) -> Json<Value> {
    let verbs = state.verbs.entries().map(|entry| {
        let mut row = entry.row();
        row.insert("params".into(), entry.param_rows().map(|param| json!(param)).collect());
        row
    });
    Json(json!({ "verbs": verbs.collect::<Vec<_>>() }))
}

pub async fn post_verb(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(mut request): Json<Invocation>,
) -> Result<Json<Invoked>, ApiError> {
    let entry = state.verbs.callable(&name).map_err(refused)?;
    let renamed = entry.renamed(&name, &mut request.params);
    let addresses = entry.addresses(&request).map_err(refused)?;
    let params = entry.params(request.params).map_err(refused)?;
    let mut outcomes = Vec::with_capacity(addresses.len());
    for address in &addresses {
        let execution = authorize_surface_actions(&state, &headers, surface(address).as_str(), needs(entry), Some(name.as_str())).await?;
        match entry.subject(address, Row::new()) {
            Ok(subject) => outcomes.extend(entry.run(&(), &[subject], &request.invocation, &params).await),
            Err(outcome) => outcomes.push(*outcome),
        }
        complete_route_execution(&state, execution, "/verbs/{name}").await?;
    }
    Ok(Json(Invoked {
        invocation: request.invocation,
        outcomes,
        renamed,
    }))
}

fn refused(refusal: Refusal) -> ApiError {
    let code = match refusal {
        Refusal::UnknownVerb(_) | Refusal::Invalid(_) => ErrorCode::InvalidArgument,
        Refusal::Conflict(_) => ErrorCode::InternalError,
        Refusal::Unauthorized { .. } => ErrorCode::AgentPermissionDenied,
    };
    PortholeError::new(code, refusal.to_string()).into()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use porthole_core::{
        agent_policy::{ActionClass, DurationSpec, TargetSelector},
        element::{ElementAction, ElementRef, ElementTarget, Refusal, RefusalCode},
        in_memory::InMemoryAdapter,
        surface::{SurfaceId, SurfaceInfo},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use crate::{server::build_router, state::AppState};

    struct Daemon {
        router: Router,
        adapter: InMemoryAdapter,
        token: String,
    }

    /// A daemon with one window, `surf_1`, on which its agent may do `actions`.
    async fn daemon(actions: Vec<ActionClass>) -> Daemon {
        let adapter = InMemoryAdapter::new();
        let state = AppState::new(Arc::new(adapter.clone()));
        let surface = SurfaceId::from("surf_1");
        state.handles.insert(SurfaceInfo::window(surface.clone(), 1)).await;
        let agent = state.agent_store.create_identity("agent", None, 1).await.unwrap();
        let target = TargetSelector::Surface { surface_id: surface };
        let store = &state.agent_store;
        let request = store
            .create_pending_request(agent.agent_id, target, actions, None, 2)
            .await
            .unwrap();
        store
            .approve_request(&request.request_id, DurationSpec::UntilSurfaceGone, Vec::new(), 3)
            .await
            .unwrap();
        Daemon {
            router: build_router(state),
            adapter,
            token: agent.token,
        }
    }

    impl Daemon {
        async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {}", self.token))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let answer = self.router.clone().oneshot(request).await.unwrap();
            let status = answer.status();
            let body = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice(&body).unwrap())
        }

        async fn run(&self, verb: &str, subject: &str, params: Value) -> (StatusCode, Value) {
            let request = json!({ "invocation": "i", "subjects": [subject], "params": params });
            self.send("POST", &format!("/verbs/{verb}"), request).await
        }
    }

    #[tokio::test]
    async fn the_verbs_are_listed_with_their_parameters() {
        let (_, listed) = daemon(vec![ActionClass::Observe]).await.send("GET", "/verbs", json!({})).await;
        let verbs = listed["verbs"].as_array().unwrap();
        let named: Vec<_> = verbs.iter().map(|verb| verb["name"].as_str().unwrap()).collect();
        assert_eq!(named, ["element.focus", "element.press", "element.set", "surface.tree"]);
        assert_eq!(verbs[2]["params"][0]["name"], "value");
        assert_eq!(verbs[2]["params"][1]["required"], false);
    }

    #[tokio::test]
    async fn pressing_says_what_is_known_of_the_press_and_of_what_was_expected() {
        let daemon = daemon(vec![ActionClass::Observe, ActionClass::Drive]).await;
        let expect = json!({ "expect": "static_text[name='Saved']" });
        let (status, answer) = daemon
            .run("element.press", "surface:surf_1/element:button%5Bname%3D%27Save%27%5D", expect)
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer["outcomes"][0]["result"],
            json!({ "delivery": "executed", "state": "satisfied" })
        );
        let pressed = ElementTarget::Selector("button[name='Save']".into());
        assert_eq!(
            daemon.adapter.element_actions().await,
            [(SurfaceId::from("surf_1"), pressed, ElementAction::Press)]
        );
    }

    #[tokio::test]
    async fn a_refusal_names_what_the_caller_may_have_meant() {
        let daemon = daemon(vec![ActionClass::Observe, ActionClass::Drive]).await;
        let refusal = Refusal::new(RefusalCode::Ambiguous, "2 elements match button").with_candidates(vec![ElementRef(12), ElementRef(31)]);
        daemon.adapter.set_next_element_action(Err(refusal.into())).await;
        let (_, answer) = daemon.run("element.press", "surface:surf_1/element:button", json!({})).await;
        assert_eq!(
            answer["outcomes"][0],
            json!({
                "subject": "surface:surf_1/element:button",
                "status": "refused",
                "reason": "2 elements match button",
                "detail": { "code": "ambiguous", "candidates": ["e12", "e31"] },
            })
        );
    }

    #[tokio::test]
    async fn an_agent_that_may_only_look_reads_and_does_not_act() {
        let daemon = daemon(vec![ActionClass::Observe]).await;
        let (status, tree) = daemon.run("surface.tree", "surface:surf_1", json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(tree["outcomes"][0]["result"], json!({ "elements": [], "truncated": false }));
        let (status, refused) = daemon.run("element.press", "surface:surf_1/element:e1", json!({})).await;
        assert_eq!(
            (status, &refused["code"]),
            (StatusCode::FORBIDDEN, &json!("agent_permission_needed"))
        );
        assert!(daemon.adapter.element_actions().await.is_empty());
    }

    #[tokio::test]
    async fn a_request_that_does_not_fit_asks_for_no_approval() {
        let daemon = daemon(vec![ActionClass::Observe]).await;
        for (verb, subject, params) in [
            ("element.squash", "surface:surf_1/element:e1", json!({})),
            ("element.press", "surface:surf_1", json!({})),
            ("element.set", "surface:surf_1/element:e1", json!({})),
        ] {
            let (status, answer) = daemon.run(verb, subject, params).await;
            assert_eq!(
                (status, &answer["code"]),
                (StatusCode::BAD_REQUEST, &json!("invalid_argument")),
                "{verb}"
            );
        }
    }
}
