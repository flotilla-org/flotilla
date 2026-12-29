//! An agent choice as written after its harness, `claude-code:opus:sdk`: colon segments, each
//! recognised by its value against what the harness's connector declares.

use std::fmt;

/// What a segment after the harness chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SegmentKind {
    Model,
    Shape,
}

impl fmt::Display for SegmentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Model => "model",
            Self::Shape => "shape",
        })
    }
}

/// The values one segment can hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentValues {
    Named(Vec<String>),
    /// Any value no named segment of the same connector declares: a harness's models are not a
    /// list Flotilla keeps.
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentDeclaration {
    pub kind: SegmentKind,
    pub values: SegmentValues,
    /// What a choice leaving this segment out runs with.
    pub default: Option<String>,
}

/// A connector's segments in the order they are written, each value declared in one segment
/// only, so a value alone says which segment it fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segments(Vec<SegmentDeclaration>);

impl Segments {
    pub fn new(declarations: Vec<SegmentDeclaration>) -> Result<Self, String> {
        let mut seen: Vec<(&str, SegmentKind)> = Vec::new();
        for (index, declaration) in declarations.iter().enumerate() {
            if declarations[..index].iter().any(|earlier| earlier.kind == declaration.kind) {
                return Err(format!("the {} segment is declared twice", declaration.kind));
            }
            match &declaration.values {
                SegmentValues::Named(values) => {
                    for value in values {
                        if let Some((_, kind)) = seen.iter().find(|(held, _)| held == value) {
                            return Err(format!("`{value}` is declared by both the {kind} and the {} segments", declaration.kind));
                        }
                        seen.push((value, declaration.kind));
                    }
                }
                SegmentValues::Open if declarations[..index].iter().any(|earlier| earlier.values == SegmentValues::Open) => {
                    return Err("two segments take any value, so a value can't say which it fills".to_owned());
                }
                SegmentValues::Open => {}
            }
        }
        Ok(Self(declarations))
    }

    /// The segments of a harness no connector declares: a model, as before shapes.
    pub fn model_only() -> Self {
        Self(vec![SegmentDeclaration { kind: SegmentKind::Model, values: SegmentValues::Open, default: None }])
    }

    pub fn declarations(&self) -> &[SegmentDeclaration] {
        &self.0
    }

    /// The segment `value` fills.
    pub fn segment_of(&self, value: &str) -> Option<SegmentKind> {
        let named = self
            .0
            .iter()
            .find(|segment| matches!(&segment.values, SegmentValues::Named(values) if values.iter().any(|held| held == value)));
        named.or_else(|| self.0.iter().find(|segment| segment.values == SegmentValues::Open)).map(|segment| segment.kind)
    }

    /// Whether `value` may fill segment `kind`.
    pub fn holds(&self, kind: SegmentKind, value: &str) -> bool {
        self.segment_of(value) == Some(kind)
    }

    pub fn default(&self, kind: SegmentKind) -> Option<&str> {
        self.0.iter().find(|segment| segment.kind == kind)?.default.as_deref()
    }
}

/// The segments chosen for one harness, empty where the choice left them out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChosenSegments {
    pub model: Option<String>,
    pub shape: Option<String>,
}

impl ChosenSegments {
    pub fn get(&self, kind: SegmentKind) -> Option<&str> {
        match kind {
            SegmentKind::Model => self.model.as_deref(),
            SegmentKind::Shape => self.shape.as_deref(),
        }
    }

    fn slot(&mut self, kind: SegmentKind) -> &mut Option<String> {
        match kind {
            SegmentKind::Model => &mut self.model,
            SegmentKind::Shape => &mut self.shape,
        }
    }

    /// Parses the segments after a harness, `opus:sdk`, against `segments`.
    pub fn parse<'a>(written: impl IntoIterator<Item = &'a str>, segments: &Segments) -> Result<Self, String> {
        let mut chosen = Self::default();
        for value in written {
            if !valid_model(value) {
                return Err(format!(
                    "`{value}` is not a segment: segments are alphanumerics, `.`, `_` and `-`, and a model may have `/` between them"
                ));
            }
            let kind = segments.segment_of(value).ok_or_else(|| format!("`{value}` names no segment this harness declares"))?;
            let slot = chosen.slot(kind);
            if let Some(held) = slot {
                return Err(format!("`{value}` and `{held}` both choose the {kind}"));
            }
            *slot = Some(value.to_owned());
        }
        Ok(chosen)
    }

    /// Refuses a chosen value its segment does not hold.
    pub fn check(&self, segments: &Segments) -> Result<(), String> {
        for declaration in segments.declarations() {
            if let Some(value) = self.get(declaration.kind).filter(|value| !segments.holds(declaration.kind, value)) {
                return Err(format!("`{value}` is not a {} this harness declares", declaration.kind));
            }
        }
        let declared = |kind| segments.declarations().iter().any(|declaration| declaration.kind == kind);
        match [SegmentKind::Model, SegmentKind::Shape].into_iter().find(|kind| self.get(*kind).is_some() && !declared(*kind)) {
            Some(kind) => Err(format!("this harness declares no {kind}")),
            None => Ok(()),
        }
    }

    /// The written segments, in the connector's order, empty ones dropped.
    pub fn render(&self, segments: &Segments) -> Vec<&str> {
        segments.declarations().iter().filter_map(|declaration| self.get(declaration.kind)).collect()
    }

    /// Each segment the choice left out filled with its default, where the connector has one.
    pub fn filled(&self, segments: &Segments) -> Self {
        let fill = |kind| self.get(kind).or_else(|| segments.default(kind)).map(str::to_owned);
        Self { model: fill(SegmentKind::Model), shape: fill(SegmentKind::Shape) }
    }
}

/// Whether `model` is a model's name: tokens with `/` between them, as OpenCode names a model by
/// its provider, `opencode-go/kimi-k3`.
pub fn valid_model(model: &str) -> bool {
    model.split('/').all(valid_token)
}

pub fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}
