//! The convoy references a caller types, in the form the daemon's exact lookup reads (#4272).
//!
//! Every client (`flotilla`, `flotilla-table`, `flotilla-mcp` as each takes addresses) passes
//! what its caller typed through [`convoy_reference`] before sending it. Nothing is completed
//! here: the daemon places a plain name, and refuses one several projects hold, naming each.
use flotilla_address::{Address, Kind};

/// The convoy reference `typed` as the daemon's lookup reads it: `<name>@<project>`, or
/// `<name>` for a convoy of no project.
///
/// An ADR 0066 address (`convoy:lander`, `project:flotilla/convoy:lander`) is written in that
/// form; the CLI's `<name>@<project>`, `<name>@` (of no project) and a plain `<name>` go as typed.
pub fn convoy_reference(typed: &str) -> Result<String, String> {
    if !typed.contains(':') {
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

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: an address is written as the daemon's lookup reads it; every other reference
    // goes as typed, whatever the caller's checkout or vessel.
    #[test]
    fn convoy_references_go_as_typed() {
        for typed in ["lander", "lander@flotilla", "lander@", "convoy-2", "missing"] {
            assert_eq!(convoy_reference(typed), Ok(typed.into()), "{typed}");
        }
        assert_eq!(convoy_reference("convoy:lander"), Ok("lander".into()));
        assert_eq!(convoy_reference("project:other/convoy:lander"), Ok("lander@other".into()));
        assert!(convoy_reference("project:flotilla").is_err(), "a project is no convoy");
    }
}
