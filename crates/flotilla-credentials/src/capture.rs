//! Credentials in a captured vessel: its egress goes through a proxy that writes each bound
//! credential onto the vessel's requests, so the vessel itself holds none. Tools that want a
//! value get [`PLACEHOLDER`]; git gets nothing, since the proxy authorises its every request.

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;

/// What a tool in a captured vessel is given where it expects a token. The proxy replaces the
/// header it lands in.
pub const PLACEHOLDER: &str = "flotilla-captured-placeholder";

/// The proxy a captured vessel's egress goes through, as credential delivery puts to it.
pub trait CapturedEgress: Send + Sync {
    /// Whether `environment`'s egress is captured.
    fn captured(&self, environment: &str) -> bool;

    /// Puts `credential` as the material behind `headers`, bound to `environment`'s client, in
    /// place of any it put under the same name. `shared` credentials are this daemon's, for every
    /// vessel it binds them to; the others are the vessel's own, and go with it.
    fn put<'a>(&'a self, environment: &'a str, credential: CapturedCredential<'a>) -> BoxFuture<'a, Result<(), String>>;
}

/// One credential the proxy injects.
pub struct CapturedCredential<'a> {
    /// The credential's name, unique per environment, or per daemon when `shared`.
    pub name: &'a str,
    pub shared: bool,
    pub headers: Vec<InjectedHeader>,
    pub material: &'a str,
    pub expires_at: Option<DateTime<Utc>>,
}

/// A header written on requests to one destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InjectedHeader {
    /// `host:port`.
    pub destination: String,
    pub name: &'static str,
    pub form: HeaderForm,
}

/// How the material becomes the header's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderForm {
    Bearer,
    Basic { username: String },
    Raw,
}

/// A GitHub token, as git and the API each take it.
pub fn github() -> Vec<InjectedHeader> {
    vec![
        InjectedHeader {
            destination: "github.com:443".into(),
            name: "authorization",
            form: HeaderForm::Basic { username: "x-access-token".into() },
        },
        InjectedHeader { destination: "api.github.com:443".into(), name: "authorization", form: HeaderForm::Bearer },
    ]
}
