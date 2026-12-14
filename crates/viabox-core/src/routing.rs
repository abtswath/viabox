pub mod edit;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{DEFAULT_DIRECT_DNS, DEFAULT_REMOTE_DNS};
use crate::sources::RequestHeaders;
use crate::{GroupMember, Id, Location, Node, PUBLIC_IP_URLS, Profile, member_tag};

pub(crate) const GLOBAL_TAG: &str = "viabox-global";

pub const DEFAULT_RULE_SET_INTERVAL_MINUTES: u32 = 24 * 60;

type BuiltinRuleSet = (&'static str, &'static str);

const GEOIP_CN: BuiltinRuleSet = (
    "geoip-cn",
    "https://github.com/lyc8503/sing-box-rules/raw/refs/heads/rule-set-geoip/geoip-cn.srs",
);

const GEOSITE_CN: BuiltinRuleSet = (
    "geosite-cn",
    "https://github.com/lyc8503/sing-box-rules/raw/refs/heads/rule-set-geosite/geosite-cn.srs",
);

const GEOSITE_GOOGLE: BuiltinRuleSet = (
    "geosite-google",
    "https://github.com/lyc8503/sing-box-rules/raw/refs/heads/rule-set-geosite/geosite-google.srs",
);

const GEOSITE_PRIVATE: BuiltinRuleSet = (
    "geosite-private",
    "https://github.com/lyc8503/sing-box-rules/raw/refs/heads/rule-set-geosite/geosite-private.srs",
);

// Append new batches. Never add a preset to an already released batch.
pub(crate) const RULE_SET_MIGRATIONS: &[&[BuiltinRuleSet]] =
    &[&[GEOIP_CN, GEOSITE_CN, GEOSITE_GOOGLE, GEOSITE_PRIVATE]];

pub(crate) fn migrate_rule_sets(
    profile: &mut Profile,
    batches: &[&[BuiltinRuleSet]],
) -> Result<bool, String> {
    let previous = profile.rule_set_version;
    for batch in batches.iter().skip(previous) {
        for &(name, url) in *batch {
            let file = format!("{name}.srs");
            if profile.rule_sets.iter().any(|set| {
                set.name.eq_ignore_ascii_case(name)
                    || set.name.eq_ignore_ascii_case(&file)
                    || matches!(&set.location, Location::Url(existing) if existing == url)
            }) {
                continue;
            }
            add_builtin_rule_set(profile, (name, url))?;
        }
        profile.rule_set_version += 1;
    }
    Ok(profile.rule_set_version != previous)
}

