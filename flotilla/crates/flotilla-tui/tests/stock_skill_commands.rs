use std::{
    collections::BTreeMap,
    fs,
    path::Path,
};

use clap::{error::ErrorKind, CommandFactory, FromArgMatches};
use flotilla_cli::cli::args::{Cli, SubCommand};

fn check_file(path: &Path) -> usize {
    let source = fs::read_to_string(path).unwrap_or_else(|error| panic!("read stock skill file {}: {error}", path.display()));
    let mut count = 0;
    for (index, line) in source.lines().enumerate() {
        let line = line.trim();
        if !line.starts_with("flotilla ") {
            continue;
        }
        // Examples use single-token uppercase substitutions, so every documented
        // argument reaches clap unchanged without executing a shell or daemon.
        let args = line.split_whitespace().collect::<Vec<_>>();
        let result = Cli::command().try_get_matches_from(args);
        match result {
            Ok(matches) => {
                count += 1;
                let cli = Cli::from_arg_matches(&matches).expect("construct parsed CLI");
                if let Some(SubCommand::Domain(noun)) = cli.command {
                    noun.resolve().unwrap_or_else(|error| panic!("{}:{}: {line}: {error}", path.display(), index + 1));
                }
            }
            Err(error) if error.kind() == ErrorKind::DisplayHelp => {}
            Err(error) => panic!("{}:{}: {line}: {error}", path.display(), index + 1),
        }
    }
    count
}

// Issue #2982: every stock command example must agree with the real clap tree,
// including required arguments and value parsers. Check every stock skill and
// reference on disk so adding a skill or reference extends coverage without
// maintaining a second list. Keep examples as single-line commands in unindented
// fenced blocks, without list prefixes or shell continuations; this scanner does
// not join shell lines.
#[test]
fn stock_skill_commands_match_clap_tree() {
    let skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    let mut entrypoint_examples = BTreeMap::new();
    for entry in fs::read_dir(&skills).expect("stock skills directory") {
        let skill = entry.expect("skill directory").path();
        if !skill.is_dir() {
            continue;
        }
        let name = skill.file_name().expect("skill name").to_string_lossy().into_owned();
        entrypoint_examples.insert(name, check_file(&skill.join("SKILL.md")));
        let Ok(references) = fs::read_dir(skill.join("references")) else { continue };
        for reference in references {
            let path = reference.expect("reference file").path();
            if path.extension().is_some_and(|extension| extension == "md") {
                assert!(check_file(&path) > 0, "{} has executable examples", path.display());
            }
        }
    }
    // The command-teaching skills must keep examples, so an emptied entrypoint
    // cannot pass vacuously.
    for name in ["flotilla-commands", "flotilla-dispatch"] {
        assert!(entrypoint_examples.get(name).is_some_and(|count| *count > 0), "{name} entrypoint has executable examples");
    }
}
