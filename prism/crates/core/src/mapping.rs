//! Named inputs and normalized destinations compiled once outside the draw loop.

use crate::signal::{Compiler, Drive, Graph, Node, Port, Unit};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageSpec {
    weight: Drive,
    #[serde(deserialize_with = "unique")]
    bindings: BTreeMap<String, Drive>,
}

struct Page {
    weight: Port,
    bindings: Vec<(usize, Port)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    #[serde(default)]
    pages: Vec<PageSpec>,
    #[serde(default, deserialize_with = "unique")]
    nodes: BTreeMap<String, Node>,
    #[serde(deserialize_with = "unique")]
    bindings: BTreeMap<String, Drive>,
}

// JSON objects would otherwise silently keep the last wiring for a repeated name.
pub fn unique<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    struct Names<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Names<T> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object with unique names")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut input: M) -> Result<Self::Value, M::Error> {
            let mut result = BTreeMap::new();
            while let Some(name) = input.next_key::<String>()? {
                if result.contains_key(&name) {
                    return Err(de::Error::custom(format!("duplicate name {name}")));
                }
                result.insert(name, input.next_value()?);
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Names(std::marker::PhantomData))
}

pub struct Mapping<S> {
    graph: Graph<S>,
    ports: Vec<Option<Port>>,
    pages: Vec<Page>,
}

impl<S> Mapping<S> {
    /// Destinations define the output order. An omitted binding leaves its slot unknown.
    pub fn compile(
        json: &str,
        resolve: fn(&str) -> Option<(S, Unit)>,
        destinations: &[&str],
    ) -> Result<Self, String> {
        if json.len() > 64 * 1024 {
            return Err("mapping exceeds 64 KiB".into());
        }
        let spec = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Self::from_spec(spec, resolve, destinations)
    }

    /// Hosts can flatten this spec alongside their own strongly typed extensions.
    /// Apply the document size limit before parsing the outer document.
    pub fn from_spec(
        mut spec: Spec,
        resolve: fn(&str) -> Option<(S, Unit)>,
        destinations: &[&str],
    ) -> Result<Self, String> {
        let mut compiler = Compiler::new(spec.nodes, resolve)?;
        let mut seen = BTreeSet::new();
        let mut ports = Vec::with_capacity(destinations.len());
        for &name in destinations {
            if name.trim().is_empty() || name.starts_with('@') || !seen.insert(name) {
                return Err(format!("invalid or repeated destination {name}"));
            }
            let port = spec
                .bindings
                .remove(name)
                .map(|drive| compiler.bind(name, drive))
                .transpose()?;
            ports.push(port);
        }
        if let Some(name) = spec.bindings.keys().next() {
            return Err(format!("unknown destination {name}"));
        }
        let mut pages = Vec::new();
        for (i, page) in spec.pages.into_iter().enumerate() {
            if page.bindings.is_empty() {
                return Err(format!("page {i} has no bindings"));
            }
            let weight = compiler.bind(&format!("pages/{i}/weight"), page.weight)?;
            let mut bindings = Vec::new();
            for (name, drive) in page.bindings {
                let index = destinations
                    .iter()
                    .position(|&dest| dest == name)
                    .ok_or_else(|| format!("page {i} unknown destination {name}"))?;
                bindings.push((
                    index,
                    compiler.bind(&format!("pages/{i}/bindings/{name}"), drive)?,
                ));
            }
            pages.push(Page { weight, bindings });
        }
        Ok(Self {
            pages,
            graph: compiler.finish(),
            ports,
        })
    }

    /// Overwrite every slot on each sample, including gaps and disconnected controls.
    /// If the host changes destination count, discard the sample until it recompiles.
    pub fn sample(&mut self, read: impl FnMut(&S) -> Option<f32>, out: &mut [Option<f32>]) {
        if out.len() != self.ports.len() {
            out.fill(None);
            return;
        }
        self.graph.evaluate(read);
        for (slot, port) in out.iter_mut().zip(&self.ports) {
            *slot = port.and_then(|p| self.graph.value(p));
        }
        // Re-evaluate from the base each frame. Missing selectors relinquish
        // ownership. A selected but missing source remains unknown.
        for page in &self.pages {
            let Some(weight) = self.graph.value(page.weight) else {
                continue;
            };
            if weight <= 0. {
                continue;
            }
            for &(index, port) in &page.bindings {
                let target = self.graph.value(port);
                out[index] = if weight >= 1. {
                    target
                } else {
                    out[index].zip(target).map(|(a, b)| a + (b - a) * weight)
                };
            }
        }
    }

