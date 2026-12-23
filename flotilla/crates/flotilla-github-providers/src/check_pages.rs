//! Every check on the commits of one GraphQL batch, read a page at a time.
use std::collections::BTreeMap;

use flotilla_provider_runtime::ObservationError;
use serde_json::Value;

struct Unfinished {
    alias: String,
    oid: String,
    cursor: String,
    checks: Vec<Value>,
}

/// The checks of a batch's commits, each under its alias in the query. The caller makes the
/// queries: [`Self::next_query`] asks for the next page of every commit that has one, so a batch
/// costs as many as its longest list has further pages. Pages are read from the commit the first
/// page named, so a push between two pages cannot mix two commits' checks.
#[derive(Default)]
pub(crate) struct CheckPages {
    unfinished: Vec<Unfinished>,
    outcomes: BTreeMap<String, Result<Vec<Value>, ObservationError>>,
}

impl CheckPages {
    /// Starts from each commit's `oid` and first page. One that no check has reported on has no
    /// outcome.
    pub(crate) fn new<'a>(commits: impl IntoIterator<Item = (String, &'a Value)>) -> Self {
        let mut pages = Self::default();
        for (alias, commit) in commits {
            let rollup = &commit["statusCheckRollup"];
            if !rollup.is_null() {
                pages.add(alias, commit["oid"].as_str(), Vec::new(), &rollup["contexts"]);
            }
        }
        pages
    }

    /// The query for the next pages, reading `selection` of each, and how many commits it is for.
    pub(crate) fn next_query(&self, scope: &str, selection: &str) -> Result<Option<(String, usize)>, String> {
        if self.unfinished.is_empty() {
            return Ok(None);
        }
        let quoted = |value: &str| serde_json::to_string(value).map_err(|error| error.to_string());
        let (owner, name) = scope.split_once('/').ok_or("GitHub repository must have owner/name scope")?;
        let mut query =
            format!("query {{ rateLimit {{ cost remaining resetAt }} repository(owner:{},name:{}) {{", quoted(owner)?, quoted(name)?);
        for Unfinished { alias, oid, cursor, .. } in &self.unfinished {
            query.push_str(&format!(
                " {alias}: object(oid:{}) {{ ... on Commit {{ statusCheckRollup {{ contexts(first:100,after:{}) {{ {selection} }} }} }} }}",
                quoted(oid)?,
                quoted(cursor)?
            ));
        }
        query.push_str(" } }");
        Ok(Some((query, self.unfinished.len())))
    }

    /// Takes the reply to [`Self::next_query`]. A page missing from it is its own commit's
    /// failure; an error is every unfinished commit's.
    pub(crate) fn accept(&mut self, reply: Result<Value, ObservationError>) {
        for Unfinished { alias, oid, checks, .. } in std::mem::take(&mut self.unfinished) {
            match &reply {
                Ok(document) => {
                    let contexts = &document["data"]["repository"][&alias]["statusCheckRollup"]["contexts"];
                    self.add(alias, Some(&oid), checks, contexts);
                }
                Err(error) => {
                    self.outcomes.insert(alias, Err(error.clone()));
                }
            }
        }
    }

    /// Each commit's checks: all of them, or why some were not read.
    pub(crate) fn into_outcomes(self) -> BTreeMap<String, Result<Vec<Value>, ObservationError>> {
        self.outcomes
    }

    fn add(&mut self, alias: String, oid: Option<&str>, mut checks: Vec<Value>, contexts: &Value) {
        let cursor = (|| {
            // A null check is one GitHub could not read.
            let nodes = contexts["nodes"].as_array().filter(|nodes| nodes.iter().all(Value::is_object));
            checks.extend(nodes.ok_or("check page is missing checks")?.iter().cloned());
            let page = &contexts["pageInfo"];
            if !page["hasNextPage"].as_bool().ok_or("check page does not say whether more follow")? {
                return Ok(None);
            }
            let oid = oid.ok_or("check page names no commit")?;
            let cursor = page["endCursor"].as_str().ok_or("check page has no cursor to the next")?;
            Ok::<_, &str>(Some((oid.to_owned(), cursor.to_owned())))
        })();
        match cursor {
            Ok(Some((oid, cursor))) => self.unfinished.push(Unfinished { alias, oid, cursor, checks }),
            Ok(None) => {
                self.outcomes.insert(alias, Ok(checks));
            }
            Err(error) => {
                self.outcomes.insert(alias, Err(error.into()));
            }
        }
    }
}
