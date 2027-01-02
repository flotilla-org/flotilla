//! A workspace's slots, their plans, portable Target Resolutions and its
//! Workspace Overlay. Every call names a registered workspace.
use super::*;
use tender_types::PublicationId;
use wheelhouse_core::managed::SlotPlan;
use wheelhouse_core::slots::SlotInfo;
use wheelhouse_core::suggested_layout::{
    legacy_cleat_command, CleatTransport, CommandLine, Content, Facet, LocalRecipe, RebindPolicy, ViewSpec,
};
use wheelhouse_core::target_resolution::SavedResolution;
use wheelhouse_core::workspace_sync::follows_provider;

/// A View Spec's content: a local command (argv when argc is nonzero, else
/// the shell line in command; optional cwd).
pub const WHEELHOUSE_SLOT_COMMAND: u32 = 0;
/// A local file (path).
pub const WHEELHOUSE_SLOT_FILE: u32 = 1;
/// A URL (url).
pub const WHEELHOUSE_SLOT_URL: u32 = 2;
/// A Jackstay view (launcher and endpoint).
pub const WHEELHOUSE_SLOT_JACKSTAY: u32 = 3;
/// A provider facet: the facet of entity's Suggested Layout.
pub const WHEELHOUSE_SLOT_FACET: u32 = 4;
/// A direct Cleat packet view of a session, through the Tender Binding of its
/// daemon's publication (cleat_scope, cleat_name, cleat_session; cleat_socket
/// is the Binding's socket on this machine, output only).
pub const WHEELHOUSE_SLOT_CLEAT_BINDING: u32 = 5;
/// An agent thread watched over the Agent View protocol (endpoint,
/// agent_thread, and agent_transport and agent_host). endpoint is a Local
/// Endpoint's socket or, where agent_transport is "tender", the producer's
/// Tender publication, <scope>:<name>, whichever host carries it.
pub const WHEELHOUSE_SLOT_AGENT_SESSION: u32 = 6;
/// State document document_key of the agent session the host slot
/// relative_to shows now (#706): it follows the host, and is HELD while the
/// host has none. A plan resolves it to WHEELHOUSE_SLOT_AGENT_DOCUMENT.
pub const WHEELHOUSE_SLOT_HOST_DOCUMENT: u32 = 7;
/// State document document_key of an agent thread, reached as
/// WHEELHOUSE_SLOT_AGENT_SESSION's is: a subagent's, or a pinned View's.
pub const WHEELHOUSE_SLOT_AGENT_DOCUMENT: u32 = 8;
/// What the workspace's variable relative_to holds (wheelhouse_select): HELD
/// while that is nothing. A plan resolves it to what the item is about, or to
/// WHEELHOUSE_SLOT_TEXT.
pub const WHEELHOUSE_SLOT_SELECTION: u32 = 9;
/// Markdown by value (text).
pub const WHEELHOUSE_SLOT_TEXT: u32 = 10;

/// A rebind closes the instance it replaces.
pub const WHEELHOUSE_REBIND_REPLACE: u32 = 0;
/// A rebind keeps the instance it replaces reachable (a plan's previous)
/// until wheelhouse_slot_release_previous.
pub const WHEELHOUSE_REBIND_KEEP_PREVIOUS: u32 = 1;
/// A rebind asks the user first; declining is completing the update
/// unsuccessfully.
pub const WHEELHOUSE_REBIND_ASK: u32 = 2;

/// The user overrode the slot's content: it no longer follows the provider.
pub const WHEELHOUSE_SLOT_FLAG_DETACHED: u32 = 1;
/// The provider's content for the key is not what the user's override or
/// tombstone was made against: an override still wins, and a tombstone no
/// longer hides the slot. Setting, removing or reattaching settles it.
pub const WHEELHOUSE_SLOT_FLAG_CHANGED: u32 = 2;
/// The provider removed this overridden slot; it is kept as the user's own.
pub const WHEELHOUSE_SLOT_FLAG_REMOVED: u32 = 4;
/// The user changed the slot's rebind policy.
pub const WHEELHOUSE_SLOT_FLAG_REBIND: u32 = 8;
/// The slot shows another Facet of its entity than the provider's; it still
/// follows the provider.
pub const WHEELHOUSE_SLOT_FLAG_FACET: u32 = 16;

const _: () = {
    use wheelhouse_core::slots::flag;
    assert!(WHEELHOUSE_SLOT_FLAG_DETACHED == flag::DETACHED);
    assert!(WHEELHOUSE_SLOT_FLAG_CHANGED == flag::CHANGED);
    assert!(WHEELHOUSE_SLOT_FLAG_REMOVED == flag::REMOVED);
    assert!(WHEELHOUSE_SLOT_FLAG_REBIND == flag::REBIND);
    assert!(WHEELHOUSE_SLOT_FLAG_FACET == flag::FACET);
};

