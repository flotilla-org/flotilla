//! What flotilla's verbs say beyond what any service's do: which callers may run them and where
//! they run.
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

/// A verb's terms, from `#[verb(...)]`'s `crew(...)`, `crew_only`, `here`, `own_session` and
/// `outside`. A verb saying none of them is the user's alone and runs at its subject's home.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Terms {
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
}
