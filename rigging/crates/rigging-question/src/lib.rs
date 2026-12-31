//! Something a person answers, and nothing of how it is drawn. README.md.

/// How a question is answered, and so what its value is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `true` or `false`.
    Switch,
    /// A number, with the least and the most it is offered as. A value may
    /// still be outside them.
    Amount {
        range: Option<(f32, f32)>,
        whole: bool,
    },
    /// The value of one of the choices.
    One,
    /// The values of any of the choices, with a space between them.
    Many,
    Text,
    /// `#rrggbbaa`.
    Color,
    /// Text to read, answered elsewhere.
    Shown,
    /// What its button says.
    Action,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    /// What to know before choosing it.
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    /// The same for as long as it is the same question.
    pub name: String,
    pub label: String,
    pub help: String,
    pub kind: Kind,
    pub value: String,
    pub choices: Vec<Choice>,
    /// Where the value comes from, as a person reads it.
    pub source: String,
    /// The person gave the value.
    pub own: bool,
    /// The value undoing would return to; None where there is nothing to undo.
    pub undo: Option<String>,
}

/// Questions that belong together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub title: String,
    pub questions: Vec<Question>,
}

impl Question {
    pub fn new(name: impl Into<String>, label: impl Into<String>, kind: Kind) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            help: String::new(),
            kind,
            value: String::new(),
            choices: Vec::new(),
            source: String::new(),
            own: false,
            undo: None,
        }
    }

    pub fn is_chosen(&self, choice: &Choice) -> bool {
        match self.kind {
            Kind::Many => self.value.split_whitespace().any(|value| value == choice.value),
            _ => self.value == choice.value,
        }
    }

    /// The value as a person reads it: the labels of what is chosen, or the
    /// value itself where no choice has it.
    pub fn shown(&self) -> String {
        let chosen: Vec<_> = self.choices.iter().filter(|choice| self.is_chosen(choice)).map(|choice| choice.label.as_str()).collect();
        if chosen.is_empty() { self.value.clone() } else { chosen.join(", ") }
    }

    /// How far the value is along its range, from 0 to 1; None without one.
    pub fn along(&self) -> Option<f32> {
        let Kind::Amount { range: Some((least, most)), .. } = self.kind else { return None };
        let value: f32 = self.value.parse().ok()?;
        Some(((value - least) / (most - least)).clamp(0.0, 1.0))
    }

    /// The value `along` its range, from 0 to 1: a whole number, or one to a
    /// thousandth of the range.
    pub fn at(&self, along: f32) -> Option<String> {
        let Kind::Amount { range: Some((least, most)), whole } = self.kind else { return None };
        let value = least + (most - least) * along.clamp(0.0, 1.0);
        if whole {
            return Some(value.round().to_string());
        }
        let places = (3.0 - (most - least).log10()).ceil().clamp(0.0, 6.0) as i32;
        let scale = 10f64.powi(places);
        Some(((f64::from(value) * scale).round() / scale).to_string())
    }
}
