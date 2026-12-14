//! Strict JSON-schema validation for tool arguments.
//!
//! Tool schemas are the contract between the model and the harness. Weak local
//! models frequently emit misspelled, missing or wrongly typed arguments; the
//! runtime rejects those before execution with a precise message the model can
//! repair instead of failing halfway through a file change.

use serde_json::Value;

/// Returns `Ok(())` when `value` satisfies the subset of JSON Schema used by
/// built-in tools, otherwise a list of human-readable violations.
pub fn validate(schema: &Value, value: &Value) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    validate_at("$", schema, value, &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_at(path: &str, schema: &Value, value: &Value, errors: &mut Vec<String>) {
    let Some(schema) = schema.as_object() else {
        return;
    };
    if let Some(expected) = schema.get("type") {
        let matches = match expected {
            Value::String(kind) => type_matches(kind, value),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .any(|kind| type_matches(kind, value)),
            _ => true,
        };
        if !matches {
            let expected = match expected {
                Value::String(kind) => kind.clone(),
                other => other.to_string(),
            };
            errors.push(format!(
                "{path}: expected type {expected}, got {}",
                json_type(value)
            ));
            return;
        }
    }
    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array) {
        if !enum_values.iter().any(|candidate| candidate == value) {
            errors.push(format!(
                "{path}: value {value} is not one of {enum_values:?}"
            ));
        }
    }
    match value {
        Value::Object(object) => {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for name in required.iter().filter_map(Value::as_str) {
                    if !object.contains_key(name) {
                        errors.push(format!("{path}.{name}: required field is missing"));
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(properties) = properties {
                for (name, child) in object {
                    if let Some(child_schema) = properties.get(name) {
                        validate_at(&format!("{path}.{name}"), child_schema, child, errors);
                    } else if schema.get("additionalProperties").and_then(Value::as_bool)
                        == Some(false)
                    {
                        errors.push(format!("{path}.{name}: unknown field"));
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema.get("items") {
                for (index, item) in items.iter().enumerate() {
                    validate_at(&format!("{path}[{index}]"), item_schema, item, errors);
                }
            }
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64) {
                if (items.len() as u64) < min {
                    errors.push(format!("{path}: expected at least {min} items"));
                }
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64) {
                if items.len() as u64 > max {
                    errors.push(format!("{path}: expected at most {max} items"));
                }
            }
        }
        Value::Number(number) => {
            let as_f64 = number.as_f64().unwrap_or(0.0);
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                if as_f64 < min {
                    errors.push(format!("{path}: {as_f64} is below minimum {min}"));
                }
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                if as_f64 > max {
                    errors.push(format!("{path}: {as_f64} is above maximum {max}"));
                }
            }
        }
        Value::String(text) => {
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64) {
                if (text.chars().count() as u64) < min {
                    errors.push(format!("{path}: string is shorter than {min} characters"));
                }
            }
        }
        _ => {}
    }
}

fn type_matches(kind: &str, value: &Value) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_i64() || number.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_valid_arguments() {
        let schema = json!({
            "type":"object",
            "properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1}},
            "required":["path"],
            "additionalProperties":false
        });
        assert!(validate(&schema, &json!({"path":"a","start_line":2})).is_ok());
    }

    #[test]
    fn reports_missing_wrong_and_unknown_fields() {
        let schema = json!({
            "type":"object",
            "properties":{"path":{"type":"string"},"count":{"type":"integer","minimum":1}},
            "required":["path"],
            "additionalProperties":false
        });
        let errors = validate(&schema, &json!({"count":0,"extra":true})).unwrap_err();
        let joined = errors.join("\n");
        assert!(joined.contains("path: required field is missing"));
        assert!(joined.contains("$.count: 0 is below minimum 1"));
        assert!(joined.contains("$.extra: unknown field"));
    }

    #[test]
    fn validates_arrays_and_enums() {
        let schema = json!({
            "type":"object",
            "properties":{
                "args":{"type":"array","items":{"type":"string"}},
                "mode":{"type":"string","enum":["plan","build"]}
            }
        });
        assert!(validate(&schema, &json!({"args":["a","b"],"mode":"plan"})).is_ok());
        assert!(validate(&schema, &json!({"args":["a",1],"mode":"run"})).is_err());
    }
}
