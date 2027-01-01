//! Native verb declarations (#4182 ruling 2 revised, #4197): a typed operation on an ADR 0066
//! subject kind declares its name, subject kind, parameters, effect and whether it accepts an
//! invocation id. `#[derive(Verb)]` on the verb's parameter struct generates the declaration,
//! which is the verb's whole signature: there is no separate hand-written description.
//!
//! ```
//! use flotilla_verbs::{Kind, ParamType, Verb, VerbEffect};
//!
//! #[derive(Verb)]
//! #[verb(name = "convoy.abandon", subject = "convoy", effect = "destructive", invocation)]
//! #[allow(dead_code)]
//! struct Abandon {
//!     /// Why the convoy
//!     /// is abandoned.
//!     #[param(text)]
//!     reason: String,
//!     #[param(options("soft", "hard"), default = "soft")]
//!     mode: Option<String>,
//! }
//!
//! let declaration = Abandon::declaration();
//! assert_eq!((declaration.name, declaration.subject), ("convoy.abandon", Kind::new("convoy")));
//! assert_eq!(declaration.effect, VerbEffect::Destructive);
//! assert!(declaration.invocation && !declaration.idempotent && !declaration.set);
//! assert_eq!(declaration.result, None);
//! assert!(declaration.crew.is_empty() && !declaration.crew_only);
//! assert!(!declaration.own_session && declaration.outside.is_none());
//! assert_eq!(declaration.params[0].ty, ParamType::Text);
//! assert!(declaration.params[0].required);
//! assert_eq!(declaration.params[0].help, Some("Why the convoy is abandoned."));
//! assert_eq!(declaration.params[1].ty, ParamType::Enum);
//! assert_eq!(declaration.params[1].options, ["soft", "hard"]);
//! assert!(!declaration.params[1].required);
//! assert_eq!(declaration.params[1].help, None);
//! ```

use rigging_address::Kind;

/// What a verb does to its subjects (#4182 ruling 7).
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

/// A way a crew caller may reach a verb's subject (#4967). A user's caller reaches every
/// subject; a crew reaches one only through a grant its verb declares, checked by the route
/// against the subject before the verb runs. A verb declaring none is the user's alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CrewGrant {
    /// The crew's own convoy.
    Own,
    /// A convoy the crew started, or one started from a convoy it started, to any depth,
    /// followed down who made each (#4959).
    Started,
    /// The project the crew's convoy works in.
    Project,
    /// A convoy or project of the project the crew currently supervises: stall supervision of
    /// that project is routed to the crew's seat.
    Supervised,
    /// A message addressed to an inbox the crew's session holds (#5002): its seat, or the
    /// project's standing role it holds.
    Inbox,
    /// Any subject of the verb's kind: a session's address, which anyone may send to (#5459), or a
    /// project, where the verb tells of no one project.
    Any,
}

impl CrewGrant {
    pub const ALL: [CrewGrant; 6] =
        [CrewGrant::Own, CrewGrant::Started, CrewGrant::Project, CrewGrant::Supervised, CrewGrant::Inbox, CrewGrant::Any];

    pub fn as_str(self) -> &'static str {
        match self {
            CrewGrant::Own => "own",
            CrewGrant::Started => "started",
            CrewGrant::Project => "project",
            CrewGrant::Supervised => "supervised",
            CrewGrant::Inbox => "inbox",
            CrewGrant::Any => "any",
        }
    }
}

/// A parameter's type (#4182 ruling 8): a flat scalar, an enum of listed options, or the address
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
    /// A structured value, as JSON (#4967): a request whose shape flat parameters do not say,
    /// such as a convoy start's issues and inputs. A form offers no picker for it; a client
    /// that builds the structure sends it whole.
    Json,
    /// A subject of this ADR 0066 kind, as its address or a lenient name. The route checks only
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
    /// What the parameter is, for whoever fills it: the field's doc comment, as every client that
    /// lists the verb shows it (#5152).
    pub help: Option<&'static str>,
    pub ty: ParamType,
    /// Required unless the field is an `Option`.
    pub required: bool,
    /// A literal, filled in by the route when the request leaves the parameter unset.
    pub default: Option<&'static str>,
    /// The values an `enum` parameter takes.
    pub options: Vec<&'static str>,
}

/// A native verb's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerbDeclaration {
    /// `<subject kind>.<verb>` (a create verb: `<result kind>.<verb>`), stable across wire changes.
    pub name: &'static str,
    /// The ADR 0066 address kind the verb acts on.
    pub subject: Kind<'static>,
    pub effect: VerbEffect,
    /// Whether the verb takes the caller's invocation id into its effect, so a repeat with the
    /// same id runs again and changes nothing new (#4182 ruling 7).
    pub invocation: bool,
    /// Whether repeating the verb with the same arguments changes nothing more: a hint for MCP's
    /// `idempotentHint`, never relied on by the route.
    pub idempotent: bool,
    /// Whether one run takes every subject the caller picked, so the verb may be presented with
    /// `picks: set`.
    pub set: bool,
    /// The address kind of the subject the verb creates, for a create verb on a parent.
    pub result: Option<Kind<'static>>,
    /// The ways a crew caller may reach the verb's subjects; empty for a verb only the user runs.
    pub crew: Vec<CrewGrant>,
    /// Whether the verb acts as the crew that calls it, so nobody else can run it: its handler
    /// refuses any other caller, and a client offers it to no person.
    pub crew_only: bool,
    /// Whether the verb runs at the daemon the caller reached, wherever its subject is homed,
    /// rather than at the subject's home: it reads what lies where the caller runs, such as an
    /// artifact's file and the calling crew's session (#4967). The route still checks the
    /// subject against the caller first. Such a verb may itself call a subject's home to run it
    /// there, as `convoy.wait` does (#5089); that call is held open until it answers.
    pub here: bool,
    /// Whether the verb acts on the session that calls it (#5459): the route takes its subject from
    /// the caller's connection, so a request names none, and refuses a caller with no session of
    /// its own, or one naming another's.
    pub own_session: bool,
    /// The verb a session flotilla did not start runs instead of this one, which the route refuses
    /// it (#5459); none for a verb it may run.
    pub outside: Option<&'static str>,
    pub params: Vec<ParamDeclaration>,
}

/// A native verb's parameter struct and, through it, its declaration.
pub trait Verb {
    fn declaration() -> VerbDeclaration;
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
    serde_json::Value => ParamType::Json,
);

impl<T: Param> Param for Option<T> {
    const TYPE: ParamType = T::TYPE;
    const REQUIRED: bool = false;
}
