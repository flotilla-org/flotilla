use flotilla_agent_connector::{MemoryKey, MemoryTree};
use hegel::generators as gs;

/// A name a directory or file can have, reaching every character a store key or URL treats
/// specially, those the key's own escape uses, and characters of several bytes.
fn name() -> hegel::generators::RegexGenerator {
    gs::from_regex("[a-zA-Z0-9 #%@:+?&=é漢._~-]{1,12}").fullmatch(true)
}

/// A convoy id or role: a name, with the `/` a standing convoy's id has.
fn id() -> hegel::generators::RegexGenerator {
    gs::from_regex("[a-zA-Z0-9 #%@:+?&=é漢._~/-]{1,12}").fullmatch(true)
}

// A conversation's keys parse back to the file and version they were made for, hold only
// characters every store takes as they are, list a file's versions in order, and are never
// another conversation's: another harness, convoy or role.
#[hegel::test]
fn memory_keys_parse_back_and_stay_their_conversations(tc: hegel::TestCase) {
    let (convoy, role): (String, String) = (tc.draw(id()), tc.draw(id()));
    let segments: Vec<String> = tc.draw(gs::vecs(name()).min_size(1).max_size(4));
    let mut versions: Vec<u64> = tc.draw(gs::vecs(gs::integers::<u64>()).max_size(6));
    let dots = |name: &str| matches!(name, "." | "..");
    tc.assume(!dots(&convoy) && !dots(&role) && !segments.iter().any(|segment| dots(segment)));
    let path = segments.join("/");
    let key = MemoryKey::new("claude-code", &convoy, &role).unwrap();

    let mut keys: Vec<String> = versions.iter().map(|version| key.version(&path, *version).unwrap()).collect();
    for (stored, version) in keys.iter().zip(&versions) {
        assert_eq!(key.parse_version(stored), Some((path.clone(), *version)));
        assert!(stored.starts_with(&key.prefix()));
        assert!(stored.chars().all(|c| c.is_ascii_alphanumeric() || "/._-%".contains(c)), "{stored}");
        for other in [
            MemoryKey::new("codex", &convoy, &role).unwrap(),
            MemoryKey::new("claude-code", &format!("{convoy}0"), &role).unwrap(),
            MemoryKey::new("claude-code", &convoy, &format!("{role}0")).unwrap(),
        ] {
            assert_eq!(other.parse_version(stored), None);
        }
    }
    keys.sort();
    versions.sort_unstable();
    assert_eq!(keys.iter().map(|stored| key.parse_version(stored).unwrap().1).collect::<Vec<_>>(), versions);
}

// Memory keys are stored, so what they escape is fixed: every ASCII character but letters,
// digits, `.`, `_` and `-`, and all others.
#[test]
fn a_memory_key_escapes_the_same_characters_as_ever() {
    let convoy: String = (0..=127_u8).map(char::from).chain("é漢🚀".chars()).collect();
    assert_eq!(
        MemoryKey::new("codex", &convoy, "coder").unwrap().prefix(),
        "memory/codex/\
         %00%01%02%03%04%05%06%07%08%09%0A%0B%0C%0D%0E%0F%10%11%12%13%14%15%16%17%18%19%1A%1B%1C%1D%1E%1F\
         %20%21%22%23%24%25%26%27%28%29%2A%2B%2C-.%2F0123456789%3A%3B%3C%3D%3E%3F%40\
         ABCDEFGHIJKLMNOPQRSTUVWXYZ%5B%5C%5D%5E_%60abcdefghijklmnopqrstuvwxyz%7B%7C%7D%7E%7F\
         %C3%A9%E6%BC%A2%F0%9F%9A%80/coder/"
    );
}

// A path that would leave the harness home is neither written to a key nor read from one.
#[test]
fn a_memory_key_names_no_file_outside_the_home() {
    let key = MemoryKey::new("codex", "convoy#1", "coder").unwrap();
    for outside in ["", "/etc/passwd", "a/../../b", "..", "a//b", "./a"] {
        assert!(key.version(outside, 0).is_err(), "{outside:?} was accepted");
    }
    let version = "0".repeat(20);
    for outside in ["..", "%2E%2E", "a/../b", "a%2Fb", "%2e"] {
        assert_eq!(key.parse_version(&format!("{}{outside}/{version}", key.prefix())), None, "{outside:?} was read");
    }
    assert!(MemoryKey::new("codex", "..", "coder").is_err());
}

// A tree holds what is beneath its root at any depth, but not what its harness keeps there for
// itself; a search descends only towards and into it.
#[test]
fn a_tree_holds_the_files_beneath_its_root() {
    let tree = MemoryTree { root: "projects/*/memory", except: &[".git"] };
    for held in ["projects/p/memory/MEMORY.md", "projects/p/memory/a/b.md"] {
        assert!(tree.holds(held), "{held}");
    }
    for not in ["projects/p/memory", "projects/p/a.jsonl", "projects/p/q/memory/a.md", "memory/a.md", "projects/p/memory/.git/HEAD"] {
        assert!(!tree.holds(not), "{not}");
    }
    for on_the_way in ["projects", "projects/p", "projects/p/memory", "projects/p/memory/a"] {
        assert!(tree.leads_to(on_the_way), "{on_the_way}");
    }
    for elsewhere in ["sessions", "projects/p/subagents", "projects/p/memory/.git"] {
        assert!(!tree.leads_to(elsewhere), "{elsewhere}");
    }
}
