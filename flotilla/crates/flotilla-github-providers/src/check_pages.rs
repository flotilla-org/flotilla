//! Every check on the commits of one GraphQL batch, read a page at a time.
use std::collections::{BTreeMap, HashMap};

use flotilla_change_request::observation::{GithubCheck, GithubCommit, GithubPage, GithubRollup};
use flotilla_provider_runtime::{reply_field::Field, ObservationError};

type Checks = Vec<Field<GithubCheck>>;
type Contexts = Field<GithubPage<GithubCheck>>;

fn contexts(rollup: Field<GithubRollup>) -> Contexts {
    rollup.into_value().map(|rollup| rollup.contexts).unwrap_or_default()
}

struct Unfinished {
    alias: String,
    oid: String,
    cursor: String,
    checks: Checks,
}

/// The checks of a batch's commits, each under its alias in the query. The caller makes the
/// queries: [`Self::next_query`] asks for the next page of every commit that has one, so a batch
/// costs as many as its longest list has further pages. Pages are read from the commit the first
/// page named, so a push between two pages cannot mix two commits' checks.
#[derive(Default)]
pub(crate) struct CheckPages {
    unfinished: Vec<Unfinished>,
    outcomes: BTreeMap<String, Result<Checks, ObservationError>>,
}

impl CheckPages {
    /// Starts from each commit's `oid` and first page, which it takes. One that no check has
    /// reported on has no outcome.
    pub(crate) fn new<'a>(commits: impl IntoIterator<Item = (String, &'a mut GithubCommit)>) -> Self {
        let mut pages = Self::default();
        for (alias, commit) in commits {
            let rollup = commit.status_check_rollup.take();
            if rollup.is_present() && !rollup.is_null() {
                pages.add(alias, commit.oid.as_deref(), Vec::new(), contexts(rollup));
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
    pub(crate) fn accept(&mut self, mut reply: Result<HashMap<String, Field<GithubCommit>>, ObservationError>) {
        for Unfinished { alias, oid, checks, .. } in std::mem::take(&mut self.unfinished) {
            match &mut reply {
                Ok(commits) => {
                    let commit = commits.remove(&alias).and_then(Field::into_value).unwrap_or_default();
                    self.add(alias, Some(&oid), checks, contexts(commit.status_check_rollup));
                }
                Err(error) => {
                    self.outcomes.insert(alias, Err(error.clone()));
                }
            }
        }
    }

    /// Each commit's checks: all of them, or why some were not read.
    pub(crate) fn into_outcomes(self) -> BTreeMap<String, Result<Checks, ObservationError>> {
        self.outcomes
    }

    fn add(&mut self, alias: String, oid: Option<&str>, mut checks: Checks, contexts: Contexts) {
        let cursor = (|| {
            // A null check is one GitHub could not read.
            let contexts = contexts.into_value().unwrap_or_default();
            let nodes = contexts.nodes.into_value().filter(|nodes| nodes.iter().all(|check| check.get().is_some()));
            checks.extend(nodes.ok_or("check page is missing checks")?);
            let page = contexts.page_info.into_value().unwrap_or_default();
            if !page.has_next_page.into_value().ok_or("check page does not say whether more follow")? {
                return Ok(None);
            }
            let oid = oid.ok_or("check page names no commit")?;
            let cursor = page.end_cursor.into_value().ok_or("check page has no cursor to the next")?;
            Ok::<_, &str>(Some((oid.to_owned(), cursor)))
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
