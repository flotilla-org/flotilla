//! Who a call is from, and how one host tells another.

use std::fmt;

use flotilla_address::{Address, Kind};
use flotilla_schema::By;
use serde::{Deserialize, Serialize};

use crate::{CallerCrew, CallerHost, CallerProcess};

/// Who a call is from, as the host it reached knows it: a daemon makes one from a connection in one
/// place, and what the call changes is recorded as asked for by [`Self::by`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "WireCaller", into = "WireCaller")]
pub struct CommandCaller {
    /// A person, a crew's session, the session of an agent flotilla did not start, or someone not
    /// known. Nobody where a host calls for itself.
    pub by: By,
    pub process: Option<CallerProcess>,
    pub crew: Option<CallerCrew>,
    /// Another host's flotillad, arriving through this host's front door, acting for whom the rest
    /// names.
    pub host: Option<CallerHost>,
    /// The Tender instance a person of the fleet calls through, as the fleet's designation lists
    /// it for them (#4981). It is traced, and recorded nowhere.
    pub via: Option<CallerHost>,
    /// It is an agent flotilla did not start on the connection its messages reach it by (`flotilla
    /// mcp`, #5323). Known only to the host it calls.
    pub hears: bool,
}

impl CommandCaller {
    /// What a call this host makes of another names it for: whoever asked for the work that makes it.
    /// None for the host's own work.
    pub fn asking() -> Option<Self> {
        Self { by: By::current(), ..Self::default() }.forwarded()
    }

    /// Whom a call this host passes on for this caller names. None where the caller is a host
    /// calling for itself: the call is then this host's own, as one nobody asked for.
    pub fn forwarded(self) -> Option<Self> {
        (!self.by.is_nobody()).then_some(self)
    }

    /// The agent session it calls as, where flotilla did not start it (#5323): it may do what a
    /// person at its machine may, and is recorded as itself. A crew has none here.
    pub fn session(&self) -> Option<Address> {
        self.by.address().filter(|address| self.crew.is_none() && address.kind() == Kind::Session)
    }

    /// Who it is to a reader: `person:<name>`, a session's address, or that it is not known.
    pub fn who(&self) -> &str {
        self.by.who()
    }
}

impl fmt::Display for CommandCaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(via) = &self.via {
            write!(f, "{} via {}", self.who(), via.name)?;
            return match &self.host {
                Some(host) => write!(f, " from host:{}", host.name),
                None => Ok(()),
            };
        }
        if let Some(host) = &self.host {
            return write!(f, "host:{}", host.name);
        }
        if let Some(crew) = &self.crew {
            return write!(f, "crew:{}/{}/{}/{}#{}", crew.namespace, crew.convoy, crew.vessel, crew.role, crew.crew_id);
        }
        match &self.process {
            Some(process) if self.session().is_none() => write!(f, "{} (uid={}, pid={})", self.who(), process.uid, process.pid),
            _ => f.write_str(self.who()),
        }
    }
}

/// A caller as one host tells another whom it acts for.
///
/// Shim `caller-principal`: a host below [`crate::versions::HOSTS_NAME_WHO_ASKED`] says who by a
/// principal and by the session a start records, and reads nothing else. Both are written beside
/// `by`, and read where `by` is absent.
#[derive(Serialize, Deserialize)]
struct WireCaller {
    #[serde(default, skip_serializing_if = "By::is_nobody")]
    by: By,
    #[serde(default)]
    principal_ref: Option<Principal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process: Option<CallerProcess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    crew: Option<WireCrew>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<CallerHost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<CallerHost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<Started>,
}

#[derive(Serialize, Deserialize)]
struct WireCrew {
    #[serde(flatten)]
    crew: CallerCrew,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_by: Option<Started>,
}

/// A person by the name an earlier build knows them by.
#[derive(Serialize, Deserialize)]
struct Principal {
    namespace: String,
    name: String,
}

/// What an earlier build recorded of who started a convoy. The thread is on the session's own record.
#[derive(Serialize, Deserialize)]
struct Started {
    #[serde(default)]
    harness: String,
    #[serde(default)]
    thread: String,
    session: String,
}

/// The names an earlier build gave whoever it did not know.
const UNKNOWN: [&str; 2] = ["implicit", "operator"];