/// A View Spec, or a resolution's recipe (whose presentation and role are
/// unset).
/// Fields its content kind doesn't use are ignored on input and empty on
/// output. presentation is an open vocabulary ("terminal", "web", ...).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ViewSpecView {
    pub content: u32,
    pub entity: EntityView,
    pub facet: Text,
    /// A shell command line. On output with argv, argv as the line for the
    /// shell Cleat runs a terminal's command in; on input with argv, ignored.
    pub command: Text,
    pub argv: *const Text,
    pub argc: usize,
    pub has_cwd: u32,
    pub cwd: Text,
    pub path: Text,
    pub url: Text,
    pub launcher: Text,
    pub endpoint: Text,
    pub has_presentation: u32,
    pub presentation: Text,
    /// What the View is for ("agent", "files", ...; open vocabulary), which
    /// Workspace Layouts arrange by.
    pub has_role: u32,
    pub role: Text,
    /// WHEELHOUSE_SLOT_CLEAT_BINDING: the publication's scope and name, the
    /// session, and (output only) the Binding's socket on this machine, empty
    /// when this machine has no Tender runtime directory to compute it from.
    pub cleat_scope: Text,
    pub cleat_name: Text,
    pub cleat_socket: Text,
    pub cleat_session: Text,
    /// Input only, for views saved before Tender publications (#789): the
    /// transport ("local" or "ssh"), host, runtime root and daemon a
    /// WHEELHOUSE_SLOT_CLEAT_BINDING with no cleat_scope names. It opens as the
    /// command that reached the session. Remove with
    /// `suggested_layout::legacy_cleat_command`.
    pub cleat_transport: Text,
    pub cleat_host: Text,
    pub cleat_runtime_root: Text,
    pub cleat_daemon: Text,
    pub agent_thread: Text,
    /// WHEELHOUSE_SLOT_AGENT_SESSION: "local" (or empty), "tender",
    /// "flotillad" (a session's saved conversation: agent_thread is the
    /// session's address, endpoint the flotillad's publication, or "local"),
    /// or "ssh", which a saved View may still name and nothing reads; and the
    /// ssh destination, empty for any other.
    pub agent_transport: Text,
    pub agent_host: Text,
    /// WHEELHOUSE_SLOT_HOST_DOCUMENT: the host slot's key.
    /// WHEELHOUSE_SLOT_SELECTION: the name of the variable it shows.
    pub relative_to: Text,
    /// WHEELHOUSE_SLOT_SELECTION: the Facet of what the item is about to show
    /// before what it opens on; empty for none.
    pub prefer: Text,
    /// WHEELHOUSE_SLOT_HOST_DOCUMENT and _AGENT_DOCUMENT: the state
    /// document's key, such as "checklist".
    pub document_key: Text,
    /// WHEELHOUSE_SLOT_TEXT: the Markdown.
    pub text: Text,
}

impl ViewSpecView {
    fn empty() -> Self {
        Self {
            content: WHEELHOUSE_SLOT_COMMAND,
            entity: EntityView::empty(),
            facet: Text::borrowed(""),
            command: Text::borrowed(""),
            argv: ptr::null(),
            argc: 0,
            has_cwd: 0,
            cwd: Text::borrowed(""),
            path: Text::borrowed(""),
            url: Text::borrowed(""),
            launcher: Text::borrowed(""),
            endpoint: Text::borrowed(""),
            has_presentation: 0,
            presentation: Text::borrowed(""),
            has_role: 0,
            role: Text::borrowed(""),
            cleat_scope: Text::borrowed(""),
            cleat_name: Text::borrowed(""),
            cleat_socket: Text::borrowed(""),
            cleat_session: Text::borrowed(""),
            cleat_transport: Text::borrowed(""),
            cleat_host: Text::borrowed(""),
            cleat_runtime_root: Text::borrowed(""),
            cleat_daemon: Text::borrowed(""),
            agent_thread: Text::borrowed(""),
            agent_transport: Text::borrowed(""),
            agent_host: Text::borrowed(""),
            relative_to: Text::borrowed(""),
            prefer: Text::borrowed(""),
            document_key: Text::borrowed(""),
            text: Text::borrowed(""),
        }
    }