pub(crate) fn add_builtin_routing(
    profile: &mut Profile,
    names: &crate::BuiltinNames,
) -> Result<(), String> {
    profile.rule_set_version = 0;
    migrate_rule_sets(profile, RULE_SET_MIGRATIONS)?;
    let condition = |kind: &str, patterns: &[&str]| RuleCondition {
        kind: kind.into(),
        patterns: patterns.iter().map(|pattern| (*pattern).into()).collect(),
    };
    let direct = Outbound::Direct;
    let mut rules = vec![(
        names.reject_quic,
        Outbound::Block,
        vec![condition("network", &["udp"]), condition("port", &["443"])],
    )];
    if let Some(target) = profile.global_group.map(Outbound::Group).or_else(|| {
        matches!(profile.fallback, Outbound::Group(_) | Outbound::Node(_))
            .then_some(profile.fallback)
    }) {
        let hosts = PUBLIC_IP_URLS
            .iter()
            .map(|url| {
                let url = crate::sources::http_url(url)?;
                Ok(url.host_str().unwrap().to_owned())
            })
            .collect::<Result<Vec<_>, String>>()?;
        rules.push((
            names.public_ip,
            target,
            vec![RuleCondition {
                kind: "domain".into(),
                patterns: hosts,
            }],
        ));
        rules.push((
            names.google,
            target,
            vec![condition("rule_set", &[GEOSITE_GOOGLE.0])],
        ));
    }
    rules.extend([
        (
            names.private_ip,
            direct,
            vec![condition("ip_is_private", &["true"])],
        ),
        (
            names.private_domain,
            direct,
            vec![condition("rule_set", &[GEOSITE_PRIVATE.0])],
        ),
        (
            names.dns_ip,
            direct,
            vec![condition(
                "ip_cidr",
                &[
                    "223.5.5.5",
                    "223.6.6.6",
                    "2400:3200::1",
                    "2400:3200:baba::1",
                    "119.29.29.29",
                    "1.12.12.12",
                    "120.53.53.53",
                    "2402:4e00::",
                    "2402:4e00:1::",
                    "180.76.76.76",
                    "2400:da00::6666",
                    "114.114.114.114",
                    "114.114.115.115",
                    "114.114.114.119",
                    "114.114.115.119",
                    "114.114.114.110",
                    "114.114.115.110",
                    "180.184.1.1",
                    "180.184.2.2",
                    "101.226.4.6",
                    "218.30.118.6",
                    "123.125.81.6",
                    "140.207.198.6",
                    "1.2.4.8",
                    "210.2.4.8",
                    "52.80.66.66",
                    "117.50.22.22",
                    "2400:7fc0:849e:200::4",
                    "2404:c2c0:85d8:901::4",
                    "117.50.10.10",
                    "52.80.52.52",
                    "2400:7fc0:849e:200::8",
                    "2404:c2c0:85d8:901::8",
                    "117.50.60.30",
                    "52.80.60.30",
                ],
            )],
        ),
        (
            names.dns_domain,
            direct,
            vec![condition(
                "domain_suffix",
                &["alidns.com", "doh.pub", "dot.pub", "360.cn", "onedns.net"],
            )],
        ),
        (
            names.cn_ip,
            direct,
            vec![condition("rule_set", &[GEOIP_CN.0])],
        ),
        (
            names.cn_domain,
            direct,
            vec![condition("rule_set", &[GEOSITE_CN.0])],
        ),
    ]);
    for (name, target, conditions) in rules {
        let id = profile.allocate_id()?;
        profile.rules.push(Rule {
            id,
            name: name.into(),
            mode: RuleMode::All,
            conditions,
            target,
            dns_server: None,
            enabled: true,
        });
    }
    profile.settings.dns.remote_server = Some(DEFAULT_REMOTE_DNS.into());
    for (name, set, server) in [
        (names.google_dns, GEOSITE_GOOGLE.0, DEFAULT_REMOTE_DNS),
        (names.cn_dns, GEOSITE_CN.0, DEFAULT_DIRECT_DNS),
    ] {
        let id = profile.allocate_id()?;
        profile.rules.push(Rule {
            id,
            name: name.into(),
            mode: RuleMode::All,
            conditions: vec![condition("rule_set", &[set])],
            target: Outbound::Direct,
            dns_server: Some(server.into()),
            enabled: true,
        });
    }
    Ok(())
}

fn add_builtin_rule_set(profile: &mut Profile, (name, url): BuiltinRuleSet) -> Result<(), String> {
    let location = Location::Url(url.into());
    let id = profile.allocate_id()?;
    profile.rule_sets.push(RuleSet {
        id,
        name: name.into(),
        location,
        update_interval_minutes: DEFAULT_RULE_SET_INTERVAL_MINUTES,
        updated_at_ms: None,
        headers: RequestHeaders::new(),
        format: None,
    });
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outbound {
    #[default]
    Direct,
    Block,
    Node(Id),
    Group(Id),
}

impl Outbound {
    pub(crate) fn tag(self) -> String {
        match self {
            Self::Direct | Self::Block => "direct".into(),
            Self::Node(id) => member_tag(GroupMember::Node(id)),
            Self::Group(id) => member_tag(GroupMember::Group(id)),
        }
    }

    fn action(self) -> Value {
        match self {
            Self::Block => json!({"action":"reject"}),
            _ => json!({"action":"route","outbound":self.tag()}),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutboundMode {
    #[default]
    Rule,
    Direct,
    Global,
}

impl OutboundMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "Rule",
            Self::Direct => "Direct",
            Self::Global => "Global",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: Id,
    pub name: String,
    pub mode: RuleMode,
    pub conditions: Vec<RuleCondition>,
    pub target: Outbound,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_server: Option<String>,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleMode {
    All,
    Any,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RuleCondition {
    pub kind: String,
    pub patterns: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RuleSet {
    pub id: Id,
    pub name: String,
    pub location: Location,
    #[serde(default)]
    pub update_interval_minutes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "RequestHeaders::is_empty")]
    pub headers: RequestHeaders,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<RuleSetFormat>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleSetFormat {
    Source,
    Binary,
}

impl RuleSetFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Binary => "binary",
        }
    }

    pub(crate) fn file_name(self) -> &'static str {
        match self {
            Self::Source => "rules.json",
            Self::Binary => "rules.srs",
        }
    }
}

impl RuleSet {
    pub(crate) fn has_file(&self, directory: &Path) -> bool {
        self.format()
            .is_ok_and(|format| self.managed_path(directory, format).is_file())
    }

    pub(crate) fn format(&self) -> Result<RuleSetFormat, String> {
        self.format
            .or_else(|| {
                let path = match &self.location {
                    Location::File(path) => path.clone(),
                    Location::Url(url) => {
                        let url = crate::sources::http_url(url).ok()?;
                        let path = percent_encoding::percent_decode_str(url.path())
                            .decode_utf8()
                            .ok()?;
                        PathBuf::from(path.as_ref())
                    }
                };
                match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                    "json" => Some(RuleSetFormat::Source),
                    "srs" => Some(RuleSetFormat::Binary),
                    _ => None,
                }
            })
            .ok_or_else(|| format!("rule set '{}' must use .json or .srs", self.name))
    }

    pub(crate) fn managed_path(&self, directory: &Path, format: RuleSetFormat) -> PathBuf {
        let suffix = match format {
            RuleSetFormat::Binary => ".srs",
            RuleSetFormat::Source => ".json",
        };
        // Names can come from a remote response. Never interpret them as paths.
        let name = self.name.trim();
        if name.len() > 240
            || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(char::is_control)
        {
            return directory.join(format!("{:x}{suffix}", Sha256::digest(name.as_bytes())));
        }
        let stem = name.strip_suffix(suffix).unwrap_or(name);
        directory.join(format!("{stem}{suffix}"))
    }
}

