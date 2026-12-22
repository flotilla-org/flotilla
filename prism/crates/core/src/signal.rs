//! A scalar graph independent of equipment, appearance and the GPU.
//! Resolve external inputs and bind destinations when compiling the score.
//! Evaluation walks a fixed instruction list once, including shared nodes.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize, Default, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Curve {
    #[default]
    Linear,
    Smooth,
    Switch,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drive {
    pub source: String,
    pub range: Option<[f32; 2]>,
    #[serde(default)]
    pub curve: Curve,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Node {
    Constant(f32),
    Add(String, String),
    Mul(String, String),
    Map(Drive),
}
#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Scalar,
    Seconds,
}

#[derive(Clone, Copy)]
pub struct Port(usize);

enum Op<T> {
    Input(T),
    Constant(f32),
    Add(Port, Port),
    Mul(Port, Port),
    Map(Port, [f32; 2], Curve),
}
struct Step<T> {
    name: String,
    unit: Unit,
    op: Op<T>,
}
pub struct Graph<T> {
    steps: Vec<Step<T>>,
    values: Vec<Option<f32>>,
}
impl<T> Default for Graph<T> {
    fn default() -> Self {
        Self {
            steps: vec![],
            values: vec![],
        }
    }
}
pub struct Compiler<T> {
    graph: Graph<T>,
    names: BTreeMap<String, Port>,
    resolve: fn(&str) -> Option<(T, Unit)>,
}
impl<T> Compiler<T> {
    pub fn new(
        nodes: BTreeMap<String, Node>,
        resolve: fn(&str) -> Option<(T, Unit)>,
    ) -> Result<Self, String> {
        if nodes.len() > 256 {
            return Err("at most 256 named signals per score".into());
        }
        let mut c = Self {
            graph: Graph::default(),
            names: BTreeMap::new(),
            resolve,
        };
        for key in nodes.keys() {
            if key.trim().is_empty() || key.starts_with('@') || resolve(key).is_some() {
                return Err(format!("reserved signal name {key}"));
            }
        }
        let mut pending = nodes;
        let mut active = BTreeSet::new();
        while let Some(name) = pending.keys().next().cloned() {
            c.visit(&name, &mut pending, &mut active)?;
        }
        Ok(c)
    }
    fn push(&mut self, name: &str, unit: Unit, op: Op<T>) -> Port {
        let port = Port(self.graph.steps.len());
        self.graph.steps.push(Step {
            name: name.into(),
            unit,
            op,
        });
        self.names.insert(name.into(), port);
        port
    }
    fn input(&mut self, name: &str) -> Result<Port, String> {
        if let Some(port) = self.names.get(name) {
            return Ok(*port);
        }
        let (src, unit) = (self.resolve)(name).ok_or_else(|| format!("unknown signal {name}"))?;
        Ok(self.push(name, unit, Op::Input(src)))
    }
    fn visit(
        &mut self,
        name: &str,
        pending: &mut BTreeMap<String, Node>,
        active: &mut BTreeSet<String>,
    ) -> Result<Port, String> {
        if active.contains(name) {
            return Err(format!("signal cycle at {name}"));
        }
        let Some(node) = pending.remove(name) else {
            return self.input(name);
        };
        active.insert(name.into());
        let op = match &node {
            Node::Constant(v) if v.is_finite() => Op::Constant(*v),
            Node::Constant(_) => return Err(format!("non-finite constant {name}")),
            Node::Add(a, b) | Node::Mul(a, b) => {
                let a = self.visit(a, pending, active)?;
                let b = self.visit(b, pending, active)?;
                if [a, b]
                    .iter()
                    .any(|p| self.graph.steps[p.0].unit != Unit::Scalar)
                {
                    return Err(format!(
                        "{name} needs scalars, map seconds to a range first"
                    ));
                }
                if matches!(node, Node::Add(..)) {
                    Op::Add(a, b)
                } else {
                    Op::Mul(a, b)
                }
            }
            Node::Map(d) => {
                let p = self.visit(&d.source, pending, active)?;
                Self::map(p, d)?
            }
        };
        active.remove(name);
        Ok(self.push(name, Unit::Scalar, op))
    }
    fn map(p: Port, d: &Drive) -> Result<Op<T>, String> {
        let [a, b] = d.range.unwrap_or([0., 1.]);
        if a == b || !(b - a).is_finite() {
            return Err(format!("invalid range for {}", d.source));
        }
        Ok(Op::Map(p, [a, b], d.curve))
    }
    pub fn bind(&mut self, target: &str, d: Drive) -> Result<Port, String> {
        let name = format!("@{target}");
        if d.source.starts_with('@') || self.names.contains_key(&name) {
            return Err(format!("invalid or duplicated output {target}"));
        }
        let p = self.input(&d.source)?;
        Ok(self.push(&name, Unit::Scalar, Self::map(p, &d)?))
    }
    pub fn finish(mut self) -> Graph<T> {
        self.graph.values.resize(self.graph.steps.len(), None);
        self.graph
    }
}

