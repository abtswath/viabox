use crate::{Id, Outbound, Profile, Rule, RuleCondition, RuleMode};
use serde_json::Value;
use std::net::IpAddr;

#[derive(Debug)]
pub enum EditError {
    Key(&'static str),
    Kind(String),
    Missing(String),
    Rule(usize, Box<Self>),
    Item(usize, Box<Self>),
    Condition(usize, Box<Self>),
    Cycle(String),
    Referenced(Vec<Reference>),
}

#[derive(Debug)]
pub enum Reference {
    Fallback,
    Global,
    Rule(String),
    Group(String),
}

pub fn append_rules(model: &mut Profile, data: &Value) -> Result<(), EditError> {
    let items = data
        .as_array()
        .or_else(|| data.pointer("/route/rules").and_then(Value::as_array))
        .or_else(|| data.pointer("/dns/rules").and_then(Value::as_array))
        .ok_or(EditError::Key("routing.expected_json"))?;
    if items.is_empty() {
        return Err(EditError::Key("routing.empty_file"));
    }

    let mut pending = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let parse = || -> Result<_, EditError> {
            let (mode, conditions) = import_conditions(model, item)?;
            let (target, dns_server) = if let Some(server) = item.get("server") {
                let server = server
                    .as_str()
                    .ok_or(EditError::Key("routing.dns_string"))?;
                if !matches!(item["action"].as_str(), None | Some("route"))
                    || item.get("outbound").is_some()
                {
                    return Err(EditError::Key("routing.dns_required"));
                }

                let address = model
                    .settings
                    .dns
                    .servers
                    .iter()
                    .find(|address| address.as_str() == server)
                    .or_else(|| {
                        let index = server
                            .strip_prefix("dns-")?
                            .parse::<usize>()
                            .ok()?
                            .checked_sub(1)?;
                        model.settings.dns.servers.get(index)
                    })
                    .ok_or(EditError::Key("routing.dns_missing"))?;
                validate_dns_rule(model, &conditions, address)?;
                (Outbound::Direct, Some(address.clone()))
            } else {
                let target = match item["action"].as_str() {
                    Some("reject") => Outbound::Block,
                    None | Some("route") => match item["outbound"].as_str() {
                        Some("direct") => Outbound::Direct,
                        Some(tag) => model
                            .groups
                            .iter()
                            .find(|group| tag == group.name || tag == format!("group-{}", group.id))
                            .map(|group| Outbound::Group(group.id))
                            .or_else(|| {
                                model
                                    .nodes()
                                    .iter()
                                    .find(|node| {
                                        tag == node.name || tag == format!("node-{}", node.id)
                                    })
                                    .map(|node| Outbound::Node(node.id))
                            })
                            .or_else(|| {
                                (tag == "proxy" && matches!(model.fallback, Outbound::Group(_)))
                                    .then_some(model.fallback)
                            })
                            .ok_or(EditError::Key("routing.outbound_missing"))?,
                        None => return Err(EditError::Key("routing.outbound_required")),
                    },
                    _ => return Err(EditError::Key("routing.unsupported_action")),
                };

                validate_target(model, target)?;
                (target, None)
            };

            Ok(Rule {
                id: 0,
                name: item["name"]
                    .as_str()
                    .unwrap_or(&conditions[0].patterns[0])
                    .to_owned(),
                mode,
                conditions,
                target,
                dns_server,
                enabled: item["enabled"].as_bool().unwrap_or(true),
            })
        };
        pending.push(parse().map_err(|error| EditError::Rule(index + 1, Box::new(error)))?);
    }

    for mut rule in pending {
        rule.id = model
            .allocate_id()
            .map_err(|_| EditError::Key("session.deleted"))?;
        model.rules.push(rule);
    }

    Ok(())
}

