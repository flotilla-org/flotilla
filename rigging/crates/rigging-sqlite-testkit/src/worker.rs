//! The Worker that runs the suite: `/<case>/<step>` runs that step in the case's own object.

use rigging_sqlite::{Database, Error as StoreError, Store, ToValue, Value, durable::Durable, params};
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

/// What only this driver does: limits it cannot hide are its own errors, and it clears up the parts
/// of long values.
const DURABLE_CASES: &[&str] =
    &["a_rounded_integer_a_write_returns_is_refused", "too_much_for_a_statement_is_refused", "parts_left_over_are_removed"];

const VALUES: Store =
    Store { name: "values", version: 1, prepare: |write, _| write.script("CREATE TABLE item (value ANY) STRICT"), unmarked: None };

fn run_durable(case: &str, step: usize, place: &Object<'_>) -> std::result::Result<(), String> {
    let said = |error: StoreError| error.to_string();
    let db = place.open(&VALUES).map_err(said)?;
    let count = |sql: &str| db.read(|read| read.first(sql, &[], |row| row.get::<i64>(0))).map_err(said);
    let want = |what: &str, holds: bool| if holds { Ok(()) } else { Err(what.to_owned()) };
    match (case, step) {
        ("a_rounded_integer_a_write_returns_is_refused", 0) => {
            let insert = |returning: &str| {
                let sql = format!("INSERT INTO item VALUES (?1) RETURNING {returning}");
                db.write(|write| write.first(&sql, params![i64::MAX], |row| row.get::<Value>(0)))
            };
            want("it is refused", matches!(insert("value"), Err(StoreError::Limit(_))))?;
            want("and undone", count("SELECT count(*) FROM item")? == Some(0))?;
            let text = insert("CAST(value AS TEXT)").map_err(said)?;
            want("as text it is whole", text == Some(Value::Text(i64::MAX.to_string())))
        }
        ("too_much_for_a_statement_is_refused", 0) => {
            let params = [&1i64 as &dyn ToValue; 101];
            let sql = format!("SELECT {}", vec!["?"; 101].join(", "));
            let refused = db.read(|read| read.query(&sql, &params, |_| Ok::<_, StoreError>(())));
            want("101 parameters", matches!(refused, Err(StoreError::Limit(_))))?;
            let sql = format!("SELECT {}", vec![i64::MAX.to_string(); 51].join(", "));
            let refused = db.read(|read| read.query(&sql, &[], |_| Ok::<_, StoreError>(())));
            want("51 columns with a large integer", matches!(refused, Err(StoreError::Limit(_))))
        }
        ("parts_left_over_are_removed", 0) => db
            .write(|write| {
                for byte in [1u8, 2] {
                    write.execute("INSERT INTO item VALUES (?1)", params![vec![byte; 700_000]])?;
                }
                write.execute("DELETE FROM item WHERE value = ?1", params![vec![1u8; 700_000]]).map(drop)
            })
            .map_err(said),
        ("parts_left_over_are_removed", 1) => want("one value's parts", count("SELECT count(*) FROM rigging_sqlite_part")? == Some(1)),
        _ => Ok(()),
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
        let place = Object(&self.state);
        let ran = if DURABLE_CASES.contains(&case) { run_durable(case, step, &place) } else { run(case, step, &place) };
        match ran {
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
        return Response::ok(format!("{STEPS} {}", [CASES, DURABLE_CASES].concat().join(" ")));
    };
    env.durable_object("SUITE")?.id_from_name(case)?.get_stub()?.fetch_with_request(request).await
}
