//! A verb's declaration: a typed operation on a kind of subject says its name, that kind, its
//! parameters, its effect and whether it accepts an invocation id. `#[derive(Verb)]` on the verb's
//! parameter struct generates the declaration, which is the verb's whole signature: there is no
//! separate hand-written description.
//!
//! ```
//! use rigging_verbs_serve::{Address, Kind, ParamType, Service, Verb, VerbEffect};
//!
//! struct Harbour;
//! impl Service for Harbour {
//!     type Caller = String;
//!     type Terms = ();
//!     type Address = Address;
//!     fn address(text: &str) -> Result<Address, String> {
//!         text.parse().map_err(|error: rigging_address::Error| error.to_string())
//!     }
//!     fn kind(address: &Address) -> Kind<'_> {
//!         address.kind()
//!     }
//! }
//!
//! #[derive(Verb)]
//! #[verb(name = "boat.scuttle", subject = "boat", effect = "destructive", invocation, service = Harbour)]
//! #[allow(dead_code)]
//! struct Scuttle {
//!     /// Why the boat
//!     /// is scuttled.
//!     #[param(text)]
//!     reason: String,
//!     #[param(options("slow", "fast"), default = "slow")]
//!     pace: Option<String>,
//! }
//!
//! let declaration = Scuttle::declaration();
//! assert_eq!((declaration.name, declaration.subject), ("boat.scuttle", Kind::new("boat")));
//! assert_eq!(declaration.effect, VerbEffect::Destructive);
//! assert!(declaration.invocation && !declaration.idempotent && !declaration.set);
//! assert_eq!(declaration.result, None);
//! assert_eq!(declaration.params[0].ty, ParamType::Text);
//! assert!(declaration.params[0].required);
//! assert_eq!(declaration.params[0].help, Some("Why the boat is scuttled."));
//! assert_eq!(declaration.params[1].ty, ParamType::Enum);
//! assert_eq!(declaration.params[1].options, ["slow", "fast"]);
//! assert!(!declaration.params[1].required);
//! assert_eq!(declaration.params[1].help, None);
//! ```
use rigging_address::Kind;
use rigging_old_names::{Kind as OldKind, OldName, Was, spoken_to};
use serde_json::{Map, Value};

use crate::Service;

/// What a verb does to its subjects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerbEffect {
    /// Changes nothing.
    Read,
    /// Changes state recoverably.
    Write,
    /// Hard or impossible to undo.
    Destructive,
}

impl VerbEffect {
    pub const ALL: [VerbEffect; 3] = [VerbEffect::Read, VerbEffect::Write, VerbEffect::Destructive];

    pub fn as_str(self) -> &'static str {
        match self {
            VerbEffect::Read => "read",
            VerbEffect::Write => "write",
            VerbEffect::Destructive => "destructive",
        }
    }
}

/// A parameter's type: a flat scalar, an enum of listed options, or the address
/// of a subject of a kind, filled by picking a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamType {
    /// One line of text. (Not `String`: a variant of that name would make every compiler message
    /// in this crate spell the std type `std::string::String`.)
    Str,
    /// Multi-line text.
    Text,
    Integer,
    Number,
    Bool,
    /// One of the declared options.
    Enum,
    /// A structured value, as JSON: a request whose shape flat parameters do not say. A form offers no picker for it; a client
    /// that builds the structure sends it whole.
    Json,
    /// A subject of this kind, as its address or a lenient name. The route checks only
    /// that an address names this kind; the verb resolves the text and answers when it names no
    /// such subject.
    Subject(Kind<'static>),
}

impl ParamType {
    /// The type as the `verbs_params` table spells it: the type's name, or the subject kind.
    pub fn as_str(self) -> &'static str {
        match self {
            ParamType::Str => "string",
            ParamType::Text => "text",
            ParamType::Integer => "integer",
            ParamType::Number => "number",
            ParamType::Bool => "bool",
            ParamType::Enum => "enum",
            ParamType::Json => "json",
            ParamType::Subject(kind) => kind.as_str(),
        }
    }
}

