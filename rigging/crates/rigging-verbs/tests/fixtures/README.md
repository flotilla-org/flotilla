# Wire fixtures

`invocation.json`, `invocation-no-params.json` and `invoked.json` were written
by flotilla-protocol's own `verbs` types at flotilla
`2d820d5990f2cc1ba6e1f653dfb1d012390ec729`, not captured from a running
flotillad. Replace them with live captures, never by hand. They were made by
this program, with a path dependency on that commit's
`crates/flotilla-protocol` and `serde_json`, run as
`cargo run -- <output directory>`:

```rust
//! Writes rigging-verbs' wire fixtures from flotilla-protocol's own types.
use flotilla_protocol::verbs::{Invocation, Invoked, Outcome};
use serde_json::json;

fn main() {
    let dir = std::env::args().nth(1).expect("output directory");
    let write = |name: &str, text: String| std::fs::write(format!("{dir}/{name}"), text + "\n").unwrap();

    let invocation = Invocation {
        invocation: "0b9c3f4e-7a51-4c2d-9e8f-1a2b3c4d5e6f".into(),
        subjects: vec!["project:flotilla/convoy:fix-3774".into(), "project:flotilla/convoy:fix-3775".into()],
        params: json!({"reason": "superseded by #3776", "force": false, "limit": 3}).as_object().unwrap().clone(),
    };
    write("invocation.json", serde_json::to_string(&invocation).unwrap());

    let bare = Invocation { invocation: "5d1e0c2a-3b4f-4a6d-8c7e-9f0a1b2c3d4e".into(), subjects: vec!["project:flotilla/convoy:fix-3774".into()], params: Default::default() };
    write("invocation-no-params.json", serde_json::to_string(&bare).unwrap());

    let invoked = Invoked {
        invocation: invocation.invocation.clone(),
        outcomes: vec![
            Outcome::done("project:flotilla/convoy:fix-3774".into(), Some(json!({"phase": "Running", "vessels": 2}))),
            Outcome::done("project:flotilla/convoy:fix-3775".into(), None),
            Outcome::not_applicable("project:flotilla/convoy:fix-3776".into(), ".status.phase != Landed".into()),
            Outcome::refused("project:flotilla/convoy:fix-3777".into(), "policy refuses destructive verbs for this caller".into()),
            Outcome::failed("project:flotilla/convoy:fix-3778".into(), "convoy `fix-3778` vanished".into()),
        ],
    };
    write("invoked.json", serde_json::to_string(&invoked).unwrap());
}
```