fn import_conditions(
    model: &Profile,
    item: &Value,
) -> Result<(RuleMode, Vec<RuleCondition>), EditError> {
    let object = item.as_object().ok_or(EditError::Key("routing.object"))?;
    if item["type"] == "logical" {
        if object.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type" | "mode" | "rules" | "outbound" | "server" | "action" | "name" | "enabled"
            )
        }) {
            return Err(EditError::Key("routing.unsupported_field"));
        }

        let mode = match item["mode"].as_str() {
            Some("and") => RuleMode::All,
            Some("or") => RuleMode::Any,
            _ => return Err(EditError::Key("routing.mode_required")),
        };
        let children = item["rules"]
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or(EditError::Key("routing.conditions_required"))?;
        let conditions = children
            .iter()
            .map(|child| {
                let fields = child
                    .as_object()
                    .filter(|fields| fields.len() == 1)
                    .ok_or(EditError::Key("routing.single_condition"))?;
                let (kind, value) = fields.iter().next().expect("one condition");
                import_condition(model, kind, value)
            })
            .collect::<Result<Vec<_>, _>>()?;

        return Ok((mode, conditions));
    }

    let conditions = object
        .iter()
        .filter(|(key, value)| {
            !matches!(
                key.as_str(),
                "outbound" | "server" | "action" | "name" | "enabled"
            ) && !(key.as_str() == "type" && *value == "default")
        })
        .map(|(kind, value)| import_condition(model, kind, value))
        .collect::<Result<Vec<_>, _>>()?;
    if conditions.is_empty() {
        return Err(EditError::Key("routing.missing_condition"));
    }

    let host_conditions = conditions
        .iter()
        .filter(|condition| {
            condition.kind.starts_with("domain")
                || matches!(condition.kind.as_str(), "ip_cidr" | "ip_is_private")
        })
        .count();
    let mode = if conditions.len() == 1 {
        RuleMode::All
    } else if conditions
        .iter()
        .any(|condition| condition.kind == "rule_set")
    {
        return Err(EditError::Key("routing.split_conditions"));
    } else if host_conditions == conditions.len() {
        RuleMode::Any
    } else if host_conditions <= 1 {
        RuleMode::All
    } else {
        return Err(EditError::Key("routing.nested"));
    };

    Ok((mode, conditions))
}

