//! The flotilla stdlib image layers (ADR 0062), shipped as release data. The build script embeds
//! every directory under `stdlib/image-layers/`; they are code-backed definitions, read-only and
//! versioned with the binary, never stored (#3824 layer 2a).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

use super::{parse_layer_directory_with_executables, ImageLayerSource, ImageLayerSpec};

/// One embedded layer directory: file paths relative to it, contents and executable bits.
pub struct EmbeddedLayerDirectory {
    pub directory: &'static str,
    pub files: &'static [(&'static str, &'static [u8], bool)],
}

/// The layer directories this release ships.
pub static STDLIB_IMAGE_LAYERS: &[EmbeddedLayerDirectory] = include!(concat!(env!("OUT_DIR"), "/stdlib_image_layers.rs"));

/// The tree commit Buck compiles into this library, the same for every build, so that a new commit
/// does not rebuild the crates above it. The executable knows the real one.
pub const UNSTAMPED_TREE_COMMIT: &str = "0000000000000000000000000000000000000000";

static TREE_COMMIT: OnceLock<&'static str> = OnceLock::new();

/// Name the tree commit the executable was built from, before anything reads the stdlib: it
/// replaces [`UNSTAMPED_TREE_COMMIT`] in the layers. A Cargo build compiles the commit in and
/// needs no call.
pub fn initialize_tree_commit(commit: &'static str) {
    assert!(commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()), "{commit:?} is not a commit");
    assert_eq!(*TREE_COMMIT.get_or_init(|| commit), commit, "cannot change the initialized tree commit");
}

/// Parse embedded layer directories as stdlib definitions.
pub fn parse_stdlib_layers(directories: &[EmbeddedLayerDirectory]) -> Result<Vec<ImageLayerSpec>, String> {
    parse_stdlib_layers_at(directories, UNSTAMPED_TREE_COMMIT)
}

fn parse_stdlib_layers_at(directories: &[EmbeddedLayerDirectory], commit: &str) -> Result<Vec<ImageLayerSpec>, String> {
    let stamped = |contents: &[u8]| match std::str::from_utf8(contents) {
        Ok(text) if text.contains(UNSTAMPED_TREE_COMMIT) => text.replace(UNSTAMPED_TREE_COMMIT, commit).into_bytes(),
        _ => contents.to_vec(),
    };
    directories
        .iter()
        .map(|directory| {
            let files = directory.files.iter().map(|(path, contents, _)| (path.to_string(), stamped(contents))).collect::<BTreeMap<_, _>>();
            let executable = directory
                .files
                .iter()
                .filter(|(_, _, executable)| *executable)
                .map(|(path, _, _)| path.to_string())
                .collect::<BTreeSet<_>>();
            parse_layer_directory_with_executables(&files, &executable, ImageLayerSource::Stdlib, None)
                .map_err(|error| format!("stdlib image layer `{}`: {error}", directory.directory))
        })
        .collect()
}

/// This release's stdlib layers, parsed once. A release whose stdlib does not parse is a
/// packaging error the shipped-catalogue test catches; were one to ship, every read of a built-in
/// layer refuses with the parse error, never an empty stdlib.
pub fn stdlib_image_layers() -> Result<&'static [ImageLayerSpec], &'static str> {
    static LAYERS: OnceLock<Result<Vec<ImageLayerSpec>, String>> = OnceLock::new();
    match LAYERS.get_or_init(|| parse_stdlib_layers_at(STDLIB_IMAGE_LAYERS, TREE_COMMIT.get().copied().unwrap_or(UNSTAMPED_TREE_COMMIT))) {
        Ok(layers) => Ok(layers),
        Err(error) => Err(error),
    }
}

/// The pinned version of each harness the layers deliver (#4093): adapter → version, for
/// every adapter exactly one layer provides as `harness:<adapter>` with exactly one pin.
/// That is the harness a place given pinned harnesses (an SSH host) runs, whatever it has
/// installed; an ambiguous or malformed layer pins nothing, as delivery refuses it.
pub fn harness_pins(layers: &[ImageLayerSpec]) -> BTreeMap<String, String> {
    let mut pins = BTreeMap::<String, Option<String>>::new();
    for layer in layers {
        let mut layer_pins = layer.pins.values();
        let version = match (layer_pins.next(), layer_pins.next()) {
            (Some(pin), None) => Some(pin.version.clone()),
            _ => None,
        };
        for adapter in
            layer.provides.iter().filter_map(|provided| provided.strip_prefix("harness:")).filter(|adapter| !adapter.contains('@'))
        {
            pins.entry(adapter.to_string()).and_modify(|pinned| *pinned = None).or_insert_with(|| version.clone());
        }
    }
    pins.into_iter().filter_map(|(adapter, version)| Some((adapter, version?))).collect()
}