pub(crate) fn route_config(
    profile: &Profile,
    nodes: &[Node],
    work_dir: &Path,
    rule_sets_dir: &Path,
    prelude: Vec<Value>,
) -> Result<Value, String> {
    let mut sets = HashSet::new();
    let mut rule_sets = Vec::new();
    for set in &profile.rule_sets {
        if set.name.trim().is_empty() || !sets.insert(set.name.as_str()) {
            return Err("rule-set names must be non-empty and unique".into());
        }

        let format = set.format()?;
        let path = match &set.location {
            Location::File(path) => work_dir.join(path),
            Location::Url(url) => {
                crate::sources::http_url(url)?;
                set.managed_path(rule_sets_dir, format)
            }
        };

        rule_sets.push(json!({
            "type": "local",
            "tag": set.name,
            "format": format.as_str(),
            "path": path,
        }));
    }

    let valid_target = |target: Outbound| match target {
        Outbound::Direct | Outbound::Block => true,
        Outbound::Node(id) => nodes.iter().any(|node| node.id == id),
        Outbound::Group(id) => profile.groups.iter().any(|group| group.id == id),
    };
    if !valid_target(profile.fallback) {
        return Err("fallback outbound does not exist".into());
    }
    if profile
        .global_group
        .is_some_and(|id| !valid_target(Outbound::Group(id)))
    {
        return Err("global strategy group does not exist".into());
    }
    if profile.mode == OutboundMode::Global && profile.global_group.is_none() {
        return Err("global mode needs a strategy group".into());
    }

    let mut rules = prelude;
    rules.push(json!({"clash_mode":"Direct","action":"route","outbound":"direct"}));
    if !profile.groups.is_empty() {
        rules.push(json!({"clash_mode":"Global","action":"route","outbound":GLOBAL_TAG}));
    }
    for rule in profile
        .rules
        .iter()
        .filter(|rule| rule.enabled && rule.dns_server.is_none())
    {
        if !valid_target(rule.target) {
            return Err(format!("rule '{}' refers to a missing outbound", rule.name));
        }
        rules.push(rule_config(rule, &sets, rule.target.action())?);
    }
    if profile.fallback == Outbound::Block {
        rules.push(json!({"clash_mode":"Rule","action":"reject"}));
    }
    Ok(json!({"rules":rules,"rule_set":rule_sets,"final":profile.fallback.tag()}))
}

pub fn supports_dns_condition(kind: &str) -> bool {
    matches!(
        kind,
        "domain" | "domain_suffix" | "domain_keyword" | "domain_regex" | "rule_set"
    )
}

pub(crate) fn dns_rules(
    profile: &Profile,
    server_tag: impl Fn(&str) -> Option<String>,
) -> Result<Vec<Value>, String> {
    let sets = profile
        .rule_sets
        .iter()
        .map(|set| set.name.as_str())
        .collect();
    profile
        .rules
        .iter()
        .filter(|rule| rule.enabled)
        .filter_map(|rule| rule.dns_server.as_deref().map(|server| (rule, server)))
        .map(|(rule, server)| {
            if rule
                .conditions
                .iter()
                .any(|condition| !supports_dns_condition(&condition.kind))
            {
                return Err(format!(
                    "DNS rule '{}' needs domain or rule-set conditions",
                    rule.name
                ));
            }
            let tag = server_tag(server)
                .ok_or_else(|| format!("DNS server for rule '{}' is missing", rule.name))?;
            rule_config(rule, &sets, json!({"action":"route","server":tag}))
        })
        .collect()
}