    pub(crate) unsafe fn read(&self) -> Result<ViewSpec, String> {
        let content = match self.content {
            WHEELHOUSE_SLOT_FACET => Content::ProviderFacet { entity: self.entity.read()?, facet: self.facet.read()? },
            WHEELHOUSE_SLOT_COMMAND => {
                let argv = slice(self.argv, self.argc)?.iter().map(|arg| arg.read()).collect::<Result<Vec<_>, _>>()?;
                Content::Local(LocalRecipe::Command {
                    line: if argv.is_empty() { CommandLine::Shell(self.command.read()?) } else { CommandLine::Argv(argv) },
                    cwd: if self.has_cwd != 0 { Some(self.cwd.read()?) } else { None },
                })
            }
            WHEELHOUSE_SLOT_FILE => Content::Local(LocalRecipe::File { path: self.path.read()? }),
            WHEELHOUSE_SLOT_URL => Content::Local(LocalRecipe::Url { url: self.url.read()? }),
            WHEELHOUSE_SLOT_JACKSTAY => {
                Content::Local(LocalRecipe::Jackstay { launcher: self.launcher.read()?, endpoint: self.endpoint.read()? })
            }
            WHEELHOUSE_SLOT_CLEAT_BINDING if self.cleat_scope.read()?.is_empty() && !self.cleat_transport.read()?.is_empty() => {
                let transport = self.cleat_transport.read()?;
                let (host, runtime_root, daemon, session) =
                    (self.cleat_host.read()?, self.cleat_runtime_root.read()?, self.cleat_daemon.read()?, self.cleat_session.read()?);
                let transport = CleatTransport::parse(&transport).ok_or_else(|| format!("unknown Cleat transport {transport:?}"))?;
                if let Some(field) = wheelhouse_core::suggested_layout::invalid_legacy_cleat_field(&host, &runtime_root, &daemon, &session)
                {
                    return Err(format!("a saved Cleat session's {field} is unusable"));
                }
                Content::Local(legacy_cleat_command(transport, &host, &runtime_root, &daemon, &session))
            }
            WHEELHOUSE_SLOT_CLEAT_BINDING if self.cleat_scope.read()?.is_empty() => {
                return Err("a Cleat binding names its publication: cleat_scope is empty".to_owned());
            }
            WHEELHOUSE_SLOT_CLEAT_BINDING => Content::Local(LocalRecipe::CleatBinding {
                scope: self.cleat_scope.read()?,
                name: self.cleat_name.read()?,
                session: self.cleat_session.read()?,
            }),
            WHEELHOUSE_SLOT_AGENT_SESSION => {
                let thread = self.agent_thread.read()?;
                Content::Local(match agent_endpoint(&self.agent_transport.read()?, self.endpoint.read()?)? {
                    AgentEndpoint::Flotillad(daemon) => LocalRecipe::SavedConversation { daemon, session: thread },
                    AgentEndpoint::Published(id) => LocalRecipe::AgentBinding { scope: id.scope.0, name: id.name, thread },
                    AgentEndpoint::At(transport, endpoint) => {
                        LocalRecipe::AgentSession { transport, host: self.agent_host.read()?, endpoint, thread }
                    }
                })
            }
            WHEELHOUSE_SLOT_HOST_DOCUMENT => {
                Content::HostDocument { relative_to: self.relative_to.read()?, key: self.document_key.read()? }
            }
            WHEELHOUSE_SLOT_SELECTION => {
                let prefer = Some(self.prefer.read()?).filter(|prefer| !prefer.is_empty());
                Content::Variable { name: self.relative_to.read()?, prefer }
            }
            WHEELHOUSE_SLOT_TEXT => Content::Local(LocalRecipe::Text { markdown: self.text.read()? }),
            WHEELHOUSE_SLOT_AGENT_DOCUMENT => {
                let (thread, key) = (self.agent_thread.read()?, self.document_key.read()?);
                Content::Local(match agent_endpoint(&self.agent_transport.read()?, self.endpoint.read()?)? {
                    AgentEndpoint::Flotillad(_) => return Err(NO_DOCUMENTS.to_owned()),
                    AgentEndpoint::Published(id) => LocalRecipe::AgentBindingDocument { scope: id.scope.0, name: id.name, thread, key },
                    AgentEndpoint::At(transport, endpoint) => {
                        LocalRecipe::AgentDocument { transport, host: self.agent_host.read()?, endpoint, thread, key }
                    }
                })
            }
            other => return Err(format!("unknown slot content kind {other}")),
        };
        Ok(ViewSpec {
            content,
            presentation: if self.has_presentation != 0 { Some(self.presentation.read()?) } else { None },
            role: if self.has_role != 0 { Some(self.role.read()?) } else { None },
        })
    }
}

/// Output text a ViewSpecView borrows: argv as a Text array and as the line
/// the shell runs, a computed Binding socket, and a publication as text.
#[derive(Default)]
pub(crate) struct SpecStorage {
    argv: Vec<Text>,
    line: String,
    socket: String,
    publication: String,
}

