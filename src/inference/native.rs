//! Preflight the single-function chat contract before reserving a call.
//! The installed adapter still checks the actual request before delivery.
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn label(value: &str, limit: usize) -> bool {
    (1..=limit).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        !s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
            .is_empty()
    })
}

fn function(tool: &Value) -> Option<(&str, &str)> {
    let spec = &tool["function"];
    let name = spec["name"].as_str()?;
    let argument = spec["parameters"]["properties"]
        .as_object()?
        .keys()
        .next()?;
    let description = spec["description"].as_str()?;
    (label(name, 64)
        && label(argument, 64)
        && *tool
            == json!({
                "type":"function","function":{"name":name,"description":description,
                "parameters":{"type":"object","properties":{(argument):{"type":"string"}},
                "required":[argument],"additionalProperties":false}}
            }))
    .then_some((name, argument))
}

pub(super) fn conversation(prompt: &str) -> Option<Value> {
    let input: Value = wire::decode(prompt.as_bytes()).ok()?;
    let [tool] = input["tools"].as_array()?.as_slice() else {
        return None;
    };
    let (name, argument) = function(tool)?;
    let messages = input["messages"].as_array()?;
    if input.as_object()?.len() != 2 || !(2..=128).contains(&messages.len()) {
        return None;
    }
    let mut turns = messages.iter();
    for role in ["system", "user"] {
        let m = turns.next()?;
        if m.as_object()?.len() != 2 || m["role"] != role || !nonempty(&m["content"]) {
            return None;
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(m) = turns.next() {
        let calls = m["tool_calls"].as_array()?;
        let content = m.get("content")?;
        if m.as_object()?.len() != 3
            || m["role"] != "assistant"
            || !(content.is_string() || content.is_null())
            || calls.is_empty()
            || seen.len() + calls.len() > 64
        {
            return None;
        }
        for call in calls {
            let id = call["id"].as_str()?;
            let f = &call["function"];
            let raw = f["arguments"].as_str()?;
            let args: Value = wire::decode(raw.as_bytes()).ok()?;
            let result = turns.next()?;
            if call.as_object()?.len() != 3
                || call["type"] != "function"
                || !label(id, 128)
                || !seen.insert(id)
                || f.as_object()?.len() != 2
                || f["name"] != name
                || args.as_object()?.len() != 1
                || !nonempty(&args[argument])
                || result.as_object()?.len() != 3
                || result["role"] != "tool"
                || result["tool_call_id"] != id
                || !result["content"].is_string()
            {
                return None;
            }
        }
    }
    Some(input)
}