impl<T> Graph<T> {
    pub fn evaluate(&mut self, mut read: impl FnMut(&T) -> Option<f32>) {
        for (i, step) in self.steps.iter().enumerate() {
            let get = |p: Port| self.values[p.0];
            let result = match &step.op {
                Op::Input(src) => read(src),
                Op::Constant(v) => Some(*v),
                Op::Add(a, b) => get(*a).zip(get(*b)).map(|(a, b)| a + b),
                Op::Mul(a, b) => get(*a).zip(get(*b)).map(|(a, b)| a * b),
                Op::Map(p, [a, b], curve) => get(*p).map(|v| {
                    let x = ((v - a) / (b - a)).clamp(0., 1.);
                    match curve {
                        Curve::Linear => x,
                        Curve::Smooth => x * x * (3. - 2. * x),
                        Curve::Switch => {
                            if x >= 0.5 {
                                1.
                            } else {
                                0.
                            }
                        }
                    }
                }),
            };
            self.values[i] = result.filter(|x| x.is_finite());
        }
    }
    pub fn value(&self, p: Port) -> Option<f32> {
        self.values.get(p.0).copied().flatten()
    }

    /// For inspectors outside the render path. Indices refer to earlier rows.
    pub fn describe(&self) -> serde_json::Value {
        use serde_json::json;
        self.steps
            .iter()
            .map(|s| {
                let op = match &s.op {
                    Op::Input(_) => json!({"op":"input"}),
                    Op::Constant(v) => json!({"op":"constant","value":v}),
                    Op::Add(a, b) => json!({"op":"add","inputs":[a.0,b.0]}),
                    Op::Mul(a, b) => json!({"op":"mul","inputs":[a.0,b.0]}),
                    Op::Map(p, r, c) => json!({"op":"map","inputs":[p.0],"range":r,"curve":c}),
                };
                json!({"name":s.name,"unit":s.unit,"step":op})
            })
            .collect()
    }
    pub fn values(&self) -> &[Option<f32>] {
        &self.values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str) -> Option<(&'static str, Unit)> {
        match name {
            "volume" => Some(("volume", Unit::Scalar)),
            "clock" => Some(("clock", Unit::Seconds)),
            _ => None,
        }
    }

    #[test]
    fn fanout_reads_once_and_missing_clears_every_consumer() {
        let nodes = serde_json::from_str(
            r#"{"double":{"add":["volume","volume"]},"square":{"mul":["double","double"]}}"#,
        )
        .unwrap();
        let mut c = Compiler::new(nodes, source).unwrap();
        let drive = || Drive {
            source: "square".into(),
            range: None,
            curve: Curve::Linear,
        };
        let a = c.bind("color", drive()).unwrap();
        let b = c.bind("level", drive()).unwrap();
        assert!(c.bind("color", drive()).is_err());
        let mut graph = c.finish();
        let mut count = 0;
        graph.evaluate(|_| {
            count += 1;
            Some(0.25)
        });
        assert_eq!(count, 1);
        assert_eq!([graph.value(a), graph.value(b)], [Some(0.25); 2]);
        graph.evaluate(|_| None);
        assert_eq!([graph.value(a), graph.value(b)], [None; 2]);
    }

    #[test]
    fn rejects_invalid_plans_before_evaluation() {
        for text in [
            r#"{"x":{"add":["y","volume"]},"y":{"mul":["x","volume"]}}"#,
            r#"{"x":{"mul":["clock","volume"]}}"#,
            r#"{"volume":{"constant":2}}"#,
            r#"{"x":{"map":{"source":"missing"}}}"#,
            r#"{"x":{"map":{"source":"clock","range":[2,2]}}}"#,
        ] {
            assert!(
                Compiler::new(serde_json::from_str(text).unwrap(), source).is_err(),
                "{text}"
            );
        }
    }
}