fn rule_config(rule: &Rule, sets: &HashSet<&str>, mut action: Value) -> Result<Value, String> {
    if rule.conditions.is_empty() {
        return Err(format!("rule '{}' has no conditions", rule.name));
    }
    let conditions = rule
        .conditions
        .iter()
        .map(|condition| condition_config(condition, sets))
        .collect::<Result<Vec<_>, _>>()?;
    if let [condition] = conditions.as_slice() {
        action
            .as_object_mut()
            .unwrap()
            .extend(condition.as_object().unwrap().clone());
    } else {
        action["type"] = json!("logical");
        action["mode"] = json!(match rule.mode {
            RuleMode::All => "and",
            RuleMode::Any => "or",
        });
        action["rules"] = json!(conditions);
    }
    Ok(action)
}

fn condition_config(condition: &RuleCondition, sets: &HashSet<&str>) -> Result<Value, String> {
    let kind = condition.kind.as_str();
    let patterns: Vec<_> = condition
        .patterns
        .iter()
        .map(|pattern| pattern.trim())
        .collect();
    if patterns.is_empty() || patterns.iter().any(|pattern| pattern.is_empty()) {
        return Err("rule condition has an empty pattern".into());
    }
    let value = match kind {
        "ip_is_private" if patterns == ["true"] => json!(true),
        "ip_is_private" => return Err("private IP condition requires true".into()),
        "network"
            if patterns
                .iter()
                .any(|network| !matches!(*network, "tcp" | "udp" | "icmp")) =>
        {
            return Err("invalid rule network".into());
        }
        "port" | "source_port" => {
            let ports = patterns
                .iter()
                .map(|pattern| {
                    pattern
                        .parse::<u16>()
                        .ok()
                        .filter(|port| *port != 0)
                        .ok_or("invalid rule port")
                })
                .collect::<Result<Vec<_>, _>>()?;
            json!(ports)
        }
        "rule_set" => {
            for pattern in &patterns {
                if !sets.contains(pattern) {
                    return Err(format!("rule set '{pattern}' does not exist"));
                }
            }
            json!(patterns)
        }
        "domain_suffix" => json!(
            patterns
                .iter()
                .map(|pattern| { pattern.strip_prefix('*').unwrap_or(pattern) })
                .collect::<Vec<_>>()
        ),
        "domain" | "domain_keyword" | "domain_regex" | "ip_cidr" | "source_ip_cidr"
        | "process_name" | "process_path" | "process_path_regex" | "network" | "protocol"
        | "port_range" | "source_port_range" | "inbound" => json!(patterns),
        _ => return Err(format!("unsupported rule condition '{kind}'")),
    };
    Ok(json!({kind: value}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_only_add_new_batches_once_and_respect_user_changes() {
        let mut profile: Profile = serde_json::from_value(json!({})).unwrap();
        assert_eq!(profile.rule_set_version, 1);
        add_builtin_rule_set(&mut profile, ("custom", "https://example.test/custom.srs")).unwrap();
        let original = profile.rule_sets[0].clone();
        let next = [
            ("custom", "https://example.test/different.srs"),
            ("new", "https://example.test/new.srs"),
        ];
        let batches = [RULE_SET_MIGRATIONS[0], &next[..]];
        assert!(migrate_rule_sets(&mut profile, &batches).unwrap());
        assert_eq!(profile.rule_sets.len(), 2);
        assert_eq!(profile.rule_sets[0].id, original.id);
        assert_eq!(profile.rule_sets[0].location, original.location);
        assert_eq!(profile.rule_sets[1].name, "new");
        assert_ne!(profile.rule_sets[1].id, original.id);

        profile.remove_rule_set(profile.rule_sets[1].id).unwrap();
        let mut reopened: Profile =
            serde_json::from_slice(&serde_json::to_vec(&profile).unwrap()).unwrap();
        assert!(!migrate_rule_sets(&mut reopened, &batches).unwrap());
        assert_eq!(reopened.rule_sets.len(), 1);
        assert_eq!(reopened.rule_set_version, 2);
    }
}
