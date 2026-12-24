//! What a conversation waits on, as text, and an answer to it from words.
use conversation_events::{Interrupt, ResumeEntry, ResumeStatus};
use serde_json::{Map, Value};

/// One thing an interrupt asks: a field of its answer.
struct Question<'a> {
    key: &'a str,
    /// Its own text, where the interrupt's message isn't it.
    text: Option<&'a str>,
    choices: Vec<Choice<'a>>,
    /// Text of one's own is an answer.
    free: bool,
    /// Any number of the choices may be given.
    many: bool,
}

struct Choice<'a> {
    value: &'a Value,
    title: &'a str,
}

/// In the order asked, which `required` keeps and a JSON object may not.
fn questions(interrupt: &Interrupt) -> Vec<Question<'_>> {
    let Some(schema) = &interrupt.response_schema else { return vec![] };
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else { return vec![] };
    let required = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    let mut keys: Vec<&str> = required.filter(|key| properties.contains_key(*key)).collect();
    keys.extend(properties.keys().map(String::as_str).filter(|key| !keys.contains(key)).collect::<Vec<_>>());
    let question = |key| {
        let property = &properties[key];
        let many = property.get("type").and_then(Value::as_str) == Some("array");
        let of = if many { property.get("items").unwrap_or(&Value::Null) } else { property };
        let offered = ["oneOf", "anyOf"].into_iter().find_map(|kind| of.get(kind)).and_then(Value::as_array);
        let offered = offered.map(Vec::as_slice).unwrap_or_default();
        Question {
            key,
            text: property.get("description").and_then(Value::as_str),
            free: offered.is_empty() || offered.iter().any(|offer| offer.get("const").is_none()),
            choices: offered
                .iter()
                .filter_map(|offer| {
                    let value = offer.get("const")?;
                    Some(Choice { value, title: offer.get("title").and_then(Value::as_str).or(value.as_str()).unwrap_or_default() })
                })
                .collect(),
            many,
        }
    };
    keys.into_iter().map(question).collect()
}

impl Question<'_> {
    fn offers(&self) -> String {
        let mut offers: Vec<&str> = self.choices.iter().map(|choice| choice.title).collect();
        if self.free {
            offers.push(if offers.is_empty() { "any text" } else { "or any text" });
        }
        offers.join(", ")
    }

    /// The choice `word` names, by its title or value, else the text itself
    /// where that is an answer.
    fn answer(&self, word: &str) -> Option<Value> {
        let named = |choice: &&Choice| {
            choice.title.eq_ignore_ascii_case(word) || choice.value.as_str().is_some_and(|v| v.eq_ignore_ascii_case(word))
        };
        let choice = self.choices.iter().find(named).map(|choice| choice.value.clone());
        choice.or_else(|| (self.free && !word.is_empty()).then(|| Value::from(word)))
    }

    fn answered(&self, word: &str) -> Result<Value, String> {
        let one = || self.answer(word).ok_or_else(|| format!("{word:?} is not one of: {}", self.offers()));
        if !self.many {
            return one();
        }
        // A choice may hold a comma itself, so the whole is tried first.
        let whole = self.choices.iter().any(|choice| choice.title.eq_ignore_ascii_case(word));
        let words = if whole { vec![word] } else { word.split(',').map(str::trim).collect() };
        let answers = words.into_iter().map(|word| self.answer(word).ok_or_else(|| format!("{word:?} is not one of: {}", self.offers())));
        answers.collect::<Result<Vec<_>, _>>().map(Value::from)
    }
}

/// What `interrupt` asks and the answers it takes, a line for each question.
/// `call` is the tool call it asks to approve, as text, if known.
pub fn describe(interrupt: &Interrupt, call: Option<&str>) -> Vec<String> {
    let questions = questions(interrupt);
    let mut lines: Vec<String> = call.map(str::to_owned).into_iter().collect();
    match &interrupt.message {
        // An approval's message is often its call's title again.
        Some(message) if !call.is_some_and(|call| call.contains(message)) => lines.push(message.clone()),
        None if call.is_none() && questions.iter().all(|question| question.text.is_none()) => lines.push(interrupt.reason.clone()),
        _ => {}
    }
    for question in &questions {
        lines.push(match question.text {
            Some(text) => format!("{text} [{}]", question.offers()),
            None => format!("[{}]", question.offers()),
        });
    }
    lines
}

/// An answer to `interrupt`: one word or text for each thing it asks.
pub fn answer(interrupt: &Interrupt, words: &[String]) -> Result<ResumeEntry, String> {
    let questions = questions(interrupt);
    if questions.len() != words.len() {
        return Err(format!(
            "it asks {} things, and {} were answered:\n{}",
            questions.len(),
            words.len(),
            describe(interrupt, None).join("\n")
        ));
    }
    let answers = questions.iter().zip(words).map(|(question, word)| Ok((question.key.to_owned(), question.answered(word)?)));
    let payload = answers.collect::<Result<Map<_, _>, String>>()?;
    Ok(ResumeEntry { interrupt_id: interrupt.id.clone(), status: ResumeStatus::Resolved, payload: Some(payload.into()) })
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    // The feeders' two shapes. An approval takes a choice by its title or its
    // value and nothing else. Questions are answered in the order asked, each
    // by a choice or, where it offers that, text of one's own; one that takes
    // several gets a list.
    #[test]
    fn words_answer_an_approval_or_each_question_in_order() {
        let decision = json!({"oneOf": [{"const": "allow", "title": "Approve"}, {"const": "deny", "title": "Deny"}]});
        let approval: Interrupt =
            from_value(json!({"id": "i", "responseSchema": {"required": ["decision"], "properties": {"decision": decision}}})).unwrap();
        for word in ["approve", "ALLOW"] {
            assert_eq!(answer(&approval, &words(&[word])).unwrap().payload, Some(json!({"decision": "allow"})));
        }
        for refused in [&["maybe"][..], &[""], &[], &["approve", "deny"]] {
            assert!(answer(&approval, &words(refused)).is_err(), "{refused:?}");
        }

        let choices = json!([{"const": "Red"}, {"const": "Green, or so"}, {"type": "string", "title": "Other"}]);
        let asked = json!({"id": "i", "reason": "question", "responseSchema": {"required": ["z", "a"], "properties": {
            "a": {"description": "Which?", "type": "array", "items": {"anyOf": choices}}, "z": {"description": "One?", "anyOf": choices}}}});
        let asked: Interrupt = from_value(asked).unwrap();
        let given = |given: &[&str]| answer(&asked, &words(given)).unwrap().payload.unwrap();
        assert_eq!(given(&["mauve", "red, blue"]), json!({"z": "mauve", "a": ["Red", "blue"]}));
        assert_eq!(given(&["red", "green, or so"]), json!({"z": "Red", "a": ["Green, or so"]}));
        assert_eq!(describe(&asked, None).len(), 2);
    }
}