/// The Local Endpoint of the Tender Binding of the publication `name` in
/// `scope`, on this machine whichever host carries the daemon: a socket path,
/// or a pipe name on Windows. None where there is no Tender runtime directory
/// to compute it under. Only for Cleat, which is handed a path until it takes
/// a stream (flotilla-org/cleat#435); anything else opens the publication.
#[cfg(any(unix, windows))]
pub(crate) fn binding_socket(scope: &str, name: &str) -> Option<String> {
    let runtime = tender_types::paths::runtime_dir_from_env().ok()?;
    let path = tender_types::paths::binding_path(&runtime, &PublicationId::new(scope, name));
    // Tender hashes a name that would not fit an endpoint, but a runtime
    // directory too long for any Binding leaves nothing to attach through.
    path.into_os_string().into_string().ok().filter(|path| path.len() <= tender_types::paths::MAX_ENDPOINT)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn binding_socket(_scope: &str, _name: &str) -> Option<String> {
    None
}

fn recipe_view(recipe: &LocalRecipe, out: &mut ViewSpecView) -> SpecStorage {
    let mut storage = SpecStorage::default();
    match recipe {
        LocalRecipe::Command { line, cwd } => {
            out.content = WHEELHOUSE_SLOT_COMMAND;
            match line {
                CommandLine::Shell(shell) => out.command = Text::borrowed(shell),
                CommandLine::Argv(argv) => {
                    storage.argv = argv.iter().map(|arg| Text::borrowed(arg)).collect();
                    storage.line = line.shell_line();
                    out.command = Text::borrowed(&storage.line);
                }
            }
            out.has_cwd = cwd.is_some() as u32;
            out.cwd = Text::borrowed(cwd.as_deref().unwrap_or_default());
        }
        LocalRecipe::File { path } => {
            out.content = WHEELHOUSE_SLOT_FILE;
            out.path = Text::borrowed(path);
        }
        LocalRecipe::Text { markdown } => {
            out.content = WHEELHOUSE_SLOT_TEXT;
            out.text = Text::borrowed(markdown);
        }
        LocalRecipe::Url { url } => {
            out.content = WHEELHOUSE_SLOT_URL;
            out.url = Text::borrowed(url);
        }
        LocalRecipe::Jackstay { launcher, endpoint } => {
            out.content = WHEELHOUSE_SLOT_JACKSTAY;
            out.launcher = Text::borrowed(launcher);
            out.endpoint = Text::borrowed(endpoint);
        }
        LocalRecipe::CleatBinding { scope, name, session } => {
            out.content = WHEELHOUSE_SLOT_CLEAT_BINDING;
            out.cleat_scope = Text::borrowed(scope);
            out.cleat_name = Text::borrowed(name);
            out.cleat_session = Text::borrowed(session);
            storage.socket = binding_socket(scope, name).unwrap_or_default();
            out.cleat_socket = Text::borrowed(&storage.socket);
        }
        LocalRecipe::AgentSession { transport, host, endpoint, thread } => {
            out.content = WHEELHOUSE_SLOT_AGENT_SESSION;
            out.agent_transport = Text::borrowed(transport.as_str());
            out.agent_host = Text::borrowed(host);
            out.endpoint = Text::borrowed(endpoint);
            out.agent_thread = Text::borrowed(thread);
        }
        LocalRecipe::AgentBinding { scope, name, thread } => {
            out.content = WHEELHOUSE_SLOT_AGENT_SESSION;
            storage.publication = PublicationId::new(scope, name).to_string();
            out.endpoint = Text::borrowed(&storage.publication);
            out.agent_transport = Text::borrowed(TENDER);
            out.agent_thread = Text::borrowed(thread);
        }
        LocalRecipe::SavedConversation { daemon, session } => {
            out.content = WHEELHOUSE_SLOT_AGENT_SESSION;
            out.agent_transport = Text::borrowed(FLOTILLAD);
            out.endpoint = Text::borrowed(if daemon.is_empty() { THIS_MACHINE } else { daemon });
            out.agent_thread = Text::borrowed(session);
        }
        LocalRecipe::AgentBindingDocument { scope, name, thread, key } => {
            out.content = WHEELHOUSE_SLOT_AGENT_DOCUMENT;
            storage.publication = PublicationId::new(scope, name).to_string();
            out.endpoint = Text::borrowed(&storage.publication);
            out.agent_transport = Text::borrowed(TENDER);
            out.agent_thread = Text::borrowed(thread);
            out.document_key = Text::borrowed(key);
        }
        LocalRecipe::AgentDocument { transport, host, endpoint, thread, key } => {
            out.content = WHEELHOUSE_SLOT_AGENT_DOCUMENT;
            out.agent_transport = Text::borrowed(transport.as_str());
            out.agent_host = Text::borrowed(host);
            out.endpoint = Text::borrowed(endpoint);
            out.agent_thread = Text::borrowed(thread);
            out.document_key = Text::borrowed(key);
        }
    }
    storage
}

/// The agent transport whose endpoint is a Tender publication.
const TENDER: &str = "tender";

/// The agent transport whose endpoint is a flotillad and whose thread is a
/// session's address: a crew's conversation once the crew has ended.
const FLOTILLAD: &str = "flotillad";
/// This machine's own flotillad as that endpoint, which a host may not leave
/// empty.
const THIS_MACHINE: &str = "local";
const NO_DOCUMENTS: &str = "a saved conversation has no checklist or tasks: they aren't kept once its crew has ended";

/// Where an agent session is, as a host names it.
pub(crate) enum AgentEndpoint {
    /// A saved conversation, at the flotillad published so, or this
    /// machine's own when empty.
    Flotillad(String),
    Published(PublicationId),
    At(CleatTransport, String),
}

/// `endpoint` over `transport` as a host passes them: empty is local, as from
/// a host that predates it (#737).
pub(crate) fn agent_endpoint(transport: &str, endpoint: String) -> Result<AgentEndpoint, String> {
    let transport = match transport {
        TENDER => return endpoint.parse().map(AgentEndpoint::Published).map_err(|error| format!("{error}")),
        FLOTILLAD if endpoint == THIS_MACHINE => return Ok(AgentEndpoint::Flotillad(String::new())),
        FLOTILLAD => return Ok(AgentEndpoint::Flotillad(endpoint)),
        "" => CleatTransport::Local,
        text => CleatTransport::parse(text).ok_or_else(|| format!("unknown agent transport {text:?}"))?,
    };
    Ok(AgentEndpoint::At(transport, endpoint))
}

fn spec_view(spec: &ViewSpec) -> (ViewSpecView, SpecStorage) {
    let mut out = ViewSpecView::empty();
    let storage = match &spec.content {
        Content::ProviderFacet { entity, facet } => {
            out.content = WHEELHOUSE_SLOT_FACET;
            out.entity = EntityView::of(entity);
            out.facet = Text::borrowed(facet);
            SpecStorage::default()
        }
        Content::Local(recipe) => recipe_view(recipe, &mut out),
        Content::Variable { name, prefer } => {
            out.content = WHEELHOUSE_SLOT_SELECTION;
            out.relative_to = Text::borrowed(name);
            out.prefer = Text::borrowed(prefer.as_deref().unwrap_or_default());
            SpecStorage::default()
        }
        Content::HostDocument { relative_to, key } => {
            out.content = WHEELHOUSE_SLOT_HOST_DOCUMENT;
            out.relative_to = Text::borrowed(relative_to);
            out.document_key = Text::borrowed(key);
            SpecStorage::default()
        }
    };
    out.has_presentation = spec.presentation.is_some() as u32;
    out.presentation = Text::borrowed(spec.presentation.as_deref().unwrap_or_default());
    out.has_role = spec.role.is_some() as u32;
    out.role = Text::borrowed(spec.role.as_deref().unwrap_or_default());
    (out, storage)
}

fn rebind_code(rebind: RebindPolicy) -> u32 {
    match rebind {
        RebindPolicy::Replace => WHEELHOUSE_REBIND_REPLACE,
        RebindPolicy::KeepPrevious => WHEELHOUSE_REBIND_KEEP_PREVIOUS,
        RebindPolicy::Ask => WHEELHOUSE_REBIND_ASK,
    }
}

fn rebind_policy(code: u32) -> Result<RebindPolicy, String> {
    Ok(match code {
        WHEELHOUSE_REBIND_REPLACE => RebindPolicy::Replace,
        WHEELHOUSE_REBIND_KEEP_PREVIOUS => RebindPolicy::KeepPrevious,
        WHEELHOUSE_REBIND_ASK => RebindPolicy::Ask,
        other => return Err(format!("unknown rebind policy {other}")),
    })
}

/// One of a workspace's slots.
#[repr(C)]
pub struct SlotView {
    pub key: Text,
    pub spec: ViewSpecView,
    /// WHEELHOUSE_REBIND_*.
    pub rebind: u32,
    /// The current baseline has this key.
    pub in_baseline: u32,
    /// The user overrode it, so it no longer follows the provider.
    pub detached: u32,
    /// WHEELHOUSE_SLOT_FLAG_* bits.
    pub flags: u32,
    /// The portable Target Resolution saved for the slot.
    pub has_saved: u32,
    pub saved: ResolutionView,
}

/// A workspace's slots: its subject's Suggested Layout slots (a cached
/// baseline), then detached slots the baseline has since dropped, then the
/// slots the host added ("u:<id>"), which is also their default placement
/// order.
#[repr(C)]
pub struct SlotListView {
    pub slots: *const SlotView,
    pub slot_count: usize,
}

type SlotsKeep = (Vec<SlotInfo>, Vec<Option<SavedResolution>>, Vec<SpecStorage>, Vec<Vec<ResolutionFieldView>>, Vec<SlotView>);

/// A registered workspace's slots. Free them with wheelhouse_slots_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slots_get(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> *mut SlotListView {
    run(h, error_out, |h| {
        let workspace = workspace.into();
        let slots = h.sidebar.slots(workspace)?;
        let saved = slots.iter().map(|slot| h.sidebar.slot_resolution(workspace, &slot.key)).collect::<Result<Vec<_>, _>>()?;
        let fields: Vec<Vec<ResolutionFieldView>> = saved.iter().map(|saved| saved.as_ref().map(field_views).unwrap_or_default()).collect();
        let mut argv = Vec::new();
        let views = slots
            .iter()
            .zip(&saved)
            .zip(&fields)
            .map(|((slot, saved), fields)| {
                let (mut spec, storage) = spec_view(&slot.spec);
                if !storage.argv.is_empty() {
                    (spec.argv, spec.argc) = (storage.argv.as_ptr(), storage.argv.len());
                }
                argv.push(storage);
                SlotView {
                    key: Text::borrowed(&slot.key),
                    spec,
                    rebind: rebind_code(slot.rebind),
                    in_baseline: slot.in_baseline as u32,
                    detached: slot.detached as u32,
                    flags: slot.flags,
                    has_saved: saved.is_some() as u32,
                    saved: resolution_view(saved.as_ref(), fields),
                }
            })
            .collect::<Vec<_>>();
        let value = SlotListView { slots: views.as_ptr(), slot_count: views.len() };
        Ok(give::<_, SlotsKeep>(value, (slots, saved, argv, fields, views)))
    })
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slots_free(slots: *mut SlotListView) {
    take::<_, SlotsKeep>(slots)
}

/// Whether a slot's View follows its provider (`follows_provider`): the
/// provider's own slot, or one whose View shows what its plan resolves, so
/// its spec is not the View's to set. As wheelhouse_workspace_sync marks it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_follows_provider(slot: *const SlotView) -> u32 {
    let Some(slot) = slot.as_ref() else { return 0 };
    let Ok(spec) = slot.spec.read() else { return 0 };
    let info = SlotInfo {
        key: String::new(),
        spec,
        rebind: RebindPolicy::Replace,
        in_baseline: slot.in_baseline != 0,
        detached: slot.detached != 0,
        flags: slot.flags,
    };
    follows_provider(&info) as u32
}

