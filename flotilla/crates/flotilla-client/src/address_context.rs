//! The convoy references a caller types, in the form the daemon's exact lookup reads (#4272).
//!
//! Every client (`flotilla`, `flotilla-table`, `flotilla-mcp` as each takes addresses) passes
//! what its caller typed through [`convoy_reference`] before sending it. Nothing is completed
//! here: the daemon places a plain name, and refuses one several projects hold, naming each.
use flotilla_address::{Address, Kind};
use flotilla_resources::launch_name::LaunchName;

/// The convoy reference `typed` as the daemon's lookup reads it: `<name>@<project>`, or
/// `<name>` for a convoy of no project.
///
/// An ADR 0066 address (`convoy:lander`, `project:flotilla/convoy:lander`) is written in that
/// form; the CLI's `<name>@<project>`, `<name>@` (of no project) and a plain `<name>` go as typed.
pub fn convoy_reference(typed: &str) -> Result<String, String> {
    // Only a leading kind makes it an address: a name may hold a colon of its own (#5269).
    if !typed.split_once(':').is_some_and(|(kind, _)| kind.parse::<Kind>().is_ok()) {
        return Ok(typed.to_owned());
    }
    // A standing role's launch record (`project:P/convoy:R#<n>`), as a lookup refusal lists it,
    // is no canonical address but names its record exactly, so it goes as typed (#4861).
    if launch_record(typed) {
        return Ok(typed.to_owned());
    }
    let address = typed.parse::<Address>().map_err(|error| format!("convoy `{typed}`: {error}"))?;
    if address.kind() != Kind::Convoy {
        return Err(format!("`{typed}` is not a convoy address"));
    }
    Ok(match address.get(Kind::Project) {
        Some(project) => format!("{}@{project}", address.name()),
        None => address.name().to_owned(),
    })
}

/// Whether `typed` is a launch's record name: a convoy address, then `#` and the launch's number.
fn launch_record(typed: &str) -> bool {
    LaunchName::parse(typed).is_some_and(|launch| launch.of.parse::<Address>().is_ok_and(|address| address.kind() == Kind::Convoy))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: an address is written as the daemon's lookup reads it; every other reference
    // goes as typed, whatever the caller's checkout or vessel.
    #[test]
    fn convoy_references_go_as_typed() {
        for typed in ["lander", "lander@flotilla", "lander@", "convoy-2", "missing", "fix: the thing"] {
            assert_eq!(convoy_reference(typed), Ok(typed.into()), "{typed}");
        }
        assert_eq!(convoy_reference("convoy:lander"), Ok("lander".into()));
        assert_eq!(convoy_reference("project:other/convoy:lander"), Ok("lander@other".into()));
        assert!(convoy_reference("project:flotilla").is_err(), "a project is no convoy");
        // A launch is named by its record or by its canonical address (#4861).
        let record = "project:wheelhouse/convoy:governor#6641";
        assert_eq!(convoy_reference(record), Ok(record.into()));
        assert_eq!(convoy_reference("project:wheelhouse/convoy:governor%236641"), Ok("governor#6641@wheelhouse".into()));
        assert!(convoy_reference("project:wheelhouse/convoy:governor#latest").is_err(), "a launch is numbered");
    }
}
