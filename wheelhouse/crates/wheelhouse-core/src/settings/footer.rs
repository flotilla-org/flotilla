//! The commands at the sidebar's foot, as the setting that keeps them: names,
//! in order. docs/design/settings.md, "The footer's shortcuts".

pub const SETTING: &str = "footer_shortcuts";
/// Always there, as it is how a person gets to the rest.
const FIRST: &str = "user_settings";
pub(super) const DEFAULT: &str = FIRST;

/// The commands it can hold, with what a person reads for each.
pub(super) const COMMANDS: &[(&str, &str)] = &[
    (FIRST, "Settings"),
    ("open_home", "Home"),
    ("open_inbox", "Inbox"),
    ("new", "New"),
    ("toggle_overview", "Overview"),
    ("connect", "Connect to Your Fleet"),
];

/// Every command a footer can hold.
pub fn commands() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().map(|(command, _)| *command)
}

fn known(name: &str) -> Option<&'static str> {
    commands().find(|command| *command == name)
}

/// The commands `saved` shows: those this build knows, each once.
pub fn shown(saved: &str) -> impl Iterator<Item = &'static str> + '_ {
    let first = (!saved.split_whitespace().any(|name| name == FIRST)).then_some(FIRST);
    let names = saved.split_whitespace().enumerate();
    let once = names.filter(|(n, name)| !saved.split_whitespace().take(*n).any(|earlier| earlier == *name));
    first.into_iter().chain(once.filter_map(|(_, name)| known(name)))
}

/// `saved` with `command` at `to` of those shown, or with None without it.
/// What this build doesn't know stays where it is.
pub fn put(saved: &str, command: &str, to: Option<usize>) -> String {
    let Some(command) = known(command).filter(|command| to.is_some() || *command != FIRST) else { return saved.to_owned() };
    let mut names: Vec<&str> = saved.split_whitespace().collect();
    if !names.contains(&FIRST) {
        names.insert(0, FIRST);
    }
    names.retain(|name| *name != command);
    if let Some(to) = to {
        let at = names.iter().enumerate().filter(|(_, name)| known(name).is_some()).nth(to).map_or(names.len(), |(at, _)| at);
        names.insert(at, command);
    }
    names.join(" ")
}
