use serde_json::Value as JsonValue;
use serde_yaml::Value;

pub fn yaml_map<'a>(value: &'a Value) -> Option<&'a serde_yaml::Mapping> {
    value.as_mapping()
}

pub fn yaml_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_mapping()?.get(Value::String(key.to_string()))
}

pub fn yaml_get_mut<'a>(value: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    value.as_mapping_mut()?.get_mut(Value::String(key.to_string()))
}

/// 取 dict 字段；字段不是 dict 时返回空 Mapping（只读场景）。
pub fn yaml_section<'a>(value: &'a Value, key: &str) -> Option<&'a serde_yaml::Mapping> {
    yaml_get(value, key).and_then(Value::as_mapping)
}

pub fn yaml_str(value: &Value, key: &str) -> String {
    yaml_get(value, key).map(yaml_to_text).unwrap_or_default()
}

pub fn yaml_bool(value: &Value, key: &str, default: bool) -> bool {
    match yaml_get(value, key) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
}

pub fn yaml_to_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => serde_yaml::to_string(other)
            .unwrap_or_default()
            .trim()
            .to_string(),
    }
}

pub fn yaml_to_text_trim(value: &Value) -> String {
    yaml_to_text(value).trim().to_string()
}

pub fn yaml_to_json(value: &Value) -> JsonValue {
    serde_json::to_value(value).unwrap_or(JsonValue::Null)
}

pub fn get_path<'a>(value: &'a Value, dotted: &str) -> Option<&'a Value> {
    let mut current = value;
    for part in dotted.split('.') {
        let map = current.as_mapping()?;
        current = map.get(Value::String(part.to_string()))?;
    }
    Some(current)
}

pub fn set_path(value: &mut Value, dotted: &str, new_value: Value) {
    let parts: Vec<&str> = dotted.split('.').collect();
    if !value.is_mapping() {
        *value = Value::Mapping(Default::default());
    }
    let mut current = value;
    for part in &parts[..parts.len() - 1] {
        if !current.is_mapping() {
            *current = Value::Mapping(Default::default());
        }
        let map = current.as_mapping_mut().unwrap();
        let entry = map
            .entry(Value::String((*part).to_string()))
            .or_insert_with(|| Value::Mapping(Default::default()));
        if !entry.is_mapping() {
            *entry = Value::Mapping(Default::default());
        }
        current = entry;
    }
    if let Some(map) = current.as_mapping_mut() {
        map.insert(
            Value::String(parts[parts.len() - 1].to_string()),
            new_value,
        );
    }
}

pub fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}