/// Add the user's own slot ("u:<id>", <id> 1 to 64 of [a-z0-9_-]; provider
/// keys never contain ':'), or edit a baseline slot: a View Spec other than
/// the baseline's overrides its content, detaching it; a rebind policy other
/// than the baseline's is a rebind edit, which doesn't. Setting the
/// baseline's own spec and policy drops both.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_set(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    spec: *const ViewSpecView,
    rebind: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let spec = spec.as_ref().ok_or("a slot needs a view spec")?.read()?;
        h.sidebar.set_slot(workspace.into(), &key.read()?, spec, rebind_policy(rebind)?)?;
        Ok(())
    })
    .is_some() as u32
}

/// Add the user's own slot showing state document document_key of the
/// agent session the slot host shows, following it (WHEELHOUSE_SLOT_HOST_DOCUMENT),
/// for the host to place in host's View Dock. Its key is "u:<n>", past every
/// numbered user slot and no lower than at_least; it goes to key_out.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_add_host_document(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    host: Text,
    document_key: Text,
    at_least: u64,
    key_out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let key = h.sidebar.add_host_document_slot(workspace.into(), &host.read()?, &document_key.read()?, at_least)?;
        write_bytes(key_out, key.into_bytes())
    })
    .is_some() as u32
}

/// Pin a WHEELHOUSE_SLOT_HOST_DOCUMENT slot to the agent session its host
/// shows now, as when it is dragged out of the dock: it becomes
/// WHEELHOUSE_SLOT_AGENT_DOCUMENT and stops following the host. Fails while
/// the host shows no agent session.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_pin(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.pin_slot(workspace.into(), &key.read()?)?;
        Ok(())
    })
    .is_some() as u32
}

/// Remove the user's own slot or a detached slot the baseline dropped, or
/// give a baseline slot a tombstone, hiding it. An unknown key is harmless.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_remove(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.remove_slot(workspace.into(), &key.read()?)?;
        Ok(())
    })
    .is_some() as u32
}

