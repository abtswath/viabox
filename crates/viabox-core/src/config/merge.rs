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
        merge_array(base, extension, path, overrides);
    } else if base != extension {
        overrides.push(if base.is_array() || extension.is_array() {
            ConfigOverride::Replace(path.to_owned())
        } else {
            ConfigOverride::Value(path.to_owned())
        });
        *base = extension.clone();
    }
}

fn merge_array(
    base: &mut Vec<Value>,
    extension: &[Value],
    path: &str,
    overrides: &mut Vec<ConfigOverride>,
) {
    let mut additions = Vec::new();
    for item in extension {
        let Some(tag) = item["tag"].as_str().filter(|tag| !tag.trim().is_empty()) else {
            additions.push(item.clone());
            continue;
        };

        if let Some(existing) = base.iter_mut().find(|entry| entry["tag"] == tag) {
            merge_value(existing, item, &format!("{path}[tag={tag}]"), overrides);

            #[cfg(target_os = "linux")]
            if path == "inbounds"
                && existing["type"] == "tun"
                && item["auto_route"] == false
                && item.get("auto_redirect").is_none()
                && existing["auto_redirect"] == true
            {
                existing["auto_redirect"] = Value::Bool(false);
            }
        } else if path == "inbounds"
            && tag == "tun"
            && (item.get("type").is_none() || item["type"] == "tun")
            && base.iter().any(|entry| entry["tag"] == super::MIXED_TAG)
        {
            // Keep the managed TUN patch dormant while the dashboard switch is off.
            continue;
        } else {
            additions.push(item.clone());
        }
    }

    if !additions.is_empty() {
        base.splice(..0, additions);
        overrides.push(ConfigOverride::Prepend(path.to_owned()));
    }
}
