//! 工具参数按输入 schema 校验 (go-sdk 调用工具前做的那一步, 规则取 jsonschema-go 的子集):
//! 工具的 schema 只用到 type (单个或数组)、properties、required、additionalProperties: false 与 items。
//! 缺必填、多出未声明的参数、类型不对都拒绝, 模型据此改参数重试, 不会把错的参数当成省略。

use serde_json::{Map, Value};

/// 校验调用参数; 不通过时给出写给模型的原因。
pub(super) fn validate(schema: &Map<String, Value>, value: &Value) -> Result<(), String> {
    check(schema, value, "root")
}

fn check(schema: &Map<String, Value>, value: &Value, path: &str) -> Result<(), String> {
    if let Some(want) = schema.get("type") {
        let types: Vec<&str> = match want {
            Value::String(t) => vec![t.as_str()],
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !types.is_empty() && !types.iter().any(|t| has_type(value, t)) {
            return Err(format!(
                "validating {path}: type: {value} has type {:?}, want {}",
                type_of(value),
                types.join(" or ")
            ));
        }
    }
    match value {
        Value::Object(obj) => {
            let props = schema.get("properties").and_then(Value::as_object);
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                let missing: Vec<&str> = required
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|k| !obj.contains_key(*k))
                    .collect();
                if !missing.is_empty() {
                    return Err(format!(
                        "validating {path}: required: missing properties: {missing:?}"
                    ));
                }
            }
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                let mut extra: Vec<&str> = obj
                    .keys()
                    .filter(|k| !props.is_some_and(|p| p.contains_key(*k)))
                    .map(String::as_str)
                    .collect();
                if !extra.is_empty() {
                    extra.sort_unstable();
                    return Err(format!(
                        "validating {path}: additionalProperties: unexpected additional properties {extra:?}"
                    ));
                }
            }
            if let Some(props) = props {
                for (key, v) in obj {
                    if let Some(sub) = props.get(key).and_then(Value::as_object) {
                        check(sub, v, &format!("{path}/properties/{key}"))?;
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(sub) = schema.get("items").and_then(Value::as_object) {
                for (i, v) in items.iter().enumerate() {
                    check(sub, v, &format!("{path}/items/{i}"))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// 整数值的浮点数 (2.0) 改写成整数: go-sdk 先把参数解析成 `map[string]any` (数字都是 float64) 再编码,
/// 所以 2.0 能填进整数参数; serde 不接受, 这里先改写。
pub(super) fn normalize_numbers(value: &mut Value) {
    match value {
        Value::Number(n) if !n.is_i64() && !n.is_u64() => {
            if let Some(f) = n.as_f64()
                && f.fract() == 0.0
                && f >= i64::MIN as f64
                && f <= i64::MAX as f64
            {
                *value = Value::from(f as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_numbers),
        Value::Object(obj) => obj.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

fn has_type(value: &Value, want: &str) -> bool {
    match want {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        "integer" => match value {
            Value::Number(n) => {
                n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
            }
            _ => false,
        },
        _ => false,
    }
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema() -> Map<String, Value> {
        json!({
            "additionalProperties": false,
            "properties": {
                "emailIds": {"items": {"type": "string"}, "type": ["null", "array"]},
                "index": {"type": "integer"},
                "to": {"type": "string"},
            },
            "required": ["emailIds", "to"],
            "type": "object",
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    #[test]
    fn accepts_valid_arguments() {
        let s = schema();
        assert!(validate(&s, &json!({"emailIds": ["a"], "to": "trash"})).is_ok());
        assert!(validate(&s, &json!({"emailIds": null, "to": "trash", "index": 2})).is_ok());
    }

    #[test]
    fn rejects_bad_arguments() {
        let s = schema();
        let missing = validate(&s, &json!({"to": "trash"})).unwrap_err();
        assert!(missing.contains("missing properties"), "{missing}");
        let extra = validate(&s, &json!({"emailIds": [], "to": "x", "folder": 1})).unwrap_err();
        assert!(extra.contains("folder"), "{extra}");
        assert!(validate(&s, &json!({"emailIds": [1], "to": "x"})).is_err());
        assert!(validate(&s, &json!({"emailIds": [], "to": null})).is_err());
        assert!(validate(&s, &json!({"emailIds": [], "to": "x", "index": 1.5})).is_err());
        assert!(validate(&s, &json!({"emailIds": [], "to": "x", "index": 2.0})).is_ok());
    }
}