/// Drop a baseline slot's override or tombstone, so it follows the provider
/// again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_reattach(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.reattach_slot(workspace.into(), &key.read()?)?;
        Ok(())
    })
    .is_some() as u32
}

/// Show another Facet of the entity a slot shows (a key from
/// wheelhouse_slot_facets). A baseline slot keeps following its provider,
/// and choosing the provider's own Facet drops the edit.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_set_facet(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    facet: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.set_slot_facet(workspace.into(), &key.read()?, &facet.read()?)?;
        Ok(())
    })
    .is_some() as u32
}

#[repr(C)]
pub struct FacetView {
    pub name: Text,
    /// The provider publishes a recipe for it now.
    pub ready: u32,
    /// The slot shows it.
    pub current: u32,
}

/// The Facets of the entity a slot shows, in its provider's order: the slots
/// of that entity's own Suggested Layout. Empty for a local slot.
#[repr(C)]
pub struct FacetListView {
    pub facets: *const FacetView,
    pub facet_count: usize,
    /// The entity's name (its display.label); empty when it has none.
    pub label: Text,
}

type FacetsKeep = (Vec<Facet>, Vec<FacetView>, String);

/// A slot's Facets. Free them with wheelhouse_slot_facets_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_facets(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> *mut FacetListView {
    run(h, error_out, |h| {
        let (workspace, key) = (workspace.into(), key.read()?);
        let facets = h.sidebar.slot_facets(workspace, &key)?;
        let label = h.sidebar.slot_label(workspace, &key)?.unwrap_or_default();
        let views: Vec<FacetView> = facets
            .iter()
            .map(|facet| FacetView { name: Text::borrowed(&facet.name), ready: facet.ready as u32, current: facet.current as u32 })
            .collect();
        let value = FacetListView { facets: views.as_ptr(), facet_count: views.len(), label: Text::borrowed(&label) };
        Ok(give::<_, FacetsKeep>(value, (facets, views, label)))
    })
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_facets_free(facets: *mut FacetListView) {
    take::<_, FacetsKeep>(facets)
}

/// Content is unavailable: missing or expired facts suspend updates; they
/// never delete the current content.
pub const WHEELHOUSE_CONTENT_UNAVAILABLE: u32 = 0;
/// The provider holds the content: don't update it.
pub const WHEELHOUSE_CONTENT_HELD: u32 = 1;
/// What the host applied is current.
pub const WHEELHOUSE_CONTENT_CURRENT: u32 = 2;
/// The host should update to the plan's resolution.
pub const WHEELHOUSE_CONTENT_UPDATING: u32 = 3;
/// The last update failed; it is retried when the resolution changes or on
/// wheelhouse_slot_retry.
pub const WHEELHOUSE_CONTENT_FAILED: u32 = 4;

/// A slot's plan. While UPDATING, token, resolution (an opaque identity:
/// record it and pass it back as applied), target (the backing instance,
/// when the provider names one) and recipe (what to run) describe the
/// update.
#[repr(C)]
pub struct SlotContentView {
    /// WHEELHOUSE_CONTENT_*.
    pub state: u32,
    pub token: u64,
    pub resolution: Text,
    pub has_target: u32,
    pub target: Text,
    pub recipe: ViewSpecView,
    /// WHEELHOUSE_REBIND_*.
    pub rebind: u32,
    /// The resolution a KEEP_PREVIOUS rebind replaced, until
    /// wheelhouse_slot_release_previous.
    pub has_previous: u32,
    pub previous: Text,
    /// The portable Target Resolution saved for the slot, in every state.
    /// While UPDATING to the resolution it was saved against, try
    /// connecting through it before resolving the target afresh.
    pub has_saved: u32,
    pub saved: ResolutionView,
}

/// Plan a slot, given the identity of the resolution the host applied to it
/// (empty for none): prepare the runtime instance without touching the
/// current one, validate the token immediately before committing, then
/// complete. Repeated plans return the same token until the desired
/// resolution or binding changes. A provider facet resolves from the
/// subject's layout while the slot follows it, else from the facet entity's
/// own layout ("primary": its workspace.primary.* facts); a local recipe
/// resolves to itself. Free the plan with wheelhouse_slot_plan_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_plan(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    applied: Text,
    error_out: *mut *mut c_char,
) -> *mut SlotContentView {
    use wheelhouse_core::managed::ContentState;
    run(h, error_out, |h| {
        let plan = h.sidebar.plan_slot(workspace.into(), &key.read()?, &applied.read()?)?;
        let fields = plan.saved.as_ref().map(field_views).unwrap_or_default();
        let mut value = SlotContentView {
            state: match plan.state {
                ContentState::Unavailable => WHEELHOUSE_CONTENT_UNAVAILABLE,
                ContentState::Held => WHEELHOUSE_CONTENT_HELD,
                ContentState::Current => WHEELHOUSE_CONTENT_CURRENT,
                ContentState::Updating => WHEELHOUSE_CONTENT_UPDATING,
                ContentState::Failed => WHEELHOUSE_CONTENT_FAILED,
            },
            token: 0,
            resolution: Text::borrowed(""),
            has_target: 0,
            target: Text::borrowed(""),
            recipe: ViewSpecView::empty(),
            rebind: rebind_code(plan.rebind),
            has_previous: plan.previous.is_some() as u32,
            previous: Text::borrowed(plan.previous.as_deref().unwrap_or_default()),
            has_saved: plan.saved.is_some() as u32,
            saved: resolution_view(plan.saved.as_ref(), &fields),
        };
        let mut argv = SpecStorage::default();
        if let Some(update) = &plan.update {
            value.token = update.token;
            value.resolution = Text::borrowed(&update.id);
            value.has_target = update.resolution.target.is_some() as u32;
            value.target = Text::borrowed(update.resolution.target.as_deref().unwrap_or_default());
            argv = recipe_view(&update.resolution.recipe, &mut value.recipe);
            if !argv.argv.is_empty() {
                (value.recipe.argv, value.recipe.argc) = (argv.argv.as_ptr(), argv.argv.len());
            }
        }
        Ok(give::<_, PlanKeep>(value, (plan, fields, argv)))
    })
    .unwrap_or(ptr::null_mut())
}
type PlanKeep = (SlotPlan, Vec<ResolutionFieldView>, SpecStorage);

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_plan_free(plan: *mut SlotContentView) {
    take::<_, PlanKeep>(plan)
}

