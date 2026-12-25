//! Hold the arguments of a call against the schema that the tool states, and make its answer short.
//!
//! An argument that is misspelt or out of range is refused. Left out in silence, it would give a
//! confident answer to another question.

use probio_core::value::parse_engineering_value;
use serde_json::{json, Map, Value};

/// The arguments as the tool wants them, or what is wrong with them.
pub(super) fn checked(schema: &Value, arguments: &Value) -> Result<Value, String> {
    let empty = json!({});
    let given = if arguments.is_null() {
        &empty
    } else {
        arguments
    };
    fit(schema, given, "the arguments")
}

fn fit(schema: &Value, given: &Value, at: &str) -> Result<Value, String> {
    let kind = schema["type"].as_str().unwrap_or_default();
    let wrong = |wanted: &str| Err(format!("{at} must be {wanted}, not {given}"));
    let value = match kind {
        "object" => {
            let Some(fields) = given.as_object() else {
                return wrong("an object");
            };
            return object(schema, fields, at);
        }
        "array" => {
            let Some(items) = given.as_array() else {
                return wrong("a list");
            };
            let all: Result<Vec<Value>, String> = items
                .iter()
                .enumerate()
                .map(|(i, item)| fit(&schema["items"], item, &format!("{at}[{i}]")))
                .collect();
            return Ok(Value::Array(all?));
        }
        "string" => match given {
            Value::String(_) => given.clone(),
            // `4700` for `"4700"` says the same.
            Value::Number(n) => json!(n.to_string()),
            _ => return wrong("a string"),
        },
        "number" => match given {
            Value::Number(_) => given.clone(),
            Value::String(s) => match parse_engineering_value(s) {
                Ok(v) if v.value.is_finite() => json!(v.value),
                _ => return wrong("a number"),
            },
            _ => return wrong("a number"),
        },
        "integer" => match given
            .as_f64()
            .or_else(|| given.as_str()?.trim().parse().ok())
        {
            #[allow(clippy::cast_possible_truncation)]
            Some(n) if n.fract() == 0.0 && n.abs() < 9e15 => json!(n as i64),
            _ => return wrong("a whole number"),
        },
        "boolean" if !given.is_boolean() => return wrong("true or false"),
        _ => given.clone(),
    };
    if let Some(choices) = schema["enum"].as_array() {
        let same = |c: &&Value| match (c.as_str(), value.as_str()) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => **c == value,
        };
        let Some(choice) = choices.iter().find(same) else {
            return wrong(&format!("one of {}", names(choices.iter())));
        };
        return Ok(choice.clone());
    }
    if let Some(n) = value.as_f64() {
        let limit = |key: &str| schema[key].as_f64();
        if let Some(least) = limit("minimum").filter(|l| n < *l) {
            return wrong(&format!("at least {least}"));
        }
        if let Some(least) = limit("exclusiveMinimum").filter(|l| n <= *l) {
            return wrong(&format!("more than {least}"));
        }
        if let Some(most) = limit("maximum").filter(|l| n > *l) {
            return wrong(&format!("at most {most}"));
        }
        if let Some(most) = limit("exclusiveMaximum").filter(|l| n >= *l) {
            return wrong(&format!("less than {most}"));
        }
    }
    Ok(value)
}

fn object(schema: &Value, given: &Map<String, Value>, at: &str) -> Result<Value, String> {
    let known = schema["properties"].as_object();
    let others = &schema["additionalProperties"];
    let mut out = Map::new();
    for (key, value) in given {
        // Null is how some clients send what they leave out.
        if value.is_null() {
            continue;
        }
        let one = match known.and_then(|k| k.get(key)) {
            Some(own) => own,
            None if others.is_object() => others,
            None if known.is_none() => {
                out.insert(key.clone(), value.clone());
                continue;
            }
            None => {
                let all = known.into_iter().flat_map(|k| k.keys());
                return Err(format!(
                    "{at} can't have `{key}`. Known: {}",
                    all.cloned().collect::<Vec<_>>().join(", ")
                ));
            }
        };
        let place = if at == "the arguments" {
            format!("`{key}`")
        } else {
            format!("{at}.{key}")
        };
        out.insert(key.clone(), fit(one, value, &place)?);
    }
    let missing = schema["required"].as_array().into_iter().flatten();
    for key in missing.filter_map(Value::as_str) {
        if !out.contains_key(key) {
            return Err(format!("missing required `{key}` in {at}"));
        }
    }
    Ok(Value::Object(out))
}