/// [`harness_pins`] of this release's stdlib, computed once; empty, with one warning, when
/// the stdlib does not parse, so SSH hosts fall back to offering what their PATH holds.
pub fn stdlib_harness_pins() -> &'static BTreeMap<String, String> {
    static PINS: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    PINS.get_or_init(|| match stdlib_image_layers() {
        Ok(layers) => harness_pins(layers),
        Err(error) => {
            tracing::warn!(%error, "stdlib image layers do not parse; no harness is pinned");
            BTreeMap::new()
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::{resolve_image, ImageCatalogue, ImageLayerTier, ImageRequest, ImageSelection, ResolvedImage};

    use super::*;

    const DIGEST: &str = "ubuntu@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    static FIXTURE: &[EmbeddedLayerDirectory] = &[
        EmbeddedLayerDirectory {
            directory: "base-ubuntu",
            files: &[
                ("Dockerfile.fragment", b"FROM ${BASE}\nRUN true\n", false),
                (
                    "layer.yaml",
                    b"name: base-ubuntu\nversion: 24.04.1\ntier: base\nfrom: ubuntu@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nprovides: [os:ubuntu]\nprobe: test -f /etc/os-release\n",
                    false,
                ),
            ],
        },
        EmbeddedLayerDirectory {
            directory: "display-x11",
            files: &[
                ("Dockerfile.fragment", b"FROM ${BASE}\nCOPY --from=display-x11 prelude.d/50-display.sh /opt/flotilla/prelude.d/\n", false),
                (
                    "layer.yaml",
                    b"name: display-x11\nversion: 1.0.0\ntier: shared\nprovides: [display:x11]\nprobe: command -v Xvfb\ncontext_files: [prelude.d/50-display.sh]\n",
                    false,
                ),
                ("prelude.d/50-display.sh", b"#!/bin/sh\nXvfb :99 &\n", true),
                ("notes.txt", b"undeclared files are not part of the layer", false),
            ],
        },
    ];

    // The shipped stdlib parses, every definition is valid, and the catalogue
    // is clean (no clashes, duplicate providers or unresolvable requires).
    // This holds for zero layers as well as for every layer a release adds.
    #[test]
    fn shipped_stdlib_catalogue_is_clean() {
        let layers = parse_stdlib_layers(STDLIB_IMAGE_LAYERS).expect("shipped stdlib parses");
        assert_eq!(layers.len(), STDLIB_IMAGE_LAYERS.len());
        assert!(layers.iter().all(|layer| layer.source == ImageLayerSource::Stdlib && layer.project.is_none()));
        ImageCatalogue::new(layers).effective("any-project").check().expect("clean catalogue");
    }

    // The executable's commit is the one a layer's pin names; other pins stay as they are.
    #[test]
    fn a_stamped_commit_reaches_the_pins_that_name_the_tree() {
        const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
        static LAYER: &[EmbeddedLayerDirectory] = &[EmbeddedLayerDirectory {
            directory: "tree-tool",
            files: &[
                ("Dockerfile.fragment", b"FROM ${BASE}\nRUN true\n", false),
                (
                    "layer.yaml",
                    b"name: tree-tool\nversion: 1.0.0\ntier: shared\nprovides: [tool:tree]\nprobe: 'true'\npins:\n  tree:\n    version: \"0000000000000000000000000000000000000000\"\n  other:\n    version: \"1.2.3\"\n",
                    false,
                ),
            ],
        }];
        let versions = |layers: Vec<ImageLayerSpec>| {
            layers[0].pins.iter().map(|(name, pin)| (name.to_string(), pin.version.to_string())).collect::<BTreeMap<_, _>>()
        };
        let stamped = versions(parse_stdlib_layers_at(LAYER, COMMIT).expect("layer parses"));
        assert_eq!(stamped, BTreeMap::from([("tree".to_string(), COMMIT.to_string()), ("other".to_string(), "1.2.3".to_string())]));
        assert_eq!(versions(parse_stdlib_layers(LAYER).expect("layer parses"))["tree"], UNSTAMPED_TREE_COMMIT);
    }

    fn shipped_catalogue() -> ImageCatalogue {
        ImageCatalogue::new(parse_stdlib_layers(STDLIB_IMAGE_LAYERS).expect("shipped stdlib parses"))
    }

    fn resolve_shipped(catalogue: &ImageCatalogue, layers: &[&str], needs: &[&str]) -> ResolvedImage {
        let request = ImageRequest::builder()
            .project("p".to_string())
            .selection(ImageSelection::builder().layers(layers.iter().map(|layer| layer.to_string()).collect()).build())
            .needs(needs.iter().map(|need| need.to_string()).collect())
            .harness_adapters(BTreeSet::from(["claude-code".to_string(), "codex".to_string()]))
            .build();
        resolve_image(catalogue, &request).unwrap_or_else(|error| panic!("resolve {layers:?} {needs:?}: {error}"))
    }

    fn names(resolved: &ResolvedImage) -> Vec<&str> {
        resolved.layers.iter().map(|layer| layer.name.as_str()).collect()
    }

    const RUNTIME: [&str; 3] = ["crew-utilities", "harness-claude-code", "harness-codex"];

    // The release ships exactly the ADR 0062 C1 catalogue, each layer at its
    // expected tier.
    #[test]
    fn shipped_stdlib_has_the_c1_layer_set() {
        let tiers = shipped_catalogue().layers().iter().map(|layer| (layer.name.clone(), layer.tier)).collect::<BTreeMap<_, _>>();
        let expected = BTreeMap::from(
            [
                ("base-ubuntu-24.04", ImageLayerTier::Base),
                ("crew-utilities", ImageLayerTier::AgentRuntime),
                ("display-x11", ImageLayerTier::Shared),
                ("fearnought", ImageLayerTier::AgentRuntime),
                ("formal-modelling", ImageLayerTier::Shared),
                ("gpu-vulkan", ImageLayerTier::Shared),
                ("harness-claude-code", ImageLayerTier::AgentRuntime),
                ("harness-codex", ImageLayerTier::AgentRuntime),
                ("harness-opencode", ImageLayerTier::AgentRuntime),
                ("node", ImageLayerTier::Shared),
                ("postgres", ImageLayerTier::Shared),
                ("rust", ImageLayerTier::Shared),
                ("zig", ImageLayerTier::Shared),
            ]
            .map(|(name, tier)| (name.to_string(), tier)),
        );
        assert_eq!(tiers, expected);
    }

    // The C1 projects' selections resolve to the expected ordered layers:
    // base first, shared layers ordered by `requires` then name, and the agent
    // runtime (both harnesses plus crew utilities) last.
    #[test]
    fn c1_selections_resolve_to_expected_layers() {
        let catalogue = shipped_catalogue();
        fn image(shared: &[&'static str]) -> Vec<&'static str> {
            ["base-ubuntu-24.04"].into_iter().chain(shared.iter().copied()).chain(RUNTIME).collect()
        }
        let flotilla = resolve_shipped(&catalogue, &["rust"], &[]);
        assert_eq!(names(&flotilla), image(&["rust"]));
        let cleat = resolve_shipped(&catalogue, &["rust", "zig"], &[]);
        assert_eq!(names(&cleat), image(&["rust", "zig"]));
        let katzensteg = resolve_shipped(&catalogue, &["rust", "zig", "node"], &[]);
        assert_eq!(names(&katzensteg), image(&["node", "rust", "zig"]));
        assert_eq!(names(&resolve_shipped(&catalogue, &["rust"], &["display:x11"])), image(&["display-x11", "rust"]));

        // Work that asks to draw gets the Vulkan layer; no other image has it.
        assert_eq!(names(&resolve_shipped(&catalogue, &["rust"], &["gpu:vulkan"])), image(&["gpu-vulkan", "rust"]));

        // A Node project selects Postgres beside it for tests that need a database.
        assert_eq!(names(&resolve_shipped(&catalogue, &["node", "postgres"], &[])), image(&["node", "postgres"]));

        // formal-modelling requires toolchain:node, which pulls the node layer
        // in and orders it first.
        let formal = resolve_shipped(&catalogue, &["rust", "formal-modelling"], &[]);
        assert_eq!(names(&formal), image(&["node", "formal-modelling", "rust"]));
        assert_eq!(names(&resolve_shipped(&catalogue, &["rust"], &["tool:quint"])), names(&formal));

        // A role fed to Fearnought needs its server, which builds with Rust and feeds with Node.
        let fed = resolve_shipped(&catalogue, &["rust"], &["tool:fearnought"]);
        assert_eq!(
            names(&fed),
            ["base-ubuntu-24.04", "node", "rust", "crew-utilities", "fearnought", "harness-claude-code", "harness-codex"]
        );

        let identities = [&flotilla, &cleat, &katzensteg, &formal].map(|resolved| resolved.identity.clone());
        assert_eq!(identities.iter().collect::<BTreeSet<_>>().len(), identities.len(), "distinct selections have distinct identities");
    }

    // Two independent loads of the release stdlib compose the same identity.
    #[test]
    fn shipped_identity_is_stable_across_loads() {
        let first = resolve_shipped(&shipped_catalogue(), &["rust", "zig"], &["display:x11"]);
        let second = resolve_shipped(&shipped_catalogue(), &["rust", "zig"], &["display:x11"]);
        assert_eq!(first, second);
    }

    // Fixture directories parse with their declared context files and
    // executable bits; undeclared files are ignored.
    #[test]
    fn fixture_directories_parse_as_stdlib_layers() {
        let layers = parse_stdlib_layers(FIXTURE).expect("fixture parses");
        assert!(layers[0].resource_name().starts_with("stdlib-base-ubuntu-24.04.1-"));
        assert!(layers[1].resource_name().starts_with("stdlib-display-x11-1.0.0-"));
        assert_eq!(layers[0].tier, ImageLayerTier::Base);
        assert_eq!(layers[0].from.as_deref(), Some(DIGEST));
        let prelude = &layers[1].context_files["prelude.d/50-display.sh"];
        assert!(prelude.executable);
        assert_eq!(layers[1].context_files.len(), 1);
        let broken = [EmbeddedLayerDirectory { directory: "broken", files: &[("layer.yaml", b"name: broken\n", false)] }];
        assert!(parse_stdlib_layers(&broken).expect_err("invalid layer").contains("stdlib image layer `broken`"));
    }

    // #4093: the shipped harness layers name the versions an SSH host's crews run; a
    // harness two layers provide pins nothing, as delivery refuses it.
    #[test]
    fn harness_pins_name_each_shipped_harness_version() {
        let layers = stdlib_image_layers().expect("stdlib");
        let version = |name: &str| {
            layers
                .iter()
                .find(|layer| layer.name == name)
                .expect("shipped harness layer")
                .pins
                .values()
                .next()
                .expect("pin")
                .version
                .clone()
        };
        assert_eq!(
            *stdlib_harness_pins(),
            BTreeMap::from(
                ["claude-code", "codex", "opencode"].map(|harness| (harness.to_string(), version(&format!("harness-{harness}"))))
            )
        );
        let mut doubled = layers.to_vec();
        let mut second = layers.iter().find(|layer| layer.name == "harness-codex").expect("codex layer").clone();
        second.name = "harness-codex-fork".into();
        doubled.push(second);
        assert_eq!(harness_pins(&doubled).keys().collect::<Vec<_>>(), ["claude-code", "opencode"]);
    }

    // The fearnought layer builds the source this workspace links (#4791): flotilla on its own
    // links flotilla-org/fearnought at the commit Cargo.lock holds, so the layer fetches that
    // repository at that commit, with the feeders at its root. In the monorepo tree fearnought is
    // a workspace package, and the layer fetches the tree at a commit, with fearnought/ beneath it.
    #[test]
    fn fearnought_layer_builds_the_source_the_workspace_links() {
        let fearnought = STDLIB_IMAGE_LAYERS.iter().find(|layer| layer.directory == "fearnought").expect("fearnought layer");
        let fragment = fearnought.files.iter().find(|(path, _, _)| *path == "Dockerfile.fragment").expect("fragment").1;
        let fragment = std::str::from_utf8(fragment).expect("UTF-8 fragment");
        assert!(!fragment.contains("{source-"), "every source token is filled: {fragment}");
        let pin = stdlib_image_layers().expect("stdlib").iter().find(|layer| layer.name == "fearnought").expect("parsed layer").pins
            ["fearnought"]
            .version
            .clone();
        assert!(pin.len() == 40 && pin.bytes().all(|byte| byte.is_ascii_hexdigit()), "a commit pin: {pin}");
        let lock = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .map(|directory| directory.join("Cargo.lock"))
            .find(|lock| lock.is_file())
            .expect("the workspace lock");
        let lock = std::fs::read_to_string(lock).expect("read the lock");
        let locked = lock.split("[[package]]").find(|entry| entry.contains("\nname = \"fearnought\"\n")).and_then(|entry| {
            entry
                .lines()
                .find_map(|line| line.strip_prefix("source = \"git+"))
                .and_then(|source| source.trim_end_matches('"').rsplit_once('#'))
        });
        match locked {
            Some((repository, commit)) => {
                assert_eq!(pin, commit);
                let repository = repository.split_once('?').map_or(repository, |(repository, _)| repository);
                assert!(fragment.contains(&format!("fetch --quiet --depth 1 {repository} ")), "fetches {repository}: {fragment}");
                assert!(fragment.contains("feeders=\"${src}/feeders\""), "feeders at the repository root: {fragment}");
            }
            None => {
                assert!(
                    fragment.contains("fetch --quiet --depth 1 https://github.com/flotilla-org/flotilla "),
                    "fetches the tree: {fragment}"
                );
                assert!(fragment.contains("feeders=\"${src}/fearnought/feeders\""), "feeders beneath fearnought/: {fragment}");
            }
        }
    }
}