/// Why a slot waits for a resolution, in the words its placeholder shows.
/// `reason` is a WaitReason code (0 is "no route yet": the Slot Host's own
/// words stand). Free with wheelhouse_slot_wait_free.
#[repr(C)]
pub struct SlotWaitView {
    pub reason: u32,
    pub title: Text,
    pub detail: Text,
}

type WaitKeep = Option<String>;

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_wait(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> *mut SlotWaitView {
    run(h, error_out, |h| {
        let wait = h.sidebar.slot_wait(workspace.into(), &key.read()?)?;
        let detail = wait.detail();
        let value = SlotWaitView {
            reason: wait.reason.code(),
            title: Text::borrowed(wait.title().unwrap_or_default()),
            detail: Text::borrowed(detail.as_deref().unwrap_or_default()),
        };
        Ok(give::<_, WaitKeep>(value, detail))
    })
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_wait_free(wait: *mut SlotWaitView) {
    take::<_, WaitKeep>(wait)
}

/// 1 if the plan's token is still valid: check immediately before
/// committing the update.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_valid(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    token: u64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| Ok(h.sidebar.managed.slot_valid(workspace.into(), &key.read()?, token))).unwrap_or(false) as u32
}

/// The host committed (success nonzero) or abandoned the update. Returns 1
/// if the token was current.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_complete(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    token: u64,
    success: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| Ok(h.sidebar.managed.complete_slot(workspace.into(), &key.read()?, token, success != 0))).unwrap_or(false) as u32
}

/// Plan a FAILED slot's update again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_retry(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.managed.retry_slot(workspace.into(), &key.read()?);
        Ok(())
    })
    .is_some() as u32
}

/// The host has dealt with the instance a rebind replaced: a KEEP_PREVIOUS
/// slot's previous instance, or the instance of a slot the provider removed
/// (a DEPARTED overlay note). Returns 1 if there was one.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_release_previous(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| h.sidebar.release_slot_previous(workspace.into(), &key.read()?)).unwrap_or(false) as u32
}

/// One named field of a portable Target Resolution.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ResolutionFieldView {
    pub name: Text,
    pub value: Text,
}

/// A portable Target Resolution saved for a slot: a way of connecting that
/// works from any device, as an opaque typed value (a kind and named text
/// fields, in name order; kind and names are 1 to 64 of [a-z0-9_-]). It was
/// made for the slot resolution whose identity is against, and is cleared
/// when the slot resolves to something else, its content is edited, or it
/// goes.
#[repr(C)]
pub struct ResolutionView {
    pub generation: u64,
    pub kind: Text,
    pub fields: *const ResolutionFieldView,
    pub field_count: usize,
    pub against: Text,
}

/// Views of a saved resolution's fields, borrowing its text: the owner keeps
/// both, and never changes the resolution while the views live.
fn field_views(saved: &SavedResolution) -> Vec<ResolutionFieldView> {
    saved
        .resolution
        .fields
        .iter()
        .map(|(name, value)| ResolutionFieldView { name: Text::borrowed(name), value: Text::borrowed(value) })
        .collect()
}

/// A saved resolution as C reads it; all empty for none.
fn resolution_view(saved: Option<&SavedResolution>, fields: &[ResolutionFieldView]) -> ResolutionView {
    ResolutionView {
        generation: saved.map_or(0, |saved| saved.generation),
        kind: Text::borrowed(saved.map_or("", |saved| &saved.resolution.kind)),
        fields: if fields.is_empty() { ptr::null() } else { fields.as_ptr() },
        field_count: fields.len(),
        against: Text::borrowed(saved.map_or("", |saved| &saved.against)),
    }
}

/// Save a slot's portable Target Resolution in the workspace record, made
/// for the slot resolution the host applied (applied: that identity, as
/// passed to wheelhouse_slot_plan). If the slot is known to resolve to
/// something else, it is INVALID: plan again. A compare-and-set on the
/// slot's saved generation (0 for none); saving what is saved keeps it.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_resolution_set(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    kind: Text,
    fields: *const ResolutionFieldView,
    field_count: usize,
    applied: Text,
    expected_generation: u64,
    generation_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    use wheelhouse_core::{target_resolution::PortableResolution, versioned::CommitError};
    run(h, error_out, |h| {
        let key = key.read()?;
        let mut resolution = PortableResolution { kind: kind.read()?, fields: Default::default() };
        for field in slice(fields, field_count)? {
            let name = field.name.read()?;
            if resolution.fields.insert(name.clone(), field.value.read()?).is_some() {
                return Err(format!("resolution field {name:?} is given twice"));
            }
        }
        let workspace = workspace.into();
        let result = h.sidebar.set_slot_resolution(workspace, &key, resolution, &applied.read()?, expected_generation);
        let current = match &result {
            Ok(generation) => Some(*generation),
            Err(CommitError::Stale { current }) => Some(*current),
            Err(CommitError::Invalid(_)) => None,
        };
        if let (Some(out), Some(current)) = (generation_out.as_mut(), current) {
            *out = current;
        }
        match result {
            Ok(_) => Ok(WHEELHOUSE_COMMITTED),
            Err(CommitError::Stale { .. }) => Ok(WHEELHOUSE_STALE),
            Err(error) => Err(error.to_string()),
        }
    })
    .unwrap_or(WHEELHOUSE_INVALID)
}