fn names<'a>(all: impl Iterator<Item = &'a Value>) -> String {
    all.map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Say that nothing else is allowed wherever a schema lists what is.
pub(super) fn close(schema: &mut Value) {
    if let Some(fields) = schema.as_object_mut() {
        if fields.contains_key("properties") && !fields.contains_key("additionalProperties") {
            fields.insert("additionalProperties".into(), json!(false));
        }
        for part in ["items", "additionalProperties"] {
            if let Some(inner) = fields.get_mut(part) {
                close(inner);
            }
        }
        let own = fields.get_mut("properties").and_then(Value::as_object_mut);
        for inner in own.into_iter().flat_map(Map::values_mut) {
            close(inner);
        }
    }
}

/// Leave out what is null and digits that mean nothing.
pub(super) fn tidy(data: &mut Value) {
    match data {
        Value::Object(fields) => {
            fields.retain(|_, v| !v.is_null());
            fields.values_mut().for_each(tidy);
        }
        Value::Array(items) => items.iter_mut().for_each(tidy),
        Value::Number(n) if n.is_f64() => {
            if let Some(short) = n.as_f64().and_then(|v| format!("{v:.5e}").parse().ok()) {
                *data = json!(short_float(short));
            }
        }
        _ => {}
    }
}

/// `12` for `12.0`.
fn short_float(v: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if v.fract() == 0.0 && v.abs() < 1e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "net": { "type": "string" },
                "rise_s": { "type": "number", "exclusiveMinimum": 0 },
                "runs": { "type": "integer", "minimum": 20, "maximum": 2000 },
                "kind": { "type": "string", "enum": ["can", "lvds"] },
                "values": { "type": "object", "additionalProperties": { "type": "string" } },
                "signals": { "type": "object", "additionalProperties": {
                    "type": "object", "properties": { "hertz": { "type": "number" } }
                } },
                "cables": { "type": "array", "items": { "type": "string" } },
                "any": { "type": "object" }
            },
            "required": ["net"]
        })
    }

    #[test]
    fn what_is_meant_is_taken() {
        let given = json!({
            "net": "SCK", "rise_s": "2n", "runs": 60.0, "kind": "CAN", "cables": null,
            "values": { "R1": 4700 }, "signals": { "SCK": { "hertz": "8Meg" } }, "any": { "x": 1 }
        });
        let args = checked(&schema(), &given).unwrap();
        assert!((args["rise_s"].as_f64().unwrap() - 2e-9).abs() < 1e-18);
        assert_eq!(args["runs"], 60);
        assert_eq!(args["kind"], "can");
        assert_eq!(args["values"]["R1"], "4700");
        assert_eq!(args["signals"]["SCK"]["hertz"], 8e6);
        assert_eq!(args["any"]["x"], 1);
        assert!(args.get("cables").is_none());
    }

    #[test]
    fn what_is_wrong_is_said() {
        for (given, says) in [
            (json!({}), "missing required `net`"),
            (json!(null), "missing required `net`"),
            (json!([1]), "must be an object"),
            (
                json!({ "net": "A", "rize_s": 1 }),
                "can't have `rize_s`. Known: ",
            ),
            (json!({ "net": ["A"] }), "`net` must be a string"),
            (
                json!({ "net": "A", "rise_s": 0 }),
                "`rise_s` must be more than 0",
            ),
            (json!({ "net": "A", "rise_s": "fast" }), "must be a number"),
            (
                json!({ "net": "A", "runs": 5 }),
                "`runs` must be at least 20",
            ),
            (json!({ "net": "A", "runs": 20.5 }), "a whole number"),
            (json!({ "net": "A", "runs": 9999 }), "at most 2000"),
            (json!({ "net": "A", "kind": "usb" }), "one of can, lvds"),
            (
                json!({ "net": "A", "signals": { "SCK": { "hz": 1 } } }),
                "`signals`.SCK can't have `hz`",
            ),
            (
                json!({ "net": "A", "cables": ["J1", {}] }),
                "`cables`[1] must be a string",
            ),
        ] {
            let why = checked(&schema(), &given).unwrap_err();
            assert!(why.contains(says), "{given}: {why}");
        }
    }

    #[test]
    fn answers_are_short() {
        let mut data = json!({
            "a": 0.123_456_789, "b": null, "c": [1.0, 24e6, 7], "d": { "e": null, "f": -1.5e-12 },
            "g": 1e300, "h": "0.123456789"
        });
        tidy(&mut data);
        assert_eq!(
            data,
            json!({ "a": 0.123_457, "c": [1, 24_000_000, 7], "d": { "f": -1.5e-12 }, "g": 1e300,
                "h": "0.123456789" })
        );
    }

    #[test]
    fn a_closed_schema_says_so() {
        let mut s = schema();
        close(&mut s);
        assert_eq!(s["additionalProperties"], false);
        let signal = &s["properties"]["signals"]["additionalProperties"];
        assert_eq!(signal["additionalProperties"], false);
        assert!(s["properties"]["any"].get("additionalProperties").is_none());
    }
}
