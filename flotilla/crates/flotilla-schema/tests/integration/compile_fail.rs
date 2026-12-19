// Behaviour (#3320 compile-fail): the refusals made by the field bounds fail to compile with a
// diagnostic naming the closed attribute list: a nested struct without an attribute (`Column`),
// `flatten` of a kind (`Flat`), `intern` on a non-string (`Intern`) and a multi-column map key
// (`KeyColumn`), plus a shared-column domain mismatch. Other derive refusals are unit tests (`refusals_name_the_closed_list` in
// `flotilla-schema-derive`). The expected stderr files are reviewed snapshots for the pinned
// toolchain; `TRYBUILD=overwrite` rewrites them. Coverage builds remap workspace paths, which makes rustc print
// different paths and drop source snippets, so the snapshots cannot match there.
//
// Under Buck, which runs no Cargo, each case is a target Buck compiles itself and
// FLOTILLA_SCHEMA_UI_DIAGNOSTICS names a directory of rustc's output for each
// (`compile_fail_diagnostics` in buck2/defs.bzl). Its full text differs from trybuild's
// normalised snapshot, so there each case's errors, message and primary location, must be
// the snapshot's.
#[test]
#[cfg_attr(coverage, ignore = "coverage builds remap source paths, changing the diagnostics")]
fn refused_shapes_fail_to_compile() {
    let Some(diagnostics) = std::env::var_os("FLOTILLA_SCHEMA_UI_DIAGNOSTICS") else {
        let cases = trybuild::TestCases::new();
        cases.compile_fail("tests/ui/*.rs");
        return;
    };
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ui");
    let mut checked = 0;
    for entry in std::fs::read_dir(&directory).expect("ui directory") {
        let snapshot = entry.expect("entry").path();
        if snapshot.extension().is_none_or(|extension| extension != "stderr") {
            continue;
        }
        let case = snapshot.file_stem().expect("a case").to_str().expect("UTF-8 case name");
        let given = std::path::Path::new(&diagnostics).join(format!("{case}.txt"));
        let compiled = std::fs::read_to_string(&given).unwrap_or_else(|error| panic!("{}: {error}", given.display()));
        let expected = std::fs::read_to_string(&snapshot).expect("stderr snapshot");
        assert_eq!(errors(&compiled), errors(&expected), "{case}: rustc's errors differ from {}", snapshot.display());
        checked += 1;
    }
    assert_eq!(checked, 5);
}

/// Each error's headline and the location under it, the case's path from `tests/ui/`, without
/// colour or rustc's closing count.
fn errors(diagnostics: &str) -> Vec<(String, String)> {
    let mut plain = String::new();
    let mut rest = diagnostics;
    while let Some(start) = rest.find('\x1b') {
        plain.push_str(&rest[..start]);
        rest = rest[start..].split_once('m').map_or("", |(_, after)| after);
    }
    plain.push_str(rest);
    let lines: Vec<&str> = plain.lines().collect();
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("error") && !line.starts_with("error: aborting due to"))
        .map(|(index, line)| {
            let location = lines.get(index + 1).map_or("", |next| next.trim());
            let location = location.find("tests/ui/").map_or(location, |start| &location[start..]);
            (line.to_string(), location.to_string())
        })
        .collect()
}

// The snapshots must keep naming the list: a refreshed snapshot that lost it is a regression.
#[test]
fn refusal_snapshots_name_the_closed_list() {
    let list = flotilla_schema::SUPPORTED_ATTRIBUTES.split_whitespace().collect::<Vec<_>>().join(" ");
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ui");
    let mut checked = 0;
    for entry in std::fs::read_dir(&directory).expect("ui directory") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|extension| extension != "stderr") {
            continue;
        }
        let stderr = std::fs::read_to_string(&path).expect("stderr snapshot").split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(stderr.contains(&list), "{} does not name the attribute list", path.display());
        checked += 1;
    }
    assert_eq!(checked, 5);
}