/// Clear a slot's saved portable Target Resolution: a compare-and-set as
/// for wheelhouse_slot_resolution_set (generation_out receives 0).
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_resolution_clear(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    key: Text,
    expected_generation: u64,
    generation_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    use wheelhouse_core::versioned::CommitError;
    run(h, error_out, |h| {
        let result = h.sidebar.clear_slot_resolution(workspace.into(), &key.read()?, expected_generation);
        let current = match &result {
            Ok(_) => Some(0),
            Err(CommitError::Stale { current }) => Some(*current),
            Err(CommitError::Invalid(_)) => None,
        };
        if let (Some(out), Some(current)) = (generation_out.as_mut(), current) {
            *out = current;
        }
        match result {
            Ok(_) => Ok(WHEELHOUSE_COMMITTED),
            Err(CommitError::Stale { .. }) => Ok(WHEELHOUSE_STALE),
            Err(error) => Err(error.to_string()),
        }
    })
    .unwrap_or(WHEELHOUSE_INVALID)
}

/// A baseline slot the user removed, hidden while the provider's content is
/// what it was removed against; reattach it to show it again.
pub const WHEELHOUSE_OVERLAY_TOMBSTONED: u32 = 0;
/// An untouched slot the provider removed: rebind is the policy its live
/// instance follows, until wheelhouse_slot_release_previous.
pub const WHEELHOUSE_OVERLAY_DEPARTED: u32 = 1;

/// An overlay note.
#[repr(C)]
pub struct OverlayNoteView {
    /// WHEELHOUSE_OVERLAY_TOMBSTONED or _DEPARTED.
    pub kind: u32,
    pub key: Text,
    /// A DEPARTED slot's WHEELHOUSE_REBIND_*.
    pub rebind: u32,
}

/// A workspace's Workspace Overlay: the user's edits of its Suggested
/// Layout, beyond each slot's flags. When the baseline changes nothing is
/// dropped silently: a new slot is placed; an untouched slot removed
/// departs (a DEPARTED note); an overridden slot removed is kept (flag
/// REMOVED); an overridden slot whose content changes keeps its override
/// (flag CHANGED); a tombstoned slot stays hidden until the provider reuses
/// its key for other content (flag CHANGED).
#[repr(C)]
pub struct OverlayView {
    /// The baseline's version (has_baseline 0: no Suggested Layout, an empty
    /// baseline; primary_only: only the primary facts).
    pub has_baseline: u32,
    pub primary_only: u32,
    pub baseline_version: Text,
    /// The user's name and mood for the workspace, over the provider's.
    pub has_name: u32,
    pub name: Text,
    pub has_mood: u32,
    pub mood: Text,
    /// The provider's name: its subject's display label now (has_subject_name
    /// 0: no subject, or it has none). A workspace is named by the user's
    /// name if it has one, else this.
    pub has_subject_name: u32,
    pub subject_name: Text,
    /// The overlay owns the arrangement.
    pub owned: u32,
    pub notes: *const OverlayNoteView,
    pub note_count: usize,
}

/// What an OverlayView points into.
#[repr(C)]
struct OwnedOverlay {
    value: OverlayView,
    view: wheelhouse_core::slots::OverlayView,
    notes: Vec<OverlayNoteView>,
}

/// A workspace's overlay. Free it with wheelhouse_overlay_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overlay_get(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    error_out: *mut *mut c_char,
) -> *mut OverlayView {
    use wheelhouse_core::suggested_layout::BaselineVersion;
    run(h, error_out, |h| {
        let view = h.sidebar.overlay(workspace.into())?;
        let notes: Vec<OverlayNoteView> = view
            .tombstoned
            .iter()
            .map(|key| (WHEELHOUSE_OVERLAY_TOMBSTONED, key, 0))
            .chain(view.departed.iter().map(|(key, rebind)| (WHEELHOUSE_OVERLAY_DEPARTED, key, rebind_code(*rebind))))
            .map(|(kind, key, rebind)| OverlayNoteView { kind, key: Text::borrowed(key), rebind })
            .collect();
        let version = match &view.baseline {
            Some(BaselineVersion::Published(version)) => version.as_str(),
            _ => "",
        };
        let text = |value: &Option<String>| Text::borrowed(value.as_deref().unwrap_or_default());
        let value = OverlayView {
            has_baseline: view.baseline.is_some() as u32,
            primary_only: matches!(view.baseline, Some(BaselineVersion::PrimaryOnly)) as u32,
            baseline_version: Text::borrowed(version),
            has_name: view.name.is_some() as u32,
            name: text(&view.name),
            has_mood: view.mood.is_some() as u32,
            mood: text(&view.mood),
            has_subject_name: view.subject_name.is_some() as u32,
            subject_name: text(&view.subject_name),
            owned: view.owned as u32,
            notes: notes.as_ptr(),
            note_count: notes.len(),
        };
        Ok(Box::into_raw(Box::new(OwnedOverlay { value, view, notes })).cast::<OverlayView>())
    })
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overlay_free(overlay: *mut OverlayView) {
    if !overlay.is_null() {
        drop(Box::from_raw(overlay.cast::<OwnedOverlay>()));
    }
}