impl From<CommandCaller> for WireCaller {
    fn from(caller: CommandCaller) -> Self {
        let address = caller.by.address();
        let started = address.as_ref().filter(|address| address.kind() == Kind::Session);
        let mut started = started.map(|session| Started { harness: String::new(), thread: String::new(), session: session.to_string() });
        let person = address.filter(|address| address.kind() == Kind::Person);
        let name = person.map_or_else(|| UNKNOWN[0].to_owned(), |person| person.name().to_owned());
        let namespace = caller.crew.as_ref().map_or_else(|| "flotilla".to_owned(), |crew| crew.namespace.clone());
        WireCaller {
            crew: caller.crew.map(|crew| WireCrew { crew, started_by: started.take() }),
            session: started,
            by: caller.by,
            principal_ref: Some(Principal { namespace, name }),
            process: caller.process,
            host: caller.host,
            via: caller.via,
        }
    }
}

impl From<WireCaller> for CommandCaller {
    fn from(wire: WireCaller) -> Self {
        let WireCaller { by, principal_ref, process, crew, host, via, session } = wire;
        let (crew, started) = crew.map(|WireCrew { crew, started_by }| (crew, started_by)).unzip();
        let by = match (by, started.flatten().or(session), principal_ref) {
            (By::Nobody, Some(started), _) => By::Known(started.session.into()),
            (By::Nobody, None, Some(principal)) if crew.is_none() && !UNKNOWN.contains(&principal.name.as_str()) => {
                By::person(&principal.name)
            }
            (By::Nobody, None, _) => By::NotKnown,
            (by, ..) => by,
        };
        CommandCaller { by, process, crew, host, via, hears: false }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn crew() -> CallerCrew {
        let named = CallerCrew::builder().namespace("flotilla".into()).convoy("c".into()).vessel("v".into());
        named.role("coder".into()).crew_id("s#1".into()).build()
    }

    fn session(address: &str) -> By {
        By::Known(address.into())
    }

    const CREW: &str = "host:h/convoy:c/role:coder/session:s%231";
    const OUTSIDE: &str = "host:h/session:outside-1";

    // Behaviour (#5696): who a host acts for reaches a host of this build whole, and one of an
    // earlier build by the principal and the starting session it reads.
    #[test]
    fn a_caller_is_told_to_either_build() {
        let person = CommandCaller { by: By::person("ada"), ..Default::default() };
        let unknown = CommandCaller { by: By::NotKnown, ..Default::default() };
        let agent = CommandCaller { by: session(OUTSIDE), ..Default::default() };
        let of_crew = CommandCaller { by: session(CREW), crew: Some(crew()), ..Default::default() };
        for caller in [&person, &unknown, &agent, &of_crew] {
            let wire = serde_json::to_value(caller).expect("encodes");
            assert_eq!(serde_json::from_value::<CommandCaller>(wire).expect("decodes"), *caller);
        }
        let old = |caller: &CommandCaller| serde_json::to_value(caller).expect("encodes");
        assert_eq!(old(&person)["principal_ref"], json!({"namespace": "flotilla", "name": "ada"}));
        assert_eq!(old(&unknown)["principal_ref"]["name"], "implicit");
        assert_eq!(old(&agent)["session"], json!({"harness": "", "thread": "", "session": OUTSIDE}));
        assert_eq!(old(&of_crew)["crew"]["started_by"]["session"], CREW);
        assert_eq!(old(&of_crew)["crew"]["convoy"], "c");
    }

    // Behaviour (#5696): what an earlier build says of its caller names the same person or session,
    // and whoever it did not know is not known here, by neither of the names it gave them.
    #[test]
    fn an_earlier_builds_caller_is_read() {
        let read = |wire: serde_json::Value| serde_json::from_value::<CommandCaller>(wire).expect("decodes").by;
        let principal = |name: &str| json!({"namespace": "flotilla", "name": name});
        let started = |session: &str| json!({"harness": "claude-code", "thread": "t", "session": session});
        assert_eq!(read(json!({"principal_ref": principal("ada")})), By::person("ada"));
        assert_eq!(read(json!({"principal_ref": principal("implicit")})), By::NotKnown);
        assert_eq!(read(json!({"principal_ref": principal("operator")})), By::NotKnown);
        assert_eq!(read(json!({"principal_ref": principal("implicit"), "session": started(OUTSIDE)})), session(OUTSIDE));
        let mut of_crew = serde_json::to_value(crew()).expect("encodes");
        assert_eq!(read(json!({"principal_ref": principal("implicit"), "crew": of_crew.clone()})), By::NotKnown);
        of_crew["started_by"] = started(CREW);
        assert_eq!(read(json!({"principal_ref": principal("implicit"), "crew": of_crew})), session(CREW));
    }
}