    pub fn describe(&self) -> serde_json::Value {
        self.graph.describe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str) -> Option<(usize, Unit)> {
        match name {
            "external" => Some((0, Unit::Scalar)),
            "time" => Some((1, Unit::Seconds)),
            _ => None,
        }
    }

    #[test]
    fn mixed_inputs_fan_out_and_clear_on_gap() {
        let mut map = Mapping::compile(
            r#"{
                "nodes": {
                    "phase":{"map":{"source":"time","range":[2,6]}},
                    "amount":{"mul":["external","phase"]}
                },
                "bindings": {
                    "a":{"source":"amount","curve":"smooth"},
                    "b":{"source":"amount","range":[1,0]},
                    "c":{"source":"external"}
                }
            }"#,
            source,
            &["b", "unbound", "c", "a"],
        )
        .unwrap();
        let mut out = [Some(1.); 4];
        for (inputs, expected) in [
            (
                [Some(0.5), Some(4.)],
                [Some(0.75), None, Some(0.5), Some(0.15625)],
            ),
            ([Some(2.), Some(6.)], [Some(0.), None, Some(1.), Some(1.)]),
            ([Some(-1.), None], [None, None, Some(0.), None]),
            ([Some(f32::NAN), Some(6.)], [None; 4]),
            ([None, None], [None; 4]),
        ] {
            let mut reads = [0; 2];
            map.sample(
                |&i| {
                    reads[i] += 1;
                    inputs[i]
                },
                &mut out,
            );
            assert_eq!(out, expected);
            assert_eq!(reads, [1, 1]);
        }
        out.fill(Some(1.));
        map.sample(|_| Some(1.), &mut out[..3]);
        assert_eq!(out[..3], [None; 3]);
    }

    #[test]
    fn reject_ambiguous_and_invalid_wiring() {
        for json in [
            r#"{"automation":{},"bindings":{}}"#,
            r#"{"bindings":{"other":{"source":"time"}}}"#,
            r#"{"bindings":{"a":{"source":"missing"}}}"#,
            r#"{"bindings":{"a":{"source":"external","range":[0,0]}}}"#,
            r#"{"bindings":{"a":{"source":"time"},"a":{"source":"external"}}}"#,
            r#"{"nodes":{"b":{"constant":0},"b":{"constant":1}},"bindings":{}}"#,
            r#"{"nodes":{"b":{"add":["external","time"]}},"bindings":{}}"#,
            r#"{"nodes":{"b":{"mul":["b","external"]}},"bindings":{}}"#,
            r#"{"bindings":{},"typo":1}"#,
        ] {
            assert!(Mapping::compile(json, source, &["a"]).is_err(), "{json}");
        }
        assert!(Mapping::compile(r#"{"bindings":{}}"#, source, &["a", "a"]).is_err());
        let oversized = " ".repeat(65536) + r#"{"bindings":{}}"#;
        assert!(Mapping::compile(&oversized, source, &[]).is_err());
    }

    #[test]
    fn page_weights_mix_current_sources_and_seek() {
        let mut m=Mapping::compile(r#"{"bindings":{"a":{"source":"external"}},"nodes":{"one":{"constant":1}},"pages":[{"weight":{"source":"time","range":[0,10]},"bindings":{"a":{"source":"one"}}}]}"#,source,&["a"]).unwrap();
        let mut out = [None];
        for (time, value) in [(5., 0.625), (10., 1.), (0., 0.25), (5., 0.625)] {
            m.sample(|&i| Some([0.25, time][i]), &mut out);
            assert_eq!(out, [Some(value)]);
        }
    }
}
