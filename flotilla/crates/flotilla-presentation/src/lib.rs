//! Presentation as data files beside the crate that declares the verbs it presents.
//!
//! - `verbs/<kind>.yaml`: one [`Presentation`] entry (`rigging-verbs-serve`'s) per native verb on `<kind>`, adding how the
//!   verb is shown and which rows it applies to.
//! - `views/<kind>.<name>.json`: a table's built-in view, a binnacle Layout document.
//!
//! The declaring crate's build script calls `flotilla_presentation_bake::bake`, which parses each
//! file into its type, fails the build on a malformed one, and writes it as deterministic CBOR
//! for the crate to include with [`baked!`]. The binary reads no files and parses no YAML.
//! `verbs/verbs.schema.json` at the repository root is [`schema_json`], checked in for editors.

pub use rigging_verbs_serve::{ParamPresentation, Picks, Presentation};

/// One baked `verbs/<kind>.yaml`: the kind and its entries as CBOR.
pub type BakedVerbs = (&'static str, &'static [u8]);

/// The entries of baked verb files.
pub fn presentations(files: &[BakedVerbs]) -> Vec<Presentation> {
    files
        .iter()
        .flat_map(|(kind, bytes)| {
            flotilla_cbor::from_slice::<Vec<Presentation>>(bytes, &flotilla_cbor::DEFAULT_LIMITS)
                .unwrap_or_else(|error| panic!("the baked verbs/{kind}.yaml does not decode: {error}"))
        })
        .collect()
}

/// Decodes a baked view as `T`, the Layout type the reader uses.
pub fn view<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    flotilla_cbor::from_slice(bytes, &flotilla_cbor::DEFAULT_LIMITS).map_err(|error| error.to_string())
}

/// Includes the files the crate's build script baked: `VERBS`, a [`BakedVerbs`] per verb file,
/// and `VIEWS`, a `(kind, name, layout CBOR)` per view file.
#[macro_export]
macro_rules! baked {
    () => {
        include!(concat!(env!("OUT_DIR"), "/presentation.rs"));
    };
}

/// The JSON Schema of a `verbs/<kind>.yaml` file, as checked in at `verbs/verbs.schema.json`:
/// pretty-printed with a final newline.
pub fn schema_json() -> String {
    let schema = schemars::schema_for!(Vec<Presentation>);
    let mut text = serde_json::to_string_pretty(&schema).expect("a schema writes as JSON");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: the checked-in schema is the one the types generate, so an edited type without
    // a regenerated schema fails here. Regenerate with
    // `FLOTILLA_WRITE_SCHEMA=1 buck2 test //flotilla:flotilla-presentation-unittest`.
    #[test]
    fn the_checked_in_schema_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../verbs/verbs.schema.json");
        let generated = schema_json();
        if std::env::var_os("FLOTILLA_WRITE_SCHEMA").is_some() {
            std::fs::write(path, &generated).expect("write the schema");
        }
        let checked_in = std::fs::read_to_string(path).unwrap_or_default();
        assert!(checked_in == generated, "verbs/verbs.schema.json is stale; regenerate it with FLOTILLA_WRITE_SCHEMA=1");
    }
}