/// One declared parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamDeclaration {
    pub name: &'static str,
    /// The names it had before, still taken.
    pub was: &'static [Was],
    /// What the parameter is, for whoever fills it: the field's doc comment, as every client that
    /// lists the verb shows it.
    pub help: Option<&'static str>,
    pub ty: ParamType,
    /// Required unless the field is an `Option`.
    pub required: bool,
    /// A literal, filled in by the route when the request leaves the parameter unset.
    pub default: Option<&'static str>,
    /// The values an `enum` parameter takes.
    pub options: Vec<&'static str>,
}

/// A native verb's signature, with its service's own terms ([`Service::Terms`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerbDeclaration<T = ()> {
    /// `<subject kind>.<verb>` (a create verb: `<result kind>.<verb>`), stable across wire changes.
    pub name: &'static str,
    /// The names it had before, by which it is still called and never listed.
    pub was: &'static [Was],
    /// The address kind the verb acts on.
    pub subject: Kind<'static>,
    pub effect: VerbEffect,
    /// Whether the verb takes the caller's invocation id into its effect, so a repeat with the
    /// same id runs again and changes nothing new.
    pub invocation: bool,
    /// Whether repeating the verb with the same arguments changes nothing more: a hint for MCP's
    /// `idempotentHint`, never relied on by the route.
    pub idempotent: bool,
    /// Whether one run takes every subject the caller picked, so the verb may be presented with
    /// `picks: set`.
    pub set: bool,
    /// The address kind of the subject the verb creates, for a create verb on a parent.
    pub result: Option<Kind<'static>>,
    /// What the service says of the verb's callers and of where it runs.
    pub terms: T,
    pub params: Vec<ParamDeclaration>,
}

impl<T> VerbDeclaration<T> {
    /// The verb's name and `params` as a side that speaks `version` of `interface` knows them.
    pub fn spoken_to(&self, interface: &str, version: u32, params: Map<String, Value>) -> (&'static str, Map<String, Value>) {
        let param = |name: String| match self.params.iter().find(|param| param.name == name) {
            Some(param) => spoken_to(param.name, param.was, interface, version).to_owned(),
            None => name,
        };
        (spoken_to(self.name, self.was, interface, version), params.into_iter().map(|(name, value)| (param(name), value)).collect())
    }

    /// The old names of the verb and its parameters.
    pub fn old_names(&self) -> impl Iterator<Item = OldName> {
        let params = self.params.iter().flat_map(|param| OldName::each(OldKind::Parameter, self.name, param.name, param.was));
        OldName::each(OldKind::Verb, "", self.name, self.was).chain(params)
    }
}

/// A native verb's parameter struct and, through it, its declaration.
pub trait Verb {
    /// The service serving the verb.
    type Service: Service;

    fn declaration() -> VerbDeclaration<<Self::Service as Service>::Terms>;
}

/// A type a verb parameter may have, and the parameter type it declares.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a verb parameter type",
    note = "parameters are String, bool, integers, floats, a serde_json::Value, or an Address with #[param(subject = \"kind\")], each optionally in an Option"
)]
pub trait Param {
    const TYPE: ParamType;
    const REQUIRED: bool = true;
}

macro_rules! params {
    ($($ty:ty => $param:expr),* $(,)?) => {$(impl Param for $ty { const TYPE: ParamType = $param; })*};
}
params!(
    String => ParamType::Str,
    bool => ParamType::Bool,
    i8 => ParamType::Integer, i16 => ParamType::Integer, i32 => ParamType::Integer, i64 => ParamType::Integer,
    u8 => ParamType::Integer, u16 => ParamType::Integer, u32 => ParamType::Integer, u64 => ParamType::Integer,
    f32 => ParamType::Number, f64 => ParamType::Number,
    Value => ParamType::Json,
);

impl<T: Param> Param for Option<T> {
    const TYPE: ParamType = T::TYPE;
    const REQUIRED: bool = false;
}