fn import_condition(
    model: &Profile,
    kind: &str,
    value: &Value,
) -> Result<RuleCondition, EditError> {
    if !matches!(
        kind,
        "domain"
            | "domain_suffix"
            | "domain_keyword"
            | "domain_regex"
            | "ip_cidr"
            | "ip_is_private"
            | "process_name"
            | "port"
            | "network"
            | "rule_set"
    ) {
        return Err(EditError::Kind(kind.into()));
    }

    if kind == "ip_is_private" && value != &Value::Bool(true) {
        return Err(EditError::Key("routing.private_true"));
    }

    let values = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    let patterns = values
        .iter()
        .map(|value| match value {
            Value::Number(value) if kind == "port" => Ok(value.to_string()),
            Value::Bool(true) if kind == "ip_is_private" => Ok("true".into()),
            Value::String(value) => Ok(value.clone()),
            _ => Err(EditError::Key("routing.invalid_value")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    validate_condition(
        model,
        RuleCondition {
            kind: kind.into(),
            patterns,
        },
    )
}

fn validate_condition(
    model: &Profile,
    mut condition: RuleCondition,
) -> Result<RuleCondition, EditError> {
    if condition.patterns.is_empty() {
        return Err(if condition.kind == "rule_set" {
            EditError::Key("routing.select_set")
        } else {
            EditError::Key("routing.value_required")
        });
    }

    for (index, pattern) in condition.patterns.iter_mut().enumerate() {
        *pattern = validate_pattern(model, &condition.kind, pattern)
            .map_err(|error| EditError::Item(index + 1, Box::new(error)))?;
    }
    Ok(condition)
}

fn validate_pattern(model: &Profile, kind: &str, pattern: &str) -> Result<String, EditError> {
    let mut pattern = pattern.trim();
    if kind == "domain_suffix" && pattern.starts_with("*.") {
        pattern = &pattern[1..];
    }

    if pattern.is_empty() || kind == "domain_suffix" && pattern == "." {
        return Err(EditError::Key("routing.value_required"));
    }

    if kind == "port" {
        return pattern
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .map(|port| port.to_string())
            .ok_or(EditError::Key("routing.invalid_port"));
    }

    if kind == "network" {
        let network = pattern.to_ascii_lowercase();
        return if matches!(network.as_str(), "tcp" | "udp" | "icmp") {
            Ok(network)
        } else {
            Err(EditError::Key("routing.invalid_network"))
        };
    }

    if kind == "ip_is_private" && pattern != "true" {
        return Err(EditError::Key("routing.private_true"));
    }

    if kind == "rule_set" && !model.rule_sets.iter().any(|set| set.name == pattern) {
        return Err(EditError::Missing(pattern.into()));
    }

    if kind == "domain_regex" {
        regex::Regex::new(pattern).map_err(|_| EditError::Key("routing.invalid_regex"))?;
    }

    if kind == "ip_cidr" && pattern.parse::<std::net::IpAddr>().is_err() {
        cidr(pattern)?;
    }

    Ok(pattern.to_owned())
}

#[derive(Clone, PartialEq, Eq)]
pub enum RuleAction {
    Route(Outbound),
    Dns(String),
}

pub fn save_rule(
    model: &mut Profile,
    id: Option<Id>,
    name: String,
    mode: RuleMode,
    conditions: Vec<RuleCondition>,
    action: RuleAction,
) -> Result<(), EditError> {
    if name.is_empty() {
        return Err(EditError::Key("routing.name_required"));
    }

    if conditions.is_empty() {
        return Err(EditError::Key("routing.add_condition_required"));
    }

    let conditions = conditions
        .into_iter()
        .enumerate()
        .map(|(index, condition)| {
            validate_condition(model, condition)
                .map_err(|error| EditError::Condition(index + 1, Box::new(error)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (target, dns_server) = match action {
        RuleAction::Route(target) => {
            validate_target(model, target)?;
            (target, None)
        }
        RuleAction::Dns(server) => {
            validate_dns_rule(model, &conditions, &server)?;
            (Outbound::Direct, Some(server))
        }
    };

    if let Some(id) = id {
        let rule = model
            .rules
            .iter_mut()
            .find(|rule| rule.id == id)
            .ok_or(EditError::Key("routing.deleted"))?;
        rule.name = name;
        rule.mode = mode;
        rule.conditions = conditions;
        rule.target = target;
        rule.dns_server = dns_server;
    } else {
        let id = model
            .allocate_id()
            .map_err(|_| EditError::Key("session.deleted"))?;
        model.rules.push(Rule {
            id,
            name,
            mode,
            conditions,
            target,
            dns_server,
            enabled: true,
        });
    }

    Ok(())
}

fn validate_dns_rule(
    model: &Profile,
    conditions: &[RuleCondition],
    server: &str,
) -> Result<(), EditError> {
    if !model
        .settings
        .dns
        .servers
        .iter()
        .any(|address| address == server)
    {
        return Err(EditError::Key("routing.dns_deleted"));
    }

    if conditions
        .iter()
        .any(|condition| !crate::supports_dns_condition(&condition.kind))
    {
        return Err(EditError::Key("routing.dns_only"));
    }
    Ok(())
}

fn validate_target(model: &Profile, target: Outbound) -> Result<(), EditError> {
    match target {
        Outbound::Node(id) if !model.nodes().iter().any(|node| node.id == id) => {
            Err(EditError::Key("routing.node_deleted"))
        }
        Outbound::Group(id) if !model.groups.iter().any(|group| group.id == id) => {
            Err(EditError::Key("routing.group_deleted"))
        }
        _ => Ok(()),
    }
}

pub fn cidr(value: &str) -> Result<(), EditError> {
    let (address, prefix) = value
        .split_once('/')
        .ok_or(EditError::Key("preferences.cidr_required"))?;
    let address: IpAddr = address
        .parse()
        .map_err(|_| EditError::Key("preferences.invalid_ip"))?;
    let max_prefix = if address.is_ipv4() { 32 } else { 128 };
    prefix
        .parse::<u8>()
        .ok()
        .filter(|prefix| *prefix <= max_prefix)
        .ok_or(EditError::Key("preferences.invalid_prefix"))?;
    Ok(())
}
