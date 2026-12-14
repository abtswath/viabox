use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigOverride {
    Value(String),
    Prepend(String),
    Replace(String),
}

pub fn merge_config(mut base: Value, extension: &Value) -> (Value, Vec<ConfigOverride>) {
    let mut overrides = Vec::new();
    merge_value(&mut base, extension, "", &mut overrides);
    (base, overrides)
}

fn merge_value(
    base: &mut Value,
    extension: &Value,
    path: &str,
    overrides: &mut Vec<ConfigOverride>,
) {
    if let (Some(base), Some(extension)) = (base.as_object_mut(), extension.as_object()) {
        for (key, value) in extension {
            let field = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            if let Some(existing) = base.get_mut(key) {
                merge_value(existing, value, &field, overrides);
            } else {
                base.insert(key.clone(), value.clone());
            }
        }
    } else if let (Some(base), Some(extension)) = (base.as_array_mut(), extension.as_array()) {
        if !extension.is_empty() {
            base.splice(..0, extension.iter().cloned());
            overrides.push(ConfigOverride::Prepend(path.to_owned()));
        }
    } else if base != extension {
        overrides.push(if base.is_array() || extension.is_array() {
            ConfigOverride::Replace(path.to_owned())
        } else {
            ConfigOverride::Value(path.to_owned())
        });
        *base = extension.clone();
    }
}
