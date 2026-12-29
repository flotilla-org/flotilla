//! The Worker that runs the suite: `/<case>/<step>` runs that step in the case's own object.

use rigging_sqlite::{Error as StoreError, Store, durable::Durable};
use worker::{Context, DurableObject, Env, Request, Response, Result, State, durable_object, event};

use crate::{CASES, Place, STEPS, run};

struct Object<'s>(&'s State);

impl Place for Object<'_> {
    type Db = Durable;

    fn open(&self, store: &Store) -> std::result::Result<Durable, StoreError> {
        Durable::open(self.0, store)
    }

    fn raw(&self, sql: &str) -> std::result::Result<(), String> {
        self.0.storage().sql().exec(sql, None).map(drop).map_err(|error| error.to_string())
    }
}

#[durable_object]
pub struct Suite {
    state: State,
}

impl DurableObject for Suite {
    fn new(state: State, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, request: Request) -> Result<Response> {
        let path = request.path();
        let (case, step) = path.trim_matches('/').split_once('/').unwrap_or_default();
        let step = step.parse().unwrap_or(STEPS);
        match run(case, step, &Object(&self.state)) {
            Ok(()) => Response::ok("ok"),
            Err(error) => Response::ok(format!("failed: {error}")),
        }
    }
}

/// `/` lists the cases and their steps.
#[event(fetch)]
async fn main(request: Request, env: Env, _context: Context) -> Result<Response> {
    let path = request.path();
    let Some((case, _)) = path.trim_matches('/').split_once('/') else {
        return Response::ok(format!("{STEPS} {}", CASES.join(" ")));
    };
    env.durable_object("SUITE")?.id_from_name(case)?.get_stub()?.fetch_with_request(request).await
}
