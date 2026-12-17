//! What a Described Table's rows are read within, and the request a source
//! raises for its host to open the watch.

/// What a Described Table's rows are read within: a namespace, which every
/// request needs (a request without one silently gets no rows), fixed
/// `where` clauses and the values of the variables they name. There is no
/// default, so a source can't be built without
/// a namespace:
///
/// ```compile_fail
/// let scope = binnacle_described::Scope::default();
/// ```
///
/// ```compile_fail
/// let scope = binnacle_described::Scope { namespace: String::new(), wheres: Vec::new(), bindings: Vec::new() };
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    namespace: String,
    wheres: Vec<String>,
    bindings: Vec<(String, String)>,
}

impl Scope {
    /// The rows of `namespace`, flotilla's own records being in
    /// `flotilla`.
    ///
    /// # Panics
    ///
    /// If `namespace` is empty.
    pub fn new(namespace: impl Into<String>) -> Scope {
        let namespace = namespace.into();
        assert!(!namespace.is_empty(), "a Scope needs a namespace");
        Scope {
            namespace,
            wheres: Vec::new(),
            bindings: Vec::new(),
        }
    }

    /// This scope narrowed by a `where` clause in the condition language
    /// flotillad speaks (a strict subset of CEL, `rigging-condition`), such
    /// as `status.phase == "Active"`, passed on unchanged as a `scope`
    /// clause: the rows' Totals count within it.
    pub fn with_where(mut self, clause: impl Into<String>) -> Scope {
        self.wheres.push(clause.into());
        self
    }

    /// This scope with variable `variable` bound to `value` in every
    /// clause the watch sends, such as [`binnacle_core::ROW_SUBJECT`] to
    /// a subject's address. The server refuses a clause naming a variable
    /// that is not bound (`invalid_filter`).
    pub fn with_binding(mut self, variable: impl Into<String>, value: impl Into<String>) -> Scope {
        self.bindings.push((variable.into(), value.into()));
        self
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn wheres(&self) -> &[String] {
        &self.wheres
    }

    pub fn bindings(&self) -> &[(String, String)] {
        &self.bindings
    }
}

/// The most rows a watch asks for. A table with more is shown partial.
pub const ROW_CAP: u64 = 10_000;

/// Something a source asks its host to do, since it does no I/O itself.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostRequest {
    /// Open the rows stream, or open it again after it ended, with other
    /// `where` clauses or for other columns' Distinct Values, and feed each
    /// message back. A host opening it again drops the stream open before
    /// it feeds the new one's messages.
    OpenWatch(WatchRequest),
    /// Run a verb: `POST {path}` with the body, then feed back the answer
    /// (`DescribedSource::verb_answered`), or that none came
    /// (`DescribedSource::verb_lost`).
    InvokeVerb(VerbRequest),
    /// Read how a verb's run the server took on with a `202` goes: `GET
    /// {path}`, fed back as an `InvokeVerb`'s answer is. The source asks
    /// again after each answer that leaves a subject waiting: the host
    /// paces these reads, and gives up with `DescribedSource::verb_lost`.
    FollowCommand(CommandRequest),
}

/// One run of verb `name` on `subjects` (ADR 0066 addresses), its
/// invocation id new each time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerbRequest {
    pub name: String,
    pub invocation: String,
    pub subjects: Vec<String>,
    pub params: serde_json::Map<String, serde_json::Value>,
}

impl VerbRequest {
    /// `/verbs/{name}`, the name percent-encoded.
    pub fn path(&self) -> String {
        format!("/verbs/{}", encode(&self.name))
    }

    /// The invocation as JSON.
    pub fn body(&self) -> Vec<u8> {
        let invocation = rigging_verbs::wire::Invocation {
            invocation: self.invocation.clone(),
            subjects: self.subjects.clone(),
            params: self.params.clone(),
        };
        serde_json::to_vec(&invocation).expect("an invocation is JSON")
    }
}

/// Command `command`, which carries on invocation `invocation`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRequest {
    pub invocation: String,
    pub command: String,
}

impl CommandRequest {
    /// `/v1/commands/{command}`, the id percent-encoded.
    pub fn path(&self) -> String {
        format!("/v1/commands/{}", encode(&self.command))
    }
}

/// A request for a table's rows and their changes as they come: `GET
/// {path}?{query}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchRequest {
    pub table: String,
    pub scope: Scope,
    /// The clauses the rows' conditions are sent as.
    pub wheres: Vec<String>,
    /// The fields whose Distinct Values the server sends: those that allow
    /// `in`.
    pub values: Vec<String>,
    pub limit: u64,
}

impl WatchRequest {
    /// `/tables/{table}/rows`, the table's name percent-encoded.
    pub fn path(&self) -> String {
        format!("/tables/{}/rows", encode(&self.table))
    }

    /// `watch&limit=10000&namespace=…&count=exact`, then a `values=…` for
    /// each field, a `scope=…` for each of the Scope's clauses, a
    /// `bind.{variable}=…` for each of its bindings and a `where=…` for
    /// each of the filter's, each value percent-encoded. The
    /// server keeps the rows every clause keeps, and counts the total over
    /// the `scope` clauses alone.
    pub fn query(&self) -> String {
        let mut query = format!(
            "watch&limit={}&namespace={}&count=exact",
            self.limit,
            encode(self.scope.namespace())
        );
        let params = (self.values.iter().map(|v| ("values", v)))
            .chain(self.scope.wheres().iter().map(|c| ("scope", c)));
        for (name, value) in params {
            query.push_str(&format!("&{name}={}", encode(value)));
        }
        for (variable, value) in self.scope.bindings() {
            query.push_str(&format!("&bind.{}={}", encode(variable), encode(value)));
        }
        for clause in &self.wheres {
            query.push_str(&format!("&where={}", encode(clause)));
        }
        query
    }

    /// The path and query together.
    pub fn target(&self) -> String {
        format!("{}?{}", self.path(), self.query())
    }
}

/// `text` percent-encoded but for RFC 3986's unreserved characters.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
