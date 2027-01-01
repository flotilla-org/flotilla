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
    /// It must be answered.
    required: bool,
}

struct Choice<'a> {
    value: &'a Value,
    title: &'a str,
}

/// In the order asked, which `required` keeps and a JSON object may not.
fn questions(interrupt: &Interrupt) -> Vec<Question<'_>> {
    let Some(schema) = &interrupt.response_schema else { return vec![] };
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else { return vec![] };
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let mut keys: Vec<&str> = required.iter().copied().filter(|key| properties.contains_key(*key)).collect();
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
            required: required.contains(&key),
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
        let asked = match question.text {
            Some(text) => format!("{text} [{}]", question.offers()),
            None => format!("[{}]", question.offers()),
        };
        lines.push(if question.required { asked } else { format!("{asked} (optional)") });
    }
    lines
}

/// An answer to `interrupt`: one word or text for each required thing it asks,
/// in order, and any optional ones after them; a field left out is omitted.
pub fn answer(interrupt: &Interrupt, words: &[String]) -> Result<ResumeEntry, String> {
    let questions = questions(interrupt);
    let required = questions.iter().filter(|question| question.required).count();
    let enough = words.len() <= questions.len() && words.len() >= required && (required > 0 || !words.is_empty() || questions.is_empty());
    if !enough {
        return Err(format!(
            "it asks {} things{}, and {} were answered:\n{}",
            questions.len(),
            if required == questions.len() { String::new() } else { format!(" ({required} required)") },
            words.len(),
            describe(interrupt, None).join("\n")
        ));
    }
    let mut payload = Map::new();
    for (question, word) in questions.iter().zip(words) {
        // An explicit empty word for an optional field leaves it out.
        if !question.required && word.is_empty() {
            continue;
        }
        payload.insert(question.key.to_owned(), question.answered(word)?);
    }
    if payload.is_empty() && !questions.is_empty() && required == 0 {
        return Err(format!(
            "it asks {} things, none required, and none were answered:\n{}",
            questions.len(),
            describe(interrupt, None).join("\n")
        ));
    }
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
        assert_eq!(describe(&asked, None), ["One? [Red, Green, or so, or any text]", "Which? [Red, Green, or so, or any text]"]);
        assert!(answer(&asked, &words(&["mauve"])).is_err(), "a required field is still required");
        assert!(answer(&asked, &words(&["mauve", "red", "extra"])).is_err(), "more answers than fields");
    }

    // OpenCode's question tool asks a choice and an optional free-text field.
    #[test]
    fn an_optional_field_may_be_left_out_and_is_then_omitted_from_the_payload() {
        let opencode: Interrupt = from_value(json!({"id": "i", "reason": "question", "responseSchema": {
            "type": "object", "required": [], "properties": {
                "q0": {"type": "string", "title": "Pick", "description": "Which one?", "oneOf": [
                    {"const": "coffee", "title": "Coffee"}, {"const": "tea", "title": "Tea"}
                ]},
                "q0_custom": {"type": "string", "title": "Pick (other)", "description": "Type your own answer"}
            }
        }}))
        .unwrap();
        assert_eq!(answer(&opencode, &words(&["Coffee"])).unwrap().payload, Some(json!({"q0": "coffee"})));
        assert_eq!(answer(&opencode, &words(&["Coffee", ""])).unwrap().payload, Some(json!({"q0": "coffee"})));
        assert_eq!(
            answer(&opencode, &words(&["Coffee", "oat milk"])).unwrap().payload,
            Some(json!({"q0": "coffee", "q0_custom": "oat milk"}))
        );
        assert_eq!(describe(&opencode, None), ["Which one? [Coffee, Tea] (optional)", "Type your own answer [any text] (optional)"]);
        for refused in [&[][..], &[""][..], &["", ""][..], &["Coffee", "oat milk", "extra"][..]] {
            assert!(answer(&opencode, &words(refused)).is_err(), "{refused:?}");
        }

        let mixed: Interrupt = from_value(json!({"id": "i", "reason": "question", "responseSchema": {
            "type": "object", "required": ["choice"], "properties": {
                "choice": {"description": "Which?", "oneOf": [{"const": "a", "title": "A"}]},
                "note": {"description": "Note"}
            }
        }}))
        .unwrap();
        assert_eq!(answer(&mixed, &words(&["A"])).unwrap().payload, Some(json!({"choice": "a"})));
        assert_eq!(answer(&mixed, &words(&["A", "ship"])).unwrap().payload, Some(json!({"choice": "a", "note": "ship"})));
        assert!(answer(&mixed, &words(&[])).is_err());
        assert_eq!(describe(&mixed, None), ["Which? [A]", "Note [any text] (optional)"]);
    }
}
